//! Actual generated calls cover fixed storage, completion ownership and typed authoring.
use super::*;
use neocogi_com_sdk::NcCopyFromBufferOffset;
use crate::gpu::testing::{self, Backend, Preparation};
use neocogi_platform::render::buffer::{GpuElement, TypedGpuBufferDesc, TypedGpuBufferFactory};

/// Creates one explicitly selected virtual family and ordinary resource group.
fn setup() -> (testing::TestDevice<Backend>, ComBox<IRenderResourceGroupAbi>, ComArc<IRenderResourcesAbi>) {
    let mut gpu = testing::device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let domain = gpu.group(Default::default(), Default::default()).unwrap();
    let resources = domain.resources().into_result().unwrap();
    (gpu, domain, resources)
}

/// The trace belongs to the active scope. Neither a rejected upload, an empty
/// transfer nor a different resource role may inflate a frame's uniform counts.
#[test]
fn uniform_trace_observes_only_committed_writes_in_its_scope() {
    let (mut gpu, _domain, resources) = setup();
    let mut uniform = gpu
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 16,
                usage: GpuBufferUsage::UNIFORM,
                update: GpuBufferUpdate::Streamed,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let mut vertex = gpu
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 16,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Dynamic,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let (inner, outer) = testing::trace_uniform_uploads(|| {
        testing::write_buffer(&mut gpu, uniform.as_com_mut(), 0, &[0; 16]).unwrap();
        testing::write_buffer(&mut gpu, vertex.as_com_mut(), 0, &[0; 16]).unwrap();
        assert_eq!(testing::write_buffer(&mut gpu, uniform.as_com_mut(), 0, &[0; 17]), Err(NC_E_OUT_OF_RANGE));
        testing::write_buffer(&mut gpu, uniform.as_com_mut(), 0, &[]).unwrap();
        let ((), inner) = testing::trace_uniform_uploads(|| testing::write_buffer(&mut gpu, uniform.as_com_mut(), 0, &[0; 8]).unwrap());
        testing::write_buffer(&mut gpu, uniform.as_com_mut(), 0, &[0; 4]).unwrap();
        inner
    });
    assert_eq!(inner, [8]);
    assert_eq!(outer, [16, 4]);
}

/// Byte offsets address the resource; input slice indices always begin at zero.
#[test]
fn copied_transfers_preserve_dynamic_bytes_and_publish_exact_read_prefixes() {
    let (mut gpu, _domain, resources) = setup();
    let mut buffer = gpu
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 8,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Dynamic,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let mut source = [1, 2, 3, 4];
    gpu.upload_buffer(buffer.as_com_mut(), NcCopyFromBufferOffset::new(2, &source))
        .into_result()
        .unwrap();
    source.fill(99); // The call retained no caller memory.
    let mut output = NcOutputBuffer::new();
    gpu.read_buffer(buffer.as_com_ref(), output.output(0, 8)).into_result().unwrap();
    assert_eq!(output.as_slice(), &[0, 0, 1, 2, 3, 4, 0, 0]);
    gpu.read_buffer(buffer.as_com_ref(), output.output(3, 2)).into_result().unwrap();
    assert_eq!(output.as_slice(), &[2, 3]);
    for (offset, len) in [(7, 2), (u64::MAX, 1), (9, 0)] {
        assert_eq!(
            gpu.read_buffer(buffer.as_com_ref(), output.output(offset, len)),
            neocogi_com_sdk::ComResult::Err(NC_E_OUT_OF_RANGE)
        );
        assert!(output.is_empty(), "failed outputs publish no readable prefix");
        assert_eq!(
            gpu.upload_buffer(buffer.as_com_mut(), NcCopyFromBufferOffset::new(offset, &vec![7; len])),
            neocogi_com_sdk::ComResult::Err(NC_E_OUT_OF_RANGE)
        );
    }
    gpu.read_buffer(buffer.as_com_ref(), output.output(8, 0)).into_result().unwrap();
    gpu.upload_buffer(buffer.as_com_mut(), NcCopyFromBufferOffset::new(8, &[]))
        .into_result()
        .unwrap();
    gpu.read_buffer(buffer.as_com_ref(), output.output(0, 8)).into_result().unwrap();
    assert_eq!(output.as_slice(), &[0, 0, 1, 2, 3, 4, 0, 0]);
}

/// The caller owns the copied bytes, which keep neither the buffer nor the device alive.
#[test]
fn copied_output_survives_owner_domain_and_driver_drop_without_retaining_storage() {
    let (mut gpu, domain, resources) = setup();
    let account = gpu.domain(resources.as_com_ref()).unwrap().account.clone();
    let authority = Rc::downgrade(&gpu.core());
    let mut buffer = gpu
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 8,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Dynamic,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    gpu.upload_buffer(buffer.as_com_mut(), NcCopyFromBufferOffset::new(0, &[17; 8]))
        .into_result()
        .unwrap();
    let mut output = NcOutputBuffer::new();
    gpu.read_buffer(buffer.as_com_ref(), output.output(0, 8)).into_result().unwrap();
    drop((buffer, resources, domain, gpu));
    assert!(authority.upgrade().is_none());
    assert_eq!(account.live_bytes(), 0);
    assert_eq!(output.as_slice(), &[17; 8]);
}

#[test]
fn streamed_exhaustion_is_busy_and_refunds_no_occupied_capacity() {
    let (mut gpu, _domain, resources) = setup();
    let mut buffer = gpu
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Streamed,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let mut captures = Vec::new();
    for value in 1..=STREAM_SLOTS {
        testing::write_buffer(&mut gpu, buffer.as_com_mut(), 0, &[value as u8; 4]).unwrap();
        captures.push(gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap());
    }
    let charge = gpu.live_bytes(resources.as_com_ref()).unwrap();
    assert_eq!(charge, (STREAM_SLOTS * 4) as u64);
    assert_eq!(
        gpu.upload_buffer(buffer.as_com_mut(), NcCopyFromBufferOffset::new(0, &[9; 4])),
        neocogi_com_sdk::ComResult::Err(RENDER_E_BUSY)
    );
    assert_eq!(gpu.live_bytes(resources.as_com_ref()).unwrap(), charge);
    for (index, capture) in captures.iter().enumerate() {
        assert_eq!(capture.bytes().as_slice(), &[index as u8 + 1; 4]);
    }
    drop(captures.remove(0));
    gpu.upload_buffer(buffer.as_com_mut(), NcCopyFromBufferOffset::new(0, &[9; 4]))
        .into_result()
        .unwrap();
    for (index, capture) in captures.iter().enumerate() {
        assert_eq!(capture.bytes().as_slice(), &[index as u8 + 2; 4]);
    }
    assert_eq!(gpu.live_bytes(resources.as_com_ref()).unwrap(), charge);
}

