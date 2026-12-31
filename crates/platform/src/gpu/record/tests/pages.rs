//! Private index and public upload allocations can be consumed in either order.
use super::*;
use crate::gpu::testing::{Backend, Core};
use std::cell::Cell;

const SIZE: Size = Size { width: 128, height: 128 };
const SETS: [u8; 16] = [0, 0, 1, 0, 2, 0, 0, 0, 2, 0, 1, 0, 0, 0, 0, 0];

#[com_object(persist = false, interfaces(IRenderStream))]
struct Tokens {
    blocks: [ComBox<IRenderViewBlockAbi>; 2],
    calls: Rc<Cell<u32>>,
}
impl IRenderStream for Tokens {
    fn view(&self, invocation: u64, index: u32) -> ComResult<ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        self.calls.set(self.calls.get() + 1);
        if invocation == 1 && index == 1 {
            return ComResult::Err(NC_E_INVALID_ARG);
        }
        ComResult::Ok(self.blocks[index as usize].as_com_ref())
    }
}

/// Immutable vertices leave no open public upload to force an index seal.
fn indexed(gpu: &mut Fixture) -> ComBox<IGpuGeometryAbi> {
    let vertices = positions(gpu, vec![0; 36]);
    create_geometry(
        &mut gpu.encoder(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[Some(GpuVertexStream {
                page: vertices.as_com_ref(),
                offset: 0,
                stride: 12,
                element_count: 3,
            })],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[0, 1, 2]),
                sets_per_page: 3,
            }),
            ranges: &[GpuDrawRange { first: 0, count: 3 }],
        },
    )
    .unwrap()
}

fn record(
    gpu: &mut Fixture,
    target: &ComArc<IRenderSurfaceAbi>,
    pipeline: &ComBox<IGpuPipelineAbi>,
    mesh: &ComBox<IGpuGeometryAbi>,
) -> (ComBox<IRenderRecordingFrameAbi>, ComBox<IRenderViewAbi>) {
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let mut view = gpu.begin_view(frame.as_com_mut(), target.as_com_ref(), root()).into_result().unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    gpu.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1).into_result().unwrap();
    (frame, view)
}

fn index(block: &Block<Backend>, base: u32) -> &Rc<BufferVersion<Backend>> {
    let draw = block.draw_at(0).unwrap().draw;
    assert!(matches!(draw.range, DrawRange::Indices { first, count: 3, instances: 1 } if first == base));
    &draw.index.as_ref().unwrap().buffer
}

/// A bad envelope sees no token. A bad second token cannot reopen the
/// first block's private prefix, even though the add never owns an ordinal.
#[test]
fn failed_batch_add_seals_only_the_accepted_prefix() {
    for release_first in [false, true] {
        let mut gpu = Fixture::new(Core::new()).unwrap();
        let attachment = gpu.targets().create_attachment(GpuAttachmentDesc::color(SIZE)).into_result().unwrap();
        let desc = crate::render::source::TargetDesc::color(attachment).source().unwrap();
        let target = gpu.targets().create_target(desc.as_com_ref()).into_result().unwrap();
        let pipeline = vertex_pipeline(&mut gpu, &target);
        let mut mesh = indexed(&mut gpu);
        let capture = |gpu: &mut Fixture, mesh: &ComBox<IGpuGeometryAbi>| {
            let (mut frame, mut view) = record(gpu, &target, &pipeline, mesh);
            gpu.end_view(view.as_com_mut()).into_result().unwrap();
            let handle = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
            gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
            // Driver-facing test snapshots would already seal this page.
            let raw = gpu.resources().block_snapshot(handle.as_com_ref()).unwrap();
            (handle, raw)
        };
        let (a, first) = capture(&mut gpu, &mesh);
        gpu.append_indices_u16(mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, &[2, 1, 0]))
            .into_result()
            .unwrap();
        let (b, second) = capture(&mut gpu, &mesh);
        let original = index(&first, 0);
        assert!(Rc::ptr_eq(original, index(&second, 4)));
        let VersionBytes::Page(prefix) = original.bytes() else {
            panic!("expected a private page")
        };
        assert!(prefix.get().is_none());

        let calls = Rc::new(Cell::new(0));
        let stream: ComArc<IRenderStreamAbi> = ComArc::new(Tokens { blocks: [a, b], calls: calls.clone() });
        let mut batch = gpu.create_batch().into_result().unwrap();
        let mut add = |gpu: &mut Fixture, invocation| {
            gpu.add_pass(
                batch.as_com_mut(),
                target.as_com_ref(),
                GpuPassInfo::color(SIZE, invocation, 2, [0.; 4]),
                stream.as_com_ref(),
            )
            .into_result()
        };
        let account = gpu.account().unwrap();
        let before = account.pending_bytes();
        assert_eq!(add(&mut gpu, 0), Err(NC_E_INVALID_ARG));
        assert_eq!((calls.get(), account.pending_bytes()), (0, before));
        assert!(prefix.get().is_none());

        if release_first {
            drop(mesh);
            assert_eq!(original.bytes().as_slice(), SETS);
        } else {
            assert_eq!(add(&mut gpu, 1), Err(NC_E_INVALID_ARG));
            assert_eq!((calls.get(), account.pending_bytes()), (2, before));
            assert!(first.sealed.get().is_some() && second.sealed.get().is_none());
            assert_eq!(original.bytes().as_slice(), SETS);
            gpu.append_indices_u16(mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, &[1, 2, 0]))
                .into_result()
                .unwrap();
            let (_next, rotated) = capture(&mut gpu, &mesh);
            assert!(!Rc::ptr_eq(original, index(&rotated, 0)));
            drop(mesh);
        }
        for ordinal in 0..2 {
            assert_eq!(add(&mut gpu, 2), Ok(ordinal));
            assert!(first.sealed.get().is_some() && second.sealed.get().is_some());
            assert_eq!(index(&first, 0).bytes().as_slice(), SETS);
            assert_eq!(index(&second, 4).bytes().as_slice(), SETS);
        }
    }
}

/// Releasing the geometry between draw and end closes the allocation
/// independently of both the public page table and the eventual submission.
#[test]
fn mesh_release_seals_indices_of_an_unfinished_view() {
    let mut gpu = Fixture::new(Core::new()).unwrap();
    let owner = gpu.framebuffer().unwrap();
    let pipeline = vertex_pipeline(&mut gpu, &owner);
    let mesh = indexed(&mut gpu);
    let (mut frame, mut view) = record(&mut gpu, &owner, &pipeline, &mesh);
    drop(mesh);
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let handle = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    let block = gpu.resources().block_snapshot(handle.as_com_ref()).unwrap();
    assert!(block.sealed.get().is_none());
    assert_eq!(index(&block, 0).bytes().as_slice(), &SETS[..8]);
}
