//! Private index and public upload allocations can be consumed in either order.
use super::*;
use crate::gpu::testing::{Backend, Core};

const SIZE: Size = Size { width: 128, height: 128 };
const SETS: [u8; 16] = [0, 0, 1, 0, 2, 0, 0, 0, 2, 0, 1, 0, 0, 0, 0, 0];

/// Keep vertex data fixed while replacing private index sets.
pub(super) fn indexed(gpu: &mut Fixture) -> ComBox<IGpuGeometryAbi> {
    let vertices = positions(gpu, vec![0; 36]);
    create_geometry(
        &mut gpu.encoder(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[Some(GpuVertexStream {
                buffer: vertices.as_com_ref(),
                offset: 0,
                stride: 12,
                element_count: 3,
            })],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[0, 1, 2]),
                editable: true,
            }),
            ranges: &[GpuDrawRange { first: 0, count: 3 }],
        },
    )
    .unwrap()
}

fn record(gpu: &mut Fixture, target: &ComArc<IRenderSurfaceAbi>, pipeline: &ComBox<IGpuPipelineAbi>, mesh: &ComBox<IGpuGeometryAbi>) -> ComBox<IRenderPassAbi> {
    let mut view = gpu.begin_pass(target.as_com_ref(), SIZE).into_result().unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    gpu.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1).into_result().unwrap();
    view
}

fn index(block: &PassCommands<Backend>, base: u32) -> &Rc<BufferVersion<Backend>> {
    let draw = block.draw_at(0).unwrap().draw;
    assert!(matches!(draw.range, DrawRange::Indices { first, count: 3, instances: 1 } if first == base));
    &draw.index.as_ref().unwrap().buffer
}

/// Failed and successful additions preserve the private index snapshots.
/// Only submission validation freezes the passes' shared uploads.
#[test]
fn failed_batch_add_preserves_indices_and_leaves_uploads_open() {
    for release_first in [false, true] {
        let mut gpu = Fixture::new(Core::new()).unwrap();
        let attachment = gpu.targets().create_attachment(GpuAttachmentDesc::color(SIZE)).into_result().unwrap();
        let desc = crate::render::source::TargetDesc::color(attachment).source().unwrap();
        let target = gpu.targets().create_target(desc.as_com_ref()).into_result().unwrap();
        let pipeline = vertex_pipeline(&mut gpu, &target);
        let mut mesh = indexed(&mut gpu);
        let mut batch = gpu.create_batch().into_result().unwrap();
        let ops = GpuPassInfo::color([0.; 4]);
        let mut first = record(&mut gpu, &target, &pipeline, &mesh);
        assert_eq!(gpu.add_pass(batch.as_com_mut(), first.as_com_mut(), ops).into_result().unwrap().value, 0);
        gpu.append_indices_u16(mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, &[2, 1, 0]))
            .into_result()
            .unwrap();
        let mut second = record(&mut gpu, &target, &pipeline, &mesh);
        let invalid = GpuPassInfo::window([0.; 4]);
        assert_eq!(
            gpu.add_pass(batch.as_com_mut(), second.as_com_mut(), invalid).into_result(),
            Err(NC_E_INVALID_ARG)
        );
        assert_eq!(gpu.add_pass(batch.as_com_mut(), second.as_com_mut(), ops).into_result(), Err(NC_E_DROPPED));
        let mut second = record(&mut gpu, &target, &pipeline, &mesh);
        if release_first {
            drop(mesh);
        } else {
            gpu.append_indices_u16(mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, &[1, 2, 0]))
                .into_result()
                .unwrap();
        }
        assert_eq!(gpu.add_pass(batch.as_com_mut(), second.as_com_mut(), ops).into_result().unwrap().value, 1);
        {
            let entries = gpu.resources().get(batch.as_com_ref()).unwrap().borrow();
            let [a, b] = [0, 1].map(|i| {
                let crate::gpu::resource::batch::Op::Pass(_, _, Some(commands)) = &entries.list.as_ref().unwrap()[i] else {
                    panic!()
                };
                index(commands, 0)
            });
            assert!(!Rc::ptr_eq(a, b));
            assert_eq!(a.upload_bytes().unwrap().as_ref(), &SETS[..8]);
            assert_eq!(b.upload_bytes().unwrap().as_ref(), &SETS[8..]);
        }
        let receipt = gpu.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
        assert_eq!(receipt.status().into_result(), Ok(RENDER_E_BACKEND.code()));
    }
}

/// Draws own their immutable indices before the pass is consumed.
#[test]
fn mesh_release_preserves_indices_of_an_unfinished_view() {
    let mut gpu = Fixture::new(Core::new()).unwrap();
    let owner = gpu.framebuffer().unwrap();
    let pipeline = vertex_pipeline(&mut gpu, &owner);
    let mesh = indexed(&mut gpu);
    let view = record(&mut gpu, &owner, &pipeline, &mesh);
    drop(mesh);
    let mut handle = view;
    let block = gpu.finish_commands(handle.as_com_mut()).unwrap();
    assert_eq!(index(&block, 0).upload_bytes().unwrap().as_ref(), &SETS[..8]);
}