#[test]
fn native_owners_block_rewrite_and_completed_writes_reuse_the_same_allocation() {
    let (mut gpu, _domain, resources) = setup();
    let core = gpu.core();
    let mut buffer = gpu
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 16,
                usage: GpuBufferUsage::UNIFORM,
                update: GpuBufferUpdate::Dynamic,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let capture = gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap();
    // Two CPU captures and a retained native owner occupy the complete ring.
    testing::write_buffer(&mut gpu, buffer.as_com_mut(), 0, &[7]).unwrap();
    let _second = gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap();
    let pinned = capture;
    gpu.upload_buffer(buffer.as_com_mut(), NcCopyFromBufferOffset::new(0, &[1]))
        .into_result()
        .unwrap();
    let capture = gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap();
    assert_ne!(pinned.key, capture.key);
    let native = capture.native(&mut Preparation::new(&core)).unwrap();
    let handle = Rc::as_ptr(&native);
    drop(capture);
    testing::write_buffer(&mut gpu, buffer.as_com_mut(), 4, &[0xA5; 4]).unwrap();
    assert!(matches!(gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()), Err(RENDER_E_BUSY)));
    drop(native);
    gpu.upload_buffer(buffer.as_com_mut(), NcCopyFromBufferOffset::new(4, &[0xA5; 4]))
        .into_result()
        .unwrap();
    for _ in 0..5 {
        let capture = gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap();
        let native = capture.native(&mut Preparation::new(&core)).unwrap();
        assert_eq!(Rc::as_ptr(&native), handle);
        assert_eq!(core.created(), 1);
        assert_eq!(&capture.bytes().as_slice()[4..8], &[0xA5; 4]);
        drop((capture, native));
        testing::write_buffer(&mut gpu, buffer.as_com_mut(), 4, &[0xA5; 4]).unwrap();
    }
}

/// Construction is atomic even if the final physical reservation fails.
/// The surviving handle on retry uses the normal complete charge.
#[test]
fn failed_native_reservation_refunds_the_unregistered_ring() {
    for (update, charge) in [(GpuBufferUpdate::Dynamic, 64), (GpuBufferUpdate::Streamed, 48)] {
        for successful in 0..3 {
            let (mut gpu, _group, resources) = setup();
            let desc = GpuBufferDesc {
                byte_len: 16,
                usage: GpuBufferUsage::VERTEX,
                update,
            };
            gpu.fail_buffer_reservation_after(successful);
            let failed = gpu.create_buffer(resources.as_com_ref(), desc, neocogi_com_sdk::ComOption::None).into_result();
            assert!(matches!(failed, Err(RENDER_E_BACKEND)));
            assert_eq!(gpu.live_bytes(resources.as_com_ref()).unwrap(), 0);
            let _buffer = gpu
                .create_buffer(resources.as_com_ref(), desc, neocogi_com_sdk::ComOption::None)
                .into_result()
                .unwrap();
            assert_eq!(gpu.live_bytes(resources.as_com_ref()).unwrap(), charge);
        }
    }
}

/// A skipped or rejected preparation cannot forget earlier edits to the slot.
#[test]
fn dirty_span_survives_skipped_and_failed_preparation() {
    let (mut gpu, _group, resources) = setup();
    let core = gpu.core();
    let other = setup().0.core();
    let desc = GpuBufferDesc {
        byte_len: 16,
        usage: GpuBufferUsage::VERTEX,
        update: GpuBufferUpdate::Dynamic,
    };
    let mut buffer = gpu
        .create_buffer(resources.as_com_ref(), desc, neocogi_com_sdk::ComOption::None)
        .into_result()
        .unwrap();
    let snapshot = gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap();
    snapshot.native(&mut Preparation::new(&core)).unwrap();
    drop(snapshot);
    for (offset, expected) in [(3, 3..5), (9, 3..11), (1, 1..11)] {
        testing::write_buffer(&mut gpu, buffer.as_com_mut(), offset, &[7, 8]).unwrap();
        let snapshot = gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap();
        assert_eq!(snapshot.dirty_range(), expected);
        assert!(snapshot.native(&mut Preparation::new(&other)).is_err());
        assert_eq!(snapshot.dirty_range(), expected);
    }
    let snapshot = gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap();
    snapshot.native(&mut Preparation::new(&core)).unwrap();
    drop(snapshot);
    testing::write_buffer(&mut gpu, buffer.as_com_mut(), 12, &[9]).unwrap();
    let snapshot = gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap();
    assert_eq!(snapshot.dirty_range(), 12..13);
    assert_eq!(core.created(), 1);
}

/// A same-device upload failure must preserve the pending interval across a
/// later edit. Holding a native owner between attempts would force another slot.
#[test]
fn failed_refresh_retries_the_union_on_the_same_allocation() {
    let (mut gpu, _group, resources) = setup();
    let core = gpu.core();
    let desc = GpuBufferDesc {
        byte_len: 16,
        usage: GpuBufferUsage::VERTEX,
        update: GpuBufferUpdate::Dynamic,
    };
    let mut buffer = gpu
        .create_buffer(resources.as_com_ref(), desc, neocogi_com_sdk::ComOption::None)
        .into_result()
        .unwrap();
    let snapshot = gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap();
    let address = Rc::as_ptr(&snapshot.native(&mut Preparation::new(&core)).unwrap());
    drop(snapshot);
    assert_eq!(core.created(), 1);

    let mut probe = testing::RefreshProbe { fail_next: true, ..Default::default() };
    testing::write_buffer(&mut gpu, buffer.as_com_mut(), 3, &[7, 8]).unwrap();
    let snapshot = gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap();
    let failed = snapshot.native(&mut Preparation::with_probe(&core, &mut probe));
    assert_eq!(failed.err().as_deref(), Some("injected buffer refresh failure"));
    assert_eq!(snapshot.dirty_range(), 3..5);
    assert_eq!(probe.attempts.len(), 1);
    assert_eq!(probe.attempts[0], 3..5);
    assert_eq!(probe.bytes, [0; 16]);
    drop(snapshot);

    testing::write_buffer(&mut gpu, buffer.as_com_mut(), 9, &[9, 10]).unwrap();
    let snapshot = gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap();
    let native = snapshot.native(&mut Preparation::with_probe(&core, &mut probe)).unwrap();
    assert_eq!(Rc::as_ptr(&native), address);
    assert_eq!(probe.attempts, [3..5, 3..11]);
    assert_eq!(probe.bytes, [0, 0, 0, 7, 8, 0, 0, 0, 0, 9, 10, 0, 0, 0, 0, 0]);
    drop((native, snapshot));

    testing::write_buffer(&mut gpu, buffer.as_com_mut(), 12, &[11]).unwrap();
    let snapshot = gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap();
    for _ in 0..2 {
        let native = snapshot.native(&mut Preparation::with_probe(&core, &mut probe)).unwrap();
        assert_eq!(Rc::as_ptr(&native), address);
    }
    assert_eq!(probe.attempts, [3..5, 3..11, 12..13]);
    assert_eq!(probe.bytes[12], 11);
    assert_eq!(core.created(), 1);
}

/// Writes coalesce while all captures are busy. A release makes the latest
/// revision capturable without another write, including untouched older bytes.
#[test]
fn dynamic_shadow_accepts_edits_while_every_capture_is_pinned() {
    let (mut gpu, _domain, resources) = setup();
    let mut buffer = gpu
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage::UNIFORM,
                update: GpuBufferUpdate::Dynamic,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let mut held = Vec::new();
    for i in 0..3u8 {
        testing::write_buffer(&mut gpu, buffer.as_com_mut(), i.into(), &[i + 1]).unwrap();
        let snapshot = gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap();
        assert!(Rc::ptr_eq(
            &snapshot,
            &gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap()
        ));
        held.push(snapshot);
    }
    for (offset, value) in [(3, 4), (0, 6), (3, 7)] {
        testing::write_buffer(&mut gpu, buffer.as_com_mut(), offset, &[value]).unwrap();
    }
    assert!(matches!(gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()), Err(RENDER_E_BUSY)));
    let mut output = NcOutputBuffer::new();
    gpu.read_buffer(buffer.as_com_ref(), output.output(0, 4)).into_result().unwrap();
    assert_eq!(output.as_slice(), &[6, 2, 3, 7]);
    assert_eq!(held[0].bytes.as_slice(), &[1, 0, 0, 0]);
    assert_eq!(held[1].bytes.as_slice(), &[1, 2, 0, 0]);
    assert_eq!(held[2].bytes.as_slice(), &[1, 2, 3, 0]);
    drop(held.remove(0));
    let current = gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap();
    assert_eq!(current.key.revision, 6);
    assert_eq!(current.bytes.as_slice(), output.as_slice());
    assert_eq!(gpu.live_bytes(resources.as_com_ref()).unwrap(), 16);
}

#[test]
fn streamed_replacement_clears_shorter_tails_without_mutating_older_captures() {
    let (mut gpu, _domain, resources) = setup();
    let mut buffer = gpu
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 16,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Streamed,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    testing::write_buffer(&mut gpu, buffer.as_com_mut(), 0, &[0xA5; 16]).unwrap();
    let old = gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap();
    testing::write_buffer(&mut gpu, buffer.as_com_mut(), 4, &[0xB6; 4]).unwrap();
    let new = gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap();
    assert_eq!(old.bytes().as_slice(), &[0xA5; 16]);
    assert_eq!(&new.bytes().as_slice()[..4], &[0; 4]);
    assert_eq!(&new.bytes().as_slice()[4..8], &[0xB6; 4]);
    assert_eq!(&new.bytes().as_slice()[8..], &[0; 8]);
}

/// Invalid masks and incompatible writers must fail before taking quota.
#[test]
fn validate_masks_and_initial_contents_on_the_generated_interfaces() {
    use neocogi_com_sdk::ComOption;
    let (mut gpu, _domain, resources) = setup();
    let group = resources.as_com_ref();
    let desc = GpuBufferDesc {
        byte_len: 4,
        usage: GpuBufferUsage::UNIFORM,
        update: GpuBufferUpdate::Dynamic,
    };
    for usage in [
        GpuBufferUsage { bits: 0 },
        GpuBufferUsage { bits: 1 << 31 },
        GpuBufferUsage::COPY_DST,
        GpuBufferUsage::TRANSFORM_FEEDBACK,
    ] {
        assert!(matches!(
            gpu.create_buffer(group, GpuBufferDesc { usage, ..desc }, ComOption::None),
            ComResult::Err(NC_E_INVALID_ARG)
        ));
    }
    let image = GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Dynamic);
    for usage in [
        GpuTextureUsage { bits: 0 },
        GpuTextureUsage { bits: 1 << 31 },
        GpuTextureUsage::COPY_DST,
        GpuTextureUsage::RENDER_ATTACHMENT,
    ] {
        assert!(matches!(
            gpu.create_texture(group, GpuTextureDesc { usage, ..image }, ComOption::None),
            ComResult::Err(NC_E_INVALID_ARG)
        ));
    }
    assert_eq!(gpu.live_bytes(group).unwrap(), 0);
    let provider = neocogi_platform::render::source::Bytes::source(vec![1, 2, 3, 4]);
    let source = ComOption::Some(provider.as_com_ref());
    let buffer = gpu.create_buffer(group, desc, source).into_result().unwrap();
    let texture = gpu.create_texture(group, image, source).into_result().unwrap();
    assert!(buffer.query_ref::<IGpuTextureAbi>().is_err());
    assert!(texture.query_ref::<IGpuBufferAbi>().is_err());
    assert_eq!(gpu.texture_info(texture.as_com_ref()).into_result(), Ok(image));
    assert_eq!(gpu.texture_snapshot(group, texture.as_com_ref()).unwrap().pixels().unwrap(), &[1, 2, 3, 4]);
    assert_eq!(gpu.buffer_snapshot(group, buffer.as_com_ref()).unwrap().bytes().as_slice(), &[1, 2, 3, 4]);
    assert_eq!(gpu.live_bytes(group).unwrap(), 20);
}

#[test]
fn pitched_texture_transfers_validate_before_replacing_rows() {
    let (mut gpu, _domain, resources) = setup();
    let mut texture = gpu
        .create_texture(
            resources.as_com_ref(),
            GpuTextureDesc::sampled_2d(Size { width: 3, height: 2 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Dynamic),
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let region = GpuTextureRegion {
        mip: 0,
        x: 1,
        y: 0,
        z: 0,
        width: 1,
        height: 2,
        depth: 1,
    };
    let layout = GpuImageLayout { offset: 2, row_bytes: 6, slice_bytes: 12 };
    let source = neocogi_platform::render::source::Bytes::source(vec![0; 11]);
    assert_eq!(
        gpu.upload_texture(texture.as_com_mut(), region, layout, source.as_com_ref()),
        ComResult::Err(NC_E_OUT_OF_RANGE)
    );
    let source = neocogi_platform::render::source::Bytes::source(vec![9, 9, 1, 2, 3, 4, 9, 9, 5, 6, 7, 8, 9]);
    for bad in [GpuImageLayout { row_bytes: 3, ..layout }, GpuImageLayout { slice_bytes: 11, ..layout }] {
        assert_eq!(
            gpu.upload_texture(texture.as_com_mut(), region, bad, source.as_com_ref()),
            ComResult::Err(NC_E_INVALID_ARG)
        );
    }
    for bad in [GpuTextureRegion { x: u32::MAX, ..region }, GpuTextureRegion { y: 1, ..region }] {
        assert_eq!(
            gpu.upload_texture(texture.as_com_mut(), bad, layout, source.as_com_ref()),
            ComResult::Err(NC_E_OUT_OF_RANGE)
        );
    }
    assert_eq!(
        gpu.upload_texture(texture.as_com_mut(), region, GpuImageLayout { offset: u64::MAX, ..layout }, source.as_com_ref()),
        ComResult::Err(NC_E_OUT_OF_RANGE)
    );
    assert_eq!(
        gpu.texture_snapshot(resources.as_com_ref(), texture.as_com_ref()).unwrap().pixels().unwrap(),
        &[0; 24]
    );
    gpu.upload_texture(texture.as_com_mut(), region, layout, source.as_com_ref())
        .into_result()
        .unwrap();
    let capture = gpu.texture_snapshot(resources.as_com_ref(), texture.as_com_ref()).unwrap();
    assert_eq!(
        capture.pixels().unwrap(),
        &[0, 0, 0, 0, 1, 2, 3, 4, 0, 0, 0, 0, 0, 0, 0, 0, 5, 6, 7, 8, 0, 0, 0, 0]
    );
}

#[repr(C)]
#[derive(Clone, Copy)]
/// Application-owned layout; the driver and NCIDL schema never define this vertex.
struct Vertex {
    x: f32,
    y: f32,
}
// SAFETY: Two little-endian f32 values have initialized unrestricted bits and no
// padding. This fixture's explicit vertex interpretation has stride eight.
unsafe impl GpuElement for Vertex {}

#[test]
fn generic_factory_wraps_original_driver_buffers_without_vertex_interfaces() {
    let (mut gpu, _domain, resources) = setup();
    let factory = TypedGpuBufferFactory::new(resources.clone());
    let mut buffer = factory
        .create_streamed::<Vertex>(gpu.encoder(), TypedGpuBufferDesc::Vertex { element_count: 2 })
        .unwrap();
    let identity = buffer.as_gpu_buffer().as_raw().object;
    assert_eq!(buffer.element_count(), 2);
    assert_eq!(buffer.element_stride(), 8);
    for value in 0..10 {
        buffer
            .upload(gpu.encoder(), 0, &[Vertex { x: value as f32, y: 2.0 }, Vertex { x: 3.0, y: 4.0 }])
            .unwrap();
        assert_eq!(buffer.as_gpu_buffer().as_raw().object, identity);
        let capture = gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_gpu_buffer()).unwrap();
        assert_eq!(&capture.bytes().as_slice()[..4], &(value as f32).to_le_bytes());
    }
    assert_eq!(buffer.into_gpu_buffer().as_raw().object, identity);
}

#[test]
fn typed_uniform_transfers_use_element_offsets_and_validate_before_allocation() {
    let (mut gpu, _domain, resources) = setup();
    let factory = TypedGpuBufferFactory::new(resources.clone());

    assert!(
        factory
            .create_dynamic::<[u8; 0]>(gpu.encoder(), TypedGpuBufferDesc::Vertex { element_count: 2 })
            .is_err()
    );
    assert!(
        factory
            .create_dynamic::<u32>(gpu.encoder(), TypedGpuBufferDesc::Vertex { element_count: u64::MAX })
            .is_err()
    );
    assert_eq!(gpu.live_bytes(resources.as_com_ref()).unwrap(), 0);
    let mut uniform = factory
        .create_dynamic::<[u8; 4]>(gpu.encoder(), TypedGpuBufferDesc::Uniform { element_count: 4 })
        .unwrap();
    uniform.upload(gpu.encoder(), 0, &[[1; 4], [2; 4], [3; 4], [4; 4]]).unwrap();
    let mut row = [[0; 4]; 2];
    uniform.read(gpu.encoder(), 2, &mut row).unwrap();
    assert_eq!(row, [[3; 4], [4; 4]]);
    assert_eq!(uniform.upload(gpu.encoder(), u64::MAX, &[[5; 4]]), Err(NC_E_OUT_OF_RANGE));
    assert_eq!(uniform.read(gpu.encoder(), 3, &mut row), Err(NC_E_OUT_OF_RANGE));
    let snapshot = gpu.buffer_snapshot(resources.as_com_ref(), uniform.as_gpu_buffer()).unwrap();
    assert_eq!(snapshot.bytes().as_slice(), &[1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4]);
}

#[test]
fn observed_native_loss_rejects_transfers() {
    let (mut gpu, _domain, resources) = setup();
    let mut buffer = gpu
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Dynamic,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    gpu.core().lose();
    assert_eq!(
        gpu.upload_buffer(buffer.as_com_mut(), NcCopyFromBufferOffset::new(0, &[1; 4])),
        neocogi_com_sdk::ComResult::Err(RENDER_E_BACKEND)
    );
}

/// Texture capacity is charged exactly once per slot, with no extra mapping scratch.
#[test]
fn texture_capacity_is_fixed_and_failed_creation_refunds_every_slot() {
    let (mut gpu, _domain, resources) = setup();
    let desc = GpuTextureDesc::sampled_2d(Size { width: 2, height: 2 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Static);
    let texture = gpu
        .create_texture(
            resources.as_com_ref(),
            GpuTextureDesc { update: GpuBufferUpdate::Dynamic, ..desc },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let account = gpu.domain(resources.as_com_ref()).unwrap().account.clone();
    assert_eq!(account.live_bytes(), 16);
    drop(texture);
    assert_eq!(gpu.live_bytes(resources.as_com_ref()).unwrap(), 0);
    assert_eq!(account.live_bytes(), 0);
    let limited = gpu
        .group(RenderGroupLimits { live_bytes: 47, ..Default::default() }, Default::default())
        .unwrap();
    let resources = limited.resources().into_result().unwrap();
    assert!(matches!(
        gpu.create_texture(
            resources.as_com_ref(),
            GpuTextureDesc {
                update: GpuBufferUpdate::Streamed,
                ..desc
            },
            neocogi_com_sdk::ComOption::None
        ),
        neocogi_com_sdk::ComResult::Err(NC_E_OUT_OF_RANGE)
    ));
    assert_eq!(gpu.live_bytes(resources.as_com_ref()).unwrap(), 0);
}

/// Static resources expose their exact initial CPU contents without becoming writable.
#[test]
fn static_reads_and_closed_transfers_obey_existing_authority() {
    let (mut gpu, domain, resources) = setup();
    let source = neocogi_platform::render::source::Bytes::source(vec![4, 5, 6, 7]);
    let mut buffer = gpu
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Static,
            },
            neocogi_com_sdk::ComOption::Some(source.as_com_ref()),
        )
        .into_result()
        .unwrap();
    let mut output = NcOutputBuffer::new();
    gpu.read_buffer(buffer.as_com_ref(), output.output(1, 2)).into_result().unwrap();
    assert_eq!(output.as_slice(), &[5, 6]);
    assert_eq!(
        gpu.upload_buffer(buffer.as_com_mut(), NcCopyFromBufferOffset::new(0, &[9])),
        neocogi_com_sdk::ComResult::Err(RENDER_E_PERMISSION)
    );
    assert_eq!(
        gpu.upload_buffer(buffer.as_com_mut(), NcCopyFromBufferOffset::new(4, &[])),
        neocogi_com_sdk::ComResult::Err(RENDER_E_PERMISSION)
    );
    let mut mutable = gpu
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Dynamic,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    drop(domain);
    assert_eq!(
        gpu.upload_buffer(mutable.as_com_mut(), NcCopyFromBufferOffset::new(0, &[9])),
        neocogi_com_sdk::ComResult::Err(NC_E_DROPPED)
    );
    assert_eq!(
        gpu.read_buffer(buffer.as_com_ref(), output.output(0, 1)),
        neocogi_com_sdk::ComResult::Err(NC_E_DROPPED)
    );
    assert!(output.is_empty());
}

/// Only a binding can impose stride and capacity on a linear buffer.
#[test]
fn vertex_records_define_capacity_independently_of_pipelines() {
    let (mut gpu, _domain, resources) = setup();
    let desc = TypedGpuBufferDesc::Vertex { element_count: 4 }
        .resolve::<[f32; 4]>(GpuBufferUpdate::Static)
        .unwrap();
    assert!(matches!(
        desc,
        GpuBufferDesc {
            byte_len: 64,
            usage: GpuBufferUsage::VERTEX,
            update: GpuBufferUpdate::Static
        }
    ));
    assert_eq!(desc.checked_len(), Ok(64));
    let short = neocogi_platform::render::source::Bytes::source(vec![0; 60]);
    assert!(matches!(
        gpu.create_buffer(resources.as_com_ref(), desc, neocogi_com_sdk::ComOption::Some(short.as_com_ref())),
        ComResult::Err(NC_E_INVALID_ARG)
    ));
    for stride in [1, 6] {
        let span = GpuVertexStreamInfo { offset: 1, stride, element_count: 1 };
        assert_eq!(span.checked_end(desc, 252), Ok(1 + u64::from(stride)));
        assert!(crate::gpu::vertex::validate_span(span, desc).is_ok());
    }
    for stride in [0, 256] {
        assert!(GpuVertexStreamInfo { offset: 0, stride, element_count: 1 }.checked_end(desc, 252).is_err());
    }
    assert_eq!(
        GpuBufferDesc {
            byte_len: MAX_BUFFER_BYTES as u64,
            ..desc
        }
        .checked_len(),
        Ok(MAX_BUFFER_BYTES)
    );
    assert_eq!(
        GpuBufferDesc {
            byte_len: MAX_BUFFER_BYTES as u64 + 4,
            ..desc
        }
        .checked_len(),
        Err(NC_E_OUT_OF_RANGE)
    );
    let combined = GpuBufferDesc {
        update: GpuBufferUpdate::Dynamic,
        usage: GpuBufferUsage::VERTEX | GpuBufferUsage::UNIFORM,
        ..desc
    };
    let owner = gpu
        .create_buffer(resources.as_com_ref(), combined, neocogi_com_sdk::ComOption::None)
        .into_result()
        .unwrap();
    assert_eq!(gpu.buffer_info(owner.as_com_ref()).into_result().unwrap(), combined);
    let stream = GpuVertexStreamInfo { offset: 16, stride: 16, element_count: 3 };
    assert_eq!(stream.checked_end(combined, 252), Ok(64));
    assert_eq!(GpuVertexStreamInfo { offset: 20, ..stream }.checked_end(combined, 252), Err(NC_E_OUT_OF_RANGE));
    assert!(neocogi_platform::render::buffer::TypedGpuBuffer::<u32>::wrap(gpu.encoder(), owner).is_ok());
}

/// Rotate through every slot. An old slot must receive edits from all intervening revisions.
#[test]
fn preserving_edits_rotate_without_recycling_keys() {
    let (mut gpu, _group, resources) = setup();
    let mut handle = gpu
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage::UNIFORM,
                update: GpuBufferUpdate::Dynamic,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let first = gpu.buffer_snapshot(resources.as_com_ref(), handle.as_com_ref()).unwrap();
    let id = first.key.storage;
    let first_address = Rc::as_ptr(&first);
    assert_eq!(first.key.revision, 0);
    assert_eq!(gpu.live_bytes(resources.as_com_ref()).unwrap(), 16);
    testing::write_buffer(&mut gpu, handle.as_com_mut(), 1, &[1, 2]).unwrap();
    let second = gpu.buffer_snapshot(resources.as_com_ref(), handle.as_com_ref()).unwrap();
    assert_eq!(gpu.live_bytes(resources.as_com_ref()).unwrap(), 16);
    assert_eq!(first.bytes.as_slice(), &[0; 4]);
    assert_eq!(second.bytes.as_slice(), &[0, 1, 2, 0]);
    assert_eq!(second.key, ContentKey { storage: id, revision: 1 });
    drop(first);
    testing::write_buffer(&mut gpu, handle.as_com_mut(), 2, &[3]).unwrap();
    let third = gpu.buffer_snapshot(resources.as_com_ref(), handle.as_com_ref()).unwrap();
    assert_ne!(Rc::as_ptr(&third), first_address);
    assert_eq!(third.key, ContentKey { storage: id, revision: 2 });
    assert_eq!(third.bytes.as_slice(), &[0, 1, 3, 0]);
    assert_eq!(second.bytes.as_slice(), &[0, 1, 2, 0]);
    testing::write_buffer(&mut gpu, handle.as_com_mut(), 0, &[4]).unwrap();
    let fourth = gpu.buffer_snapshot(resources.as_com_ref(), handle.as_com_ref()).unwrap();
    assert_eq!(Rc::as_ptr(&fourth), first_address);
    assert_eq!(fourth.key, ContentKey { storage: id, revision: 3 });
    assert_eq!(fourth.bytes.as_slice(), &[4, 1, 3, 0]);
    drop((second, third));
}

/// Exhaustion cannot wrap to a valid cached identity or partially publish a patch.
#[test]
fn exhausted_content_id_or_revision_does_not_change_storage() {
    let mut manager = ResourceManager::<Backend>::new();
    manager.last_storage = u64::MAX - 1;
    let mut key = manager.content_key().unwrap();
    assert_eq!(key.storage, u64::MAX);
    assert_eq!(manager.content_key(), Err(NC_E_OUT_OF_RANGE));
    key.revision = u64::MAX;
    let (mut gpu, _controller, resources) = setup();
    let group = gpu.tables().resource_group(resources.as_com_ref()).unwrap();
    let mut buffer = BufferObject::create(
        &group,
        key,
        GpuBufferDesc {
            byte_len: 4,
            usage: GpuBufferUsage::UNIFORM,
            update: GpuBufferUpdate::Dynamic,
        },
        None,
    )
    .unwrap();
    assert_eq!(buffer.write_bytes(0, &[1]), Err(NC_E_OUT_OF_RANGE));
    let snapshot = buffer.linear().unwrap();
    assert_eq!(snapshot.key, key);
    assert_eq!(snapshot.bytes.as_slice(), &[0; 4]);
    assert!(snapshot.dirty.get().is_none());
}

mod mapping {
    use super::*;
    use neocogi_com_sdk::ComResult;

    /// Nonzero map base catches offset handling in both directions.
    fn info(mode: GpuMapMode) -> GpuMapInfo {
        GpuMapInfo {
            offset: 2,
            byte_len: 4,
            mode,
            invalidate: GpuInvalidate::Preserve,
            explicit_flush: false,
            unsynchronized: false,
        }
    }

    /// Actual generated input/output offsets are relative to the map.
    #[test]
    fn staged_edits_exclude_direct_operations_and_commit_once() {
        let (mut gpu, _group, r) = setup();
        let mut buffer = gpu
            .create_buffer(
                r.as_com_ref(),
                GpuBufferDesc {
                    byte_len: 8,
                    usage: GpuBufferUsage::UNIFORM,
                    update: GpuBufferUpdate::Dynamic,
                },
                neocogi_com_sdk::ComOption::None,
            )
            .into_result()
            .unwrap();
        testing::write_buffer(&mut gpu, buffer.as_com_mut(), 0, &[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        let captured = gpu.buffer_snapshot(r.as_com_ref(), buffer.as_com_ref()).unwrap();
        let mut map = gpu.encoder().begin_map(buffer.as_com_mut(), info(GpuMapMode::ReadWrite)).into_result().unwrap();
        assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), 36);
        assert_eq!(
            gpu.encoder().begin_map(buffer.as_com_mut(), info(GpuMapMode::Read)).into_result().err(),
            Some(RENDER_E_BUSY)
        );
        let mut out = NcOutputBuffer::new();
        assert_eq!(gpu.read_buffer(buffer.as_com_ref(), out.output(0, 1)), ComResult::Err(RENDER_E_BUSY));
        assert_eq!(
            gpu.upload_buffer(buffer.as_com_mut(), NcCopyFromBufferOffset::new(0, &[8])),
            ComResult::Err(RENDER_E_BUSY)
        );
        assert_eq!(
            gpu.encoder().write_map(map.as_com_mut(), NcCopyFromBufferOffset::new(3, &[7, 8])),
            ComResult::Err(NC_E_OUT_OF_RANGE)
        );
        gpu.encoder()
            .write_map(map.as_com_mut(), NcCopyFromBufferOffset::new(1, &[9, 8]))
            .into_result()
            .unwrap();
        gpu.encoder().read_map(map.as_com_ref(), out.output(1, 3)).into_result().unwrap();
        assert_eq!(out.as_slice(), &[9, 8, 6]);
        assert_eq!(gpu.encoder().flush_map(map.as_com_mut(), 0, 1), ComResult::Err(RENDER_E_STATE));
        gpu.encoder().end_map(map.as_com_mut()).into_result().unwrap();
        assert_eq!(gpu.encoder().end_map(map.as_com_mut()), ComResult::Err(RENDER_E_EXPIRED));
        assert_eq!(gpu.encoder().cancel_map(map.as_com_mut()), ComResult::Err(RENDER_E_EXPIRED));
        let current = gpu.buffer_snapshot(r.as_com_ref(), buffer.as_com_ref()).unwrap();
        assert_eq!(current.bytes.as_slice(), &[1, 2, 3, 9, 8, 6, 7, 8]);
        assert_eq!(captured.bytes.as_slice(), &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(current.key.revision, captured.key.revision + 1);
        assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), 32);
    }

    /// Later unflushed writes cannot retroactively change an earlier flush.
    #[test]
    fn explicit_flush_snapshots_overlap_and_obey_initialization() {
        let (mut gpu, _group, r) = setup();
        for (invalidate, expected) in [
            (GpuInvalidate::Preserve, [1, 1, 2, 7, 8, 1, 1, 1]),
            (GpuInvalidate::Range, [1, 1, 2, 7, 8, 0, 1, 1]),
            (GpuInvalidate::Buffer, [0, 0, 2, 7, 8, 0, 0, 0]),
        ] {
            let mut buffer = gpu
                .create_buffer(
                    r.as_com_ref(),
                    GpuBufferDesc {
                        byte_len: 8,
                        usage: GpuBufferUsage::UNIFORM,
                        update: GpuBufferUpdate::Dynamic,
                    },
                    neocogi_com_sdk::ComOption::None,
                )
                .into_result()
                .unwrap();
            testing::write_buffer(&mut gpu, buffer.as_com_mut(), 0, &[1; 8]).unwrap();
            let request = GpuMapInfo {
                explicit_flush: true,
                invalidate,
                unsynchronized: true,
                ..info(GpuMapMode::Write)
            };
            let mut map = gpu.encoder().begin_map(buffer.as_com_mut(), request).into_result().unwrap();
            assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), 40);
            assert_eq!(
                gpu.encoder().read_map(map.as_com_ref(), NcOutputBuffer::new().output(0, 1)),
                ComResult::Err(RENDER_E_PERMISSION)
            );
            gpu.encoder()
                .write_map(map.as_com_mut(), NcCopyFromBufferOffset::new(0, &[2, 3, 4, 5]))
                .into_result()
                .unwrap();
            gpu.encoder().flush_map(map.as_com_mut(), 0, 2).into_result().unwrap();
            gpu.encoder()
                .write_map(map.as_com_mut(), NcCopyFromBufferOffset::new(0, &[6, 7, 8, 9]))
                .into_result()
                .unwrap();
            gpu.encoder().flush_map(map.as_com_mut(), 1, 2).into_result().unwrap();
            assert_eq!(gpu.encoder().flush_map(map.as_com_mut(), u64::MAX, 1), ComResult::Err(NC_E_OUT_OF_RANGE));
            gpu.encoder()
                .write_map(map.as_com_mut(), NcCopyFromBufferOffset::new(0, &[0; 4]))
                .into_result()
                .unwrap();
            gpu.encoder().end_map(map.as_com_mut()).into_result().unwrap();
            assert_eq!(gpu.buffer_snapshot(r.as_com_ref(), buffer.as_com_ref()).unwrap().bytes.as_slice(), &expected);
        }
    }

    /// Wrong-device calls, cancellation, abandonment and revocation never publish edits.
    #[test]
    fn mapping_expiry_and_failed_commit_release_exclusion() {
        let (mut gpu, group, r) = setup();
        let (mut foreign, _other, _) = setup();
        let mut buffer = gpu
            .create_buffer(
                r.as_com_ref(),
                GpuBufferDesc {
                    byte_len: 8,
                    usage: GpuBufferUsage::UNIFORM,
                    update: GpuBufferUpdate::Dynamic,
                },
                neocogi_com_sdk::ComOption::None,
            )
            .into_result()
            .unwrap();
        let pinned = gpu.buffer_snapshot(r.as_com_ref(), buffer.as_com_ref()).unwrap();
        let request = info(GpuMapMode::Write);
        let mut token = gpu.encoder().begin_map(buffer.as_com_mut(), request).into_result().unwrap();
        assert_eq!(foreign.encoder().end_map(token.as_com_mut()), ComResult::Err(RENDER_E_OWNER));
        gpu.encoder()
            .write_map(token.as_com_mut(), NcCopyFromBufferOffset::new(0, &[7; 4]))
            .into_result()
            .unwrap();
        gpu.encoder().cancel_map(token.as_com_mut()).into_result().unwrap();
        let abandoned = gpu.encoder().begin_map(buffer.as_com_mut(), request).into_result().unwrap();
        drop(abandoned);
        testing::write_buffer(&mut gpu, buffer.as_com_mut(), 0, &[1]).unwrap();
        let second = gpu.buffer_snapshot(r.as_com_ref(), buffer.as_com_ref()).unwrap();
        assert_eq!(second.bytes.as_slice(), &[1, 0, 0, 0, 0, 0, 0, 0]);
        let mut token = gpu.encoder().begin_map(buffer.as_com_mut(), request).into_result().unwrap();
        gpu.encoder()
            .write_map(token.as_com_mut(), NcCopyFromBufferOffset::new(1, &[2]))
            .into_result()
            .unwrap();
        assert_eq!(gpu.encoder().end_map(token.as_com_mut()), ComResult::Ok(()));
        assert_eq!(gpu.encoder().end_map(token.as_com_mut()), ComResult::Err(RENDER_E_EXPIRED));
        assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), 32);
        drop(pinned);
        testing::write_buffer(&mut gpu, buffer.as_com_mut(), 1, &[3]).unwrap();
        let mut token = gpu.encoder().begin_map(buffer.as_com_mut(), request).into_result().unwrap();
        drop(group);
        assert_eq!(
            gpu.read_buffer(buffer.as_com_ref(), NcOutputBuffer::new().output(0, 1)),
            ComResult::Err(NC_E_DROPPED)
        );
        assert_eq!(
            gpu.upload_buffer(buffer.as_com_mut(), NcCopyFromBufferOffset::new(0, &[1])),
            ComResult::Err(NC_E_DROPPED)
        );
        assert_eq!(
            gpu.encoder().write_map(token.as_com_mut(), NcCopyFromBufferOffset::new(0, &[1])),
            ComResult::Err(NC_E_DROPPED)
        );
        assert_eq!(gpu.encoder().end_map(token.as_com_mut()), ComResult::Err(NC_E_DROPPED));
        assert_eq!(gpu.encoder().end_map(token.as_com_mut()), ComResult::Err(RENDER_E_EXPIRED));
    }

    /// Reject combinations that cannot return coherent CPU bytes and check
    /// map-relative reads without granting writes to static data.
    #[test]
    fn mapping_validates_modes_ranges_and_permissions_on_the_wire() {
        let (mut gpu, _group, r) = setup();
        let source = neocogi_platform::render::source::Bytes::source(vec![1, 2, 3, 4, 5, 6, 7, 8]);
        let mut buffer = gpu
            .create_buffer(
                r.as_com_ref(),
                GpuBufferDesc {
                    byte_len: 8,
                    usage: GpuBufferUsage::UNIFORM,
                    update: GpuBufferUpdate::Static,
                },
                neocogi_com_sdk::ComOption::Some(source.as_com_ref()),
            )
            .into_result()
            .unwrap();
        let read = info(GpuMapMode::Read);
        for (request, status) in [
            (GpuMapInfo { mode: GpuMapMode(99), ..read }, neocogi_com_sdk::NC_E_INVALID_TAG),
            (GpuMapInfo { byte_len: 0, ..read }, NC_E_INVALID_ARG),
            (GpuMapInfo { offset: u64::MAX, ..read }, NC_E_OUT_OF_RANGE),
            (GpuMapInfo { invalidate: GpuInvalidate::Range, ..read }, NC_E_INVALID_ARG),
            (GpuMapInfo { explicit_flush: true, ..read }, NC_E_INVALID_ARG),
            (GpuMapInfo { unsynchronized: true, ..read }, NC_E_INVALID_ARG),
            (info(GpuMapMode::Write), RENDER_E_PERMISSION),
            (info(GpuMapMode::ReadWrite), RENDER_E_PERMISSION),
        ] {
            assert_eq!(gpu.encoder().begin_map(buffer.as_com_mut(), request).into_result().err(), Some(status));
            assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), 8);
        }
        let mut token = gpu.encoder().begin_map(buffer.as_com_mut(), read).into_result().unwrap();
        let mut out = NcOutputBuffer::new();
        gpu.encoder().read_map(token.as_com_ref(), out.output(0, 4)).into_result().unwrap();
        assert_eq!(out.as_slice(), &[3, 4, 5, 6]);
        assert_eq!(
            gpu.encoder().write_map(token.as_com_mut(), NcCopyFromBufferOffset::new(0, &[])),
            ComResult::Err(RENDER_E_PERMISSION)
        );
        gpu.encoder().end_map(token.as_com_mut()).into_result().unwrap();
        assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), 8);
        let mut token = gpu.encoder().begin_map(buffer.as_com_mut(), read).into_result().unwrap();
        drop(buffer);
        assert_eq!(gpu.encoder().end_map(token.as_com_mut()), ComResult::Err(RENDER_E_EXPIRED));
    }

    /// Streamed maps begin with old contents for reading. A nonempty edit
    /// replaces them, including the bytes outside the mapped interval.
    #[test]
    fn streamed_mapping_preserves_only_until_the_first_committed_edit() {
        let (mut gpu, _group, r) = setup();
        let mut buffer = gpu
            .create_buffer(
                r.as_com_ref(),
                GpuBufferDesc {
                    byte_len: 8,
                    usage: GpuBufferUsage::UNIFORM,
                    update: GpuBufferUpdate::Streamed,
                },
                neocogi_com_sdk::ComOption::None,
            )
            .into_result()
            .unwrap();
        testing::write_buffer(&mut gpu, buffer.as_com_mut(), 0, &[9; 8]).unwrap();
        let initial = gpu.buffer_snapshot(r.as_com_ref(), buffer.as_com_ref()).unwrap();
        let request = GpuMapInfo {
            explicit_flush: true,
            ..info(GpuMapMode::Write)
        };
        let mut token = gpu.encoder().begin_map(buffer.as_com_mut(), request).into_result().unwrap();
        gpu.encoder()
            .write_map(token.as_com_mut(), NcCopyFromBufferOffset::new(0, &[3]))
            .into_result()
            .unwrap();
        gpu.encoder().end_map(token.as_com_mut()).into_result().unwrap();
        assert_eq!(gpu.buffer_snapshot(r.as_com_ref(), buffer.as_com_ref()).unwrap().key, initial.key);
        let mut token = gpu.encoder().begin_map(buffer.as_com_mut(), info(GpuMapMode::ReadWrite)).into_result().unwrap();
        let mut out = NcOutputBuffer::new();
        gpu.encoder().read_map(token.as_com_ref(), out.output(0, 4)).into_result().unwrap();
        assert_eq!(out.as_slice(), &[9; 4]);
        gpu.encoder()
            .write_map(token.as_com_mut(), NcCopyFromBufferOffset::new(1, &[5]))
            .into_result()
            .unwrap();
        gpu.encoder().end_map(token.as_com_mut()).into_result().unwrap();
        let current = gpu.buffer_snapshot(r.as_com_ref(), buffer.as_com_ref()).unwrap();
        assert_eq!(current.bytes.as_slice(), &[0, 0, 0, 5, 0, 0, 0, 0]);
        assert_eq!(initial.bytes.as_slice(), &[9; 8]);
    }

    /// Invalidation alone is not a streamed write. Exercise idle reuse and
    /// rotation to a different slot while the old contents remain pinned.
    #[test]
    fn streamed_range_invalidation_without_edits_preserves_other_bytes() {
        let (mut gpu, _group, r) = setup();
        for explicit_flush in [false, true] {
            for pin in [false, true] {
                let mut buffer = gpu
                    .create_buffer(
                        r.as_com_ref(),
                        GpuBufferDesc {
                            byte_len: 8,
                            usage: GpuBufferUsage::UNIFORM,
                            update: GpuBufferUpdate::Streamed,
                        },
                        neocogi_com_sdk::ComOption::None,
                    )
                    .into_result()
                    .unwrap();
                testing::write_buffer(&mut gpu, buffer.as_com_mut(), 0, &[9; 8]).unwrap();
                let initial = pin.then(|| gpu.buffer_snapshot(r.as_com_ref(), buffer.as_com_ref()).unwrap());
                let request = GpuMapInfo {
                    explicit_flush,
                    invalidate: GpuInvalidate::Range,
                    ..info(GpuMapMode::Write)
                };
                let mut token = gpu.encoder().begin_map(buffer.as_com_mut(), request).into_result().unwrap();
                if explicit_flush {
                    gpu.encoder()
                        .write_map(token.as_com_mut(), NcCopyFromBufferOffset::new(1, &[4]))
                        .into_result()
                        .unwrap();
                }
                gpu.encoder().end_map(token.as_com_mut()).into_result().unwrap();
                let current = gpu.buffer_snapshot(r.as_com_ref(), buffer.as_com_ref()).unwrap();
                assert_eq!(current.bytes.as_slice(), &[9, 9, 0, 0, 0, 0, 9, 9]);
                if let Some(old) = initial {
                    assert_eq!(old.bytes.as_slice(), &[9; 8]);
                }
            }
        }
    }

    /// Map scratch is separate from the fixed charge. A pinned slot does not add a charge at commit.
    #[test]
    fn map_scratch_and_fixed_slots_share_the_byte_limit() {
        let (mut gpu, _group, _) = setup();
        let group = gpu
            .group(RenderGroupLimits { live_bytes: 36, ..Default::default() }, Default::default())
            .unwrap();
        let r = group.resources().into_result().unwrap();
        let mut buffer = gpu
            .create_buffer(
                r.as_com_ref(),
                GpuBufferDesc {
                    byte_len: 8,
                    usage: GpuBufferUsage::UNIFORM,
                    update: GpuBufferUpdate::Dynamic,
                },
                neocogi_com_sdk::ComOption::None,
            )
            .into_result()
            .unwrap();
        let old = gpu.buffer_snapshot(r.as_com_ref(), buffer.as_com_ref()).unwrap();
        let request = info(GpuMapMode::Write);
        assert_eq!(
            gpu.encoder()
                .begin_map(buffer.as_com_mut(), GpuMapInfo { explicit_flush: true, ..request })
                .into_result()
                .err(),
            Some(NC_E_OUT_OF_RANGE)
        );
        assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), 32);
        let mut token = gpu.encoder().begin_map(buffer.as_com_mut(), request).into_result().unwrap();
        gpu.encoder()
            .write_map(token.as_com_mut(), NcCopyFromBufferOffset::new(0, &[3]))
            .into_result()
            .unwrap();
        assert_eq!(gpu.encoder().end_map(token.as_com_mut()), ComResult::Ok(()));
        assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), 32);
        assert_ne!(gpu.buffer_snapshot(r.as_com_ref(), buffer.as_com_ref()).unwrap().key, old.key);
        assert_eq!(old.bytes.as_slice(), &[0; 8]);
        drop(old);
        testing::write_buffer(&mut gpu, buffer.as_com_mut(), 0, &[9]).unwrap();
    }
}
