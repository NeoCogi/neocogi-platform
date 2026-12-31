//! Real provider callbacks from inside generated device calls.
use super::*;
use crate::gpu::source::Bytes;
use crate::render::geometry::{create_geometry, GpuGeometryDesc, GpuVertexStream, GpuIndexDesc, GpuIndexData};
use crate::platform::tests::{Empty, assert_no_bootstrap};

mod publication;

const SIZE: Size = Size { width: 32, height: 24 };
const ROOT: Rect = Rect { x: 3, y: 3, width: 8, height: 8 };
const INFO: RenderInfo = RenderInfo {
    size: SIZE,
    invocation: 1,
    block_count: 0,
    clear: 0xff2030a0,
};

/// Construct a dedicated built-in device, avoiding any external plugin casts.
fn fixture() -> (ComBox<IRenderDeviceAbi>, NativeProbe, Rc<Counts>) {
    fixture_with_budget(Default::default())
}
/// Use device-wide live storage limits on the same real EGL path.
fn fixture_with_budget(budget: RenderBudget) -> (ComBox<IRenderDeviceAbi>, NativeProbe, Rc<Counts>) {
    let root = PlatformObject::new();
    let DrawableRequest::Gles3 { depth_bits } = requirements(&root).unwrap() else {
        panic!("GLES required")
    };
    let counts = Rc::<Counts>::default();
    let source = source(Pbuffer::new(counts.clone(), depth_bits)).unwrap();
    // SAFETY: the pbuffer owns this exact context, its display and original surfaces.
    let mut report = unsafe { attach_graphics(&root, source.as_com_ref(), budget) }.unwrap();
    let mut device = report.take_device().into_result().unwrap();
    // SAFETY: PlatformObject::new uses only this binary's built-in native backend.
    let probe = unsafe { NativeProbe::observe(&mut device) };
    (device, probe, counts)
}

/// A surface may be released from a callback while its target is in use.
fn surface(device: &mut IRenderDeviceWrapper) -> ComArc<IRenderSurfaceAbi> {
    let target = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    assert_no_bootstrap(&target.query().unwrap());
    target
}

#[derive(Debug, Clone, Copy)]
enum Operation {
    Geometry,
    Indices,
    Dynamic,
    Streamed,
    Static,
    Upload,
    Info,
    Read,
    Import,
    Prepare,
}

/// Keep storage selection independent of pipeline compilation and shader creation.
fn indexed_mesh(device: &mut ComBox<IRenderDeviceAbi>) -> Result<ComBox<IGpuGeometryAbi>, NcStatus> {
    create_geometry(
        &mut device.query_mut().unwrap(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[0, 1, 2]),
                sets_per_page: 1,
            }),
            ranges: &[GpuDrawRange { first: 0, count: 3 }],
        },
    )
}

/// Deleting the first unused allocation calls the application. A terminal
/// selection failure takes priority even when that callback drops the surface.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn creation_propagates_context_loss_during_buffer_deletion() {
    let _session = native_session();
    for release in [false, true] {
        let (mut device, _probe, counts) = fixture();
        let owner = surface(&mut device);
        let desc = GpuBufferDesc {
            byte_len: 4,
            usage: GpuBufferUsage::VERTEX,
            memory: GpuMemory::Upload,
        };
        let old = device.create_buffer(desc, neocogi_com_sdk::ComOption::None).into_result().unwrap();
        let selected = counts.clone();
        let mut surviving = Some(owner);
        let last_surface = if release { surviving.take() } else { None };
        counts.select.arm(1, move || {
            selected.fail_select.set(true);
            drop(last_surface);
        });
        drop(old);
        let result = create_geometry(
            &mut device.query_mut().unwrap(),
            GpuGeometryDesc {
                primitive: Default::default(),
                streams: &[],
                indices: None,
                ranges: &[GpuDrawRange { first: 0, count: 3 }],
            },
        );
        assert!(matches!(result, Err(RENDER_E_BACKEND)));
        assert_eq!(counts.select.remaining.get(), 0);
    }
}

/// The first buffer destructor triggers a nested release during selection.
/// Neither may block admission of the replacement at the exact byte limit.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn deletion_reclaims_another_buffer_released_by_the_provider() {
    let _session = native_session();
    let (mut device, probe, counts) = fixture_with_budget(RenderBudget {
        // Two 4-byte uploads or one 8-byte upload, three pages each.
        // Every page reserves both a CPU and a GLES allocation.
        live_bytes: 24,
        linear_backing_bytes: 48,
        transfer_bytes: 0,
        feedback_bytes: 0,
        ..Default::default()
    });
    let desc = GpuBufferDesc {
        byte_len: 4,
        usage: GpuBufferUsage::VERTEX,
        memory: GpuMemory::Upload,
    };
    let first = device.create_buffer(desc, neocogi_com_sdk::ComOption::None).into_result().unwrap();
    let second = device.create_buffer(desc, neocogi_com_sdk::ComOption::None).into_result().unwrap();
    counts.select.arm(1, move || drop(second));
    drop(first);
    let _new = device
        .create_buffer(GpuBufferDesc { byte_len: 8, ..desc }, neocogi_com_sdk::ComOption::None)
        .into_result()
        .unwrap();
    assert_eq!(counts.select.remaining.get(), 0);
    assert_eq!(probe.live_bytes(device.as_com_mut()).unwrap(), 24);
}

/// The last reference to a captured uniform disappears only when the
/// recorder notices that the deletion callback abandoned its frame.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn creation_discards_frames_abandoned_by_a_previous_drop() {
    let _session = native_session();
    let (mut device, probe, counts) = fixture();
    let owner = surface(&mut device);
    let pipeline = crate::gpu::testing::sampled::tint_pipeline(&mut device, &owner);
    let (frame, _view) = charged_view(&mut device, &owner, Some(pipeline.as_com_ref()));
    let desc = GpuBufferDesc { byte_len: 4, usage: GpuBufferUsage::VERTEX, memory: GpuMemory::Upload };
    let old = device.create_buffer(desc, neocogi_com_sdk::ComOption::None).into_result().unwrap();
    let _fill = probe.local(device.as_com_mut()).unwrap().fill_application_budget();
    counts.select.arm(1, move || drop(frame));
    drop(old);
    let _new = device.create_buffer(GpuBufferDesc { byte_len: 8, ..desc }, neocogi_com_sdk::ComOption::None).into_result().unwrap();
    assert_eq!(counts.select.remaining.get(), 0);
    assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_publications().0, 0);
}

/// A header can abandon the sole user of storage immediately before a scratch allocation.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn upload_header_abandonment_provides_scratch_headroom() {
    let _session = native_session();
    let (mut device, probe, _) = fixture();
    let owner = surface(&mut device);
    let pipeline = crate::gpu::testing::sampled::tint_pipeline(&mut device, &owner);
    let desc = GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Dynamic);
    let mut image = device.create_texture(desc, neocogi_com_sdk::ComOption::None).into_result().unwrap();
    let (frame, _view) = charged_view(&mut device, &owner, Some(pipeline.as_com_ref()));
    let _fill = probe.local(device.as_com_mut()).unwrap().fill_application_budget();
    let input = crate::gpu::resource::release_on_header(frame);
    let region = GpuTextureRegion { mip: 0, x: 0, y: 0, z: 0, width: 1, height: 1, depth: 1 };
    device.upload_texture(image.as_com_mut(), region, GpuImageLayout::tightly_packed(4, 1).unwrap(), input.as_com_ref()).into_result().unwrap();
    assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_publications().0, 0);
}

/// A never-drawn static buffer owns a native allocation. The texture's
/// provider releases it in byte_count, immediately before scratch admission.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn texture_scratch_reclaims_unused_native_buffer_during_header() {
    let _session = native_session();
    // With a capture, scratch already fits. The spare needs the released bytes.
    for capture in [false, true] {
        let (mut device, probe, _counts) = fixture_with_budget(RenderBudget {
            live_bytes: if capture { 12 } else { 8 },
            transfer_bytes: 0,
            feedback_bytes: 0,
            ..Default::default()
        });
        let desc = GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Dynamic);
        let mut image = device.create_texture(desc, neocogi_com_sdk::ComOption::None).into_result().unwrap();
        let _pin = capture.then(|| probe.local(device.as_com_mut()).unwrap().pin_texture(image.as_com_ref()));
        let old = device
            .create_buffer(
                GpuBufferDesc {
                    byte_len: 4,
                    usage: GpuBufferUsage::VERTEX,
                    memory: GpuMemory::Device,
                },
                neocogi_com_sdk::ComOption::Some(Bytes::source(vec![0; 4]).as_com_ref()),
            )
            .into_result()
            .unwrap();
        let input = crate::gpu::resource::release_on_header(old);
        assert_eq!(probe.live_bytes(device.as_com_mut()).unwrap(), 8);
        let region = GpuTextureRegion {
            mip: 0,
            x: 0,
            y: 0,
            z: 0,
            width: 1,
            height: 1,
            depth: 1,
        };
        device
            .upload_texture(image.as_com_mut(), region, GpuImageLayout::tightly_packed(4, 1).unwrap(), input.as_com_ref())
            .into_result()
            .unwrap();
        assert_eq!(probe.live_bytes(device.as_com_mut()).unwrap(), if capture { 8 } else { 4 });
    }
}

/// Close and destruction each invalidate admission even though make_current
/// succeeds. The old storage and the caller's output must remain untouched.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn resource_operations_survive_surface_release_during_selection() {
    use Operation::*;
    let _session = native_session();
    let (mut device, _, counts) = fixture();
    let image = device.create_image(Size { width: 1, height: 1 }, InitialGpuData::None).unwrap();
    let desc = GpuBufferDesc {
        byte_len: 4,
        usage: GpuBufferUsage::VERTEX,
        memory: GpuMemory::Device,
    };
    let sibling = device
        .create_buffer(GpuBufferDesc { memory: GpuMemory::Upload, ..desc }, neocogi_com_sdk::ComOption::None)
        .into_result()
        .unwrap();
    for op in [Geometry, Indices, Dynamic, Streamed, Static, Upload, Info, Read, Import, Prepare] {
        let owner = surface(&mut device);
        let mut buffer = device
            .create_buffer(GpuBufferDesc { memory: GpuMemory::Upload, ..desc }, neocogi_com_sdk::ComOption::None)
            .into_result()
            .unwrap();
        let page = crate::gpu::testing::upload_page(&mut device, buffer.as_com_mut(), &[4, 3, 2, 1]).unwrap();
        let mut next = device.acquire_upload_page(buffer.as_com_mut()).into_result().unwrap();
        let texture = device.import_texture(image.as_com_ref()).unwrap();
        let mut mesh = indexed_mesh(&mut device).unwrap();
        let mut output = NcOutputBuffer::new();
        let source = Bytes::source(vec![8; 4]);
        counts.select.arm(if matches!(op, Static) { 2 } else { 1 }, move || drop(owner));
        match op {
            Geometry => indexed_mesh(&mut device).map(drop).unwrap(),
            Indices => device
                .append_indices_u16(mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, &[1, 1, 2]))
                .into_result()
                .map(drop)
                .unwrap(),
            Dynamic => device
                .create_buffer(GpuBufferDesc { memory: GpuMemory::Upload, ..desc }, neocogi_com_sdk::ComOption::None)
                .into_result()
                .map(drop)
                .unwrap(),
            Streamed => device
                .create_buffer(GpuBufferDesc { memory: GpuMemory::Upload, ..desc }, neocogi_com_sdk::ComOption::None)
                .into_result()
                .map(drop)
                .unwrap(),
            Static => device
                .create_buffer(desc, neocogi_com_sdk::ComOption::Some(source.as_com_ref()))
                .into_result()
                .map(drop)
                .unwrap(),
            Upload => device
                .append_buffer(next.as_com_mut(), NcCopyFromBufferOffset::new(0, &[9; 4]))
                .into_result()
                .map(drop)
                .unwrap(),
            Read => device
                .read_page(page.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 4 }, output.output(0, 4))
                .into_result()
                .unwrap(),
            Info => device.buffer_info(buffer.as_com_ref()).into_result().map(drop).unwrap(),
            Import => device.import_texture(image.as_com_ref()).map(drop).unwrap(),
            Prepare => device.prepare_texture(texture.as_com_ref()).map(drop).unwrap(),
        };
        assert_eq!(counts.select.remaining.get(), 0);
        if matches!(op, Read) {
            assert_eq!(output.as_slice(), &[4, 3, 2, 1]);
        }
        device.buffer_info(sibling.as_com_ref()).into_result().unwrap();
    }
    assert_eq!(counts.swaps.get(), 0);
}

/// A resource operation must release the recording in the same call, even
/// when its context callback drops the surface or reports a driver failure.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn resource_selection_releases_abandoned_frames_before_returning() {
    use Operation::*;
    let _session = native_session();
    let desc = GpuBufferDesc {
        byte_len: 4,
        usage: GpuBufferUsage::VERTEX,
        memory: GpuMemory::Device,
    };
    for op in [Geometry, Indices, Dynamic, Static, Upload] {
        for (fail, release_surface, expected) in [
            (false, false, Ok(())),
            (false, true, Ok(())),
            (true, false, Err(RENDER_E_BACKEND)),
            (true, true, Err(RENDER_E_BACKEND)),
        ] {
            // A failed make_current can leave this device unavailable.
            let (mut device, probe, counts) = fixture();
            let owner = surface(&mut device);
            let mut mesh = indexed_mesh(&mut device).unwrap();
            let mut buffer = device
                .create_buffer(GpuBufferDesc { memory: GpuMemory::Upload, ..desc }, neocogi_com_sdk::ComOption::None)
                .into_result()
                .unwrap();
            let mut page = device.acquire_upload_page(buffer.as_com_mut()).into_result().unwrap();
            let mut frame = device.begin_frame().into_result().unwrap();
            let mut view = device
                .begin_view(frame.as_com_mut(), owner.as_com_ref(), RenderViewRoot { local: ROOT, target: ROOT })
                .into_result()
                .unwrap();
            device.clear_color(view.as_com_mut(), INFO.clear).into_result().unwrap();
            let local = probe.local(device.as_com_mut()).unwrap();
            assert!(local.audit_pending(mesh.as_com_ref()) > 0);
            let before = local.audit_indices(mesh.as_com_ref());
            let release = if release_surface { Some(owner) } else { None };
            let selected = counts.clone();
            counts.select.arm(if matches!(op, Static) { 2 } else { 1 }, move || {
                selected.fail_select.set(fail);
                drop(frame);
                drop(release);
            });
            let status = match op {
                Geometry => indexed_mesh(&mut device).map(drop),
                Indices => device
                    .append_indices_u16(mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, &[1, 1, 2]))
                    .into_result(),
                Dynamic => device
                    .create_buffer(GpuBufferDesc { memory: GpuMemory::Upload, ..desc }, neocogi_com_sdk::ComOption::None)
                    .into_result()
                    .map(drop),
                Static => device
                    .create_buffer(desc, neocogi_com_sdk::ComOption::Some(Bytes::source(vec![0; 4]).as_com_ref()))
                    .into_result()
                    .map(drop),
                Upload => device
                    .append_buffer(page.as_com_mut(), NcCopyFromBufferOffset::new(0, &[9; 4]))
                    .into_result()
                    .map(drop),
                _ => unreachable!(),
            };
            // A second device call could mask delayed cleanup.
            let local = probe.local(device.as_com_mut()).unwrap();
            assert_eq!(counts.select.remaining.get(), 0);
            assert_eq!(status, expected, "{op:?}, fail={fail}, release_surface={release_surface}");
            assert_eq!(
                local.audit_pending(mesh.as_com_ref()),
                0,
                "{op:?}, fail={fail}, release_surface={release_surface}"
            );
            let after = local.audit_indices(mesh.as_com_ref());
            if matches!(op, Indices) && status.is_ok() {
                assert_ne!(after.1, before.1);
                assert!(after.2);
            } else {
                assert_eq!(after, before);
            }
        }
    }
}

/// A query or a buffer released during its selection can abandon the frame.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn buffer_info_discards_frames_abandoned_during_selection_or_reclamation() {
    let _session = native_session();
    for (at, fail) in [(1, false), (1, true), (2, false), (2, true)] {
        let (mut device, probe, counts) = fixture();
        let owner = surface(&mut device);
        let mesh = indexed_mesh(&mut device).unwrap();
        let desc = GpuBufferDesc {
            byte_len: 4,
            usage: GpuBufferUsage::VERTEX,
            memory: GpuMemory::Upload,
        };
        let survivor = device.create_buffer(desc, neocogi_com_sdk::ComOption::None).into_result().unwrap();
        let temporary = (at == 2).then(|| device.create_buffer(desc, neocogi_com_sdk::ComOption::None).into_result().unwrap());
        let mut frame = device.begin_frame().into_result().unwrap();
        let root = RenderViewRoot { local: ROOT, target: ROOT };
        let mut view = device.begin_view(frame.as_com_mut(), owner.as_com_ref(), root).into_result().unwrap();
        device.clear_color(view.as_com_mut(), INFO.clear).into_result().unwrap();
        assert!(probe.local(device.as_com_mut()).unwrap().audit_pending(mesh.as_com_ref()) > 0);
        let selected = counts.clone();
        counts.select.arm(1, move || {
            if let Some(temporary) = temporary {
                selected.select.arm(1, move || drop(frame));
                selected.fail_select.set(fail);
                drop(temporary);
            } else {
                drop(frame);
                selected.fail_select.set(fail);
            }
        });
        let status = device.buffer_info(survivor.as_com_ref()).into_result().map(drop);
        // Another encoder call would discard the frame and hide a late refund.
        let pending = probe.local(device.as_com_mut()).unwrap().audit_pending(mesh.as_com_ref());
        assert_eq!(counts.select.remaining.get(), 0);
        assert_eq!(status, if fail { Err(RENDER_E_BACKEND) } else { Ok(()) });
        assert_eq!(pending, 0, "selection {at}, failure {fail}");
    }
}

/// A draw borrows only a view. Its independently held frame can disappear
/// before capture. Releasing just a surface preserves ordinary missing-pipeline validation.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn draw_selection_checks_the_frame_after_surface_release() {
    let _session = native_session();
    let (mut device, _, counts) = fixture();
    for indexed in [false, true] {
        for drop_frame in [false, true] {
            let owner = surface(&mut device);
            let mesh = indexed_mesh(&mut device).unwrap();
            let mut frame = device.begin_frame().into_result().unwrap();
            let mut view = device
                .begin_view(frame.as_com_mut(), owner.as_com_ref(), RenderViewRoot { local: ROOT, target: ROOT })
                .into_result()
                .unwrap();
            assert!(view.query_ref::<IRenderEncoderAbi>().is_err());
            let mut draw = || {
                if indexed {
                    device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1)
                } else {
                    device.draw(view.as_com_mut(), 3, 1, 0)
                }
            };
            if drop_frame {
                counts.select.arm(1, move || drop(frame));
                assert_eq!(draw(), ComResult::Err(NC_E_DROPPED));
                let mut next = device.begin_frame().into_result().unwrap();
                assert_eq!(device.end_view(view.as_com_mut()), ComResult::Err(NC_E_DROPPED));
                device.end_frame(next.as_com_mut()).into_result().unwrap();
            } else {
                counts.select.arm(1, move || drop(owner));
                assert_eq!(draw(), ComResult::Err(RENDER_E_STATE));
                assert_eq!(device.cancel_view(view.as_com_mut()), ComResult::Err(RENDER_E_STATE));
                device.abort_frame(frame.as_com_mut()).into_result().unwrap();
            }
            assert_eq!(counts.select.remaining.get(), 0);
        }
    }
}

/// A native callback can discard the public instance handle without invalidating
/// the geometry's independent reference to the same logical vertex storage.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn selection_can_drop_an_instance_binding_shared_with_geometry() {
    use crate::gpu::source::PipelineDesc;

    let _session = native_session();
    let (mut device, probe, counts) = fixture();
    let resources = surface(&mut device);
    let mut vertices = device
        .create_buffer(
            GpuBufferDesc {
                byte_len: 36,
                usage: GpuBufferUsage::VERTEX,
                memory: GpuMemory::Upload,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let vertices = crate::gpu::testing::upload_page(&mut device, vertices.as_com_mut(), &[0; 36]).unwrap();
    let mesh = create_geometry(
        &mut device.query_mut().unwrap(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[Some(GpuVertexStream {
                page: vertices.as_com_ref(),
                offset: 0,
                stride: 12,
                element_count: 3,
            })],
            indices: None,
            ranges: &[GpuDrawRange { first: 0, count: 3 }],
        },
    )
    .unwrap();
    let source = Bytes::source(
        br#"(module
      (vertex vs ((position vec3 (location 0)) (offset vec3 (location 1))) (returns vec4 (builtin position))
        (return (vec4 (+ position offset) 1.0)))
      (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))"#
            .to_vec(),
    );
    let vs = device
        .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fs = device
        .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    let desc = PipelineDesc {
        vertex_buffers: vec![
            GpuVertexBufferLayout {
                slot: 0,
                stride: 12,
                step: GpuStepMode::Vertex,
            },
            GpuVertexBufferLayout {
                slot: 7,
                stride: 12,
                step: GpuStepMode::Instance,
            },
        ],
        attributes: vec![
            GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32x3),
            GpuVertexAttribute::stream(1, 7, 0, GpuVertexFormat::Float32x3),
        ],
        ..Default::default()
    }
    .source()
    .unwrap();
    let pipeline = device
        .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device
        .begin_view(frame.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: ROOT, target: ROOT })
        .into_result()
        .unwrap();
    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    device
        .bind_instance_buffer(
            view.as_com_mut(),
            7,
            vertices.as_com_ref(),
            GpuVertexStreamInfo { offset: 0, stride: 12, element_count: 3 },
        )
        .into_result()
        .unwrap();
    device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1).into_result().unwrap();
    let expired = probe.local(device.as_com_mut()).unwrap().page_expired(vertices.as_com_ref());
    counts.select.arm(1, move || {
        drop(vertices);
        assert!(expired());
    });
    assert_eq!(device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1), ComResult::Err(NC_E_DROPPED));
    assert_eq!(counts.select.remaining.get(), 0);
    assert_eq!(device.take_block(frame.as_com_mut()).into_result().unwrap_err(), NC_E_DROPPED);
    device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    assert_eq!(counts.swaps.get(), 0);
}

/// A provider can drop the only remaining public page during selection.
/// Already sealed commands remain independently replayable.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn selection_expires_a_bound_uniform_before_the_draw_resumes() {
    let _session = native_session();
    let (mut device, probe, counts) = fixture();
    let owner = surface(&mut device);
    let sealed = block(&mut device, &owner, ROOT);
    let pipeline = crate::gpu::testing::sampled::tint_pipeline(&mut device, &owner);
    let mut frame = device.begin_frame().into_result().unwrap();
    let root = RenderViewRoot { local: ROOT, target: ROOT };
    let mut view = device.begin_view(frame.as_com_mut(), owner.as_com_ref(), root).into_result().unwrap();
    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let page = crate::gpu::testing::bind_uniform(&mut device, &mut view, GpuShaderStage::Fragment, 0, &[0; 16]).unwrap();
    device.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    let expired = probe.local(device.as_com_mut()).unwrap().page_expired(page.as_com_ref());
    assert!(!expired());
    counts.select.arm(1, move || {
        drop(page);
        assert!(expired());
    });
    assert_eq!(device.draw(view.as_com_mut(), 3, 1, 0), ComResult::Err(NC_E_DROPPED));
    assert_eq!(counts.select.remaining.get(), 0);
    assert_eq!(device.clear_color(view.as_com_mut(), 0), ComResult::Err(NC_E_DROPPED));
    assert_eq!(device.take_block(frame.as_com_mut()).into_result().unwrap_err(), NC_E_DROPPED);
    device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    let stream: ComArc<IRenderStreamAbi> = ComArc::new(Stream {
        blocks: vec![sealed],
        last: Hook::default(),
        calls: Rc::new(Cell::new(0)),
    });
    device.render_window(RenderInfo { block_count: 1, ..INFO }, stream.as_com_ref()).unwrap();
    assert_eq!(counts.swaps.get(), 1);
}

/// The last native reservation may drop a buffer whose deletion abandons
/// the frame. Inspect quota before any new collecting call can hide the leak.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn buffer_publication_observes_abandonment_during_late_deletion() {
    let _session = native_session();
    for fail in [false, true] {
        let (mut device, probe, counts) = fixture();
        let owner = surface(&mut device);
        let mesh = indexed_mesh(&mut device).unwrap();
        let desc = GpuBufferDesc { byte_len: 4, usage: GpuBufferUsage::VERTEX, memory: GpuMemory::Upload };
        let old = device.create_buffer(desc, neocogi_com_sdk::ComOption::None).into_result().unwrap();
        let mut frame = device.begin_frame().into_result().unwrap();
        let root = RenderViewRoot { local: ROOT, target: ROOT };
        let mut view = device.begin_view(frame.as_com_mut(), owner.as_com_ref(), root).into_result().unwrap();
        device.clear_color(view.as_com_mut(), INFO.clear).into_result().unwrap();
        let selected = counts.clone();
        // Storage selection followed by three physical upload slots.
        counts.select.arm(4, move || {
            let nested = selected.clone();
            selected.select.arm(1, move || {
                nested.fail_select.set(fail);
                drop(frame);
            });
            drop(old);
        });
        let result = device.create_buffer(desc, neocogi_com_sdk::ComOption::None).into_result();
        assert_eq!(counts.select.remaining.get(), 0);
        assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_pending(mesh.as_com_ref()), 0);
        assert_eq!(result.err(), fail.then_some(RENDER_E_BACKEND));
    }
}

/// The last reservation succeeds, then discarding a frame releases its
/// uniform. Selection failure at that point must still cancel publication.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn final_reservation_checks_loss_during_frame_discard() {
    let _session = native_session();
    let (mut device, probe, counts) = fixture();
    let owner = surface(&mut device);
    let pipeline = crate::gpu::testing::sampled::tint_pipeline(&mut device, &owner);
    let (frame, _view) = charged_view(&mut device, &owner, Some(pipeline.as_com_ref()));
    let selected = counts.clone();
    counts.select.arm(4, move || {
        drop(frame);
        next_selection(&selected, true);
    });
    let desc = GpuBufferDesc { byte_len: 4, usage: GpuBufferUsage::VERTEX, memory: GpuMemory::Upload };
    let result = device.create_buffer(desc, neocogi_com_sdk::ComOption::None).into_result();
    assert_eq!(result.err(), Some(RENDER_E_BACKEND));
    assert_eq!(counts.select.remaining.get(), 0);
    assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_publications().0, 0);
}

/// Discarding a draw can release the last native allocation, whose destructor
/// selects the context again. The operation must observe that final loss.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn frame_discard_propagates_loss_from_the_last_captured_uniform() {
    let _session = native_session();
    let (mut device, _, counts) = fixture();
    let owner = surface(&mut device);
    let pipeline = crate::gpu::testing::sampled::tint_pipeline(&mut device, &owner);
    let desc = GpuBufferDesc { byte_len: 4, usage: GpuBufferUsage::VERTEX, memory: GpuMemory::Device };
    let data = Bytes::source(vec![0; 4]);
    let source = neocogi_com_sdk::ComOption::Some(data.as_com_ref());
    let survivor = device.create_buffer(desc, source).into_result().unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let root = RenderViewRoot { local: ROOT, target: ROOT };
    let mut view = device.begin_view(frame.as_com_mut(), owner.as_com_ref(), root).into_result().unwrap();
    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let page = crate::gpu::testing::bind_uniform(&mut device, &mut view, GpuShaderStage::Fragment, 0, &[0; 16]).unwrap();
    device.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    drop(page);
    let selected = counts.clone();
    counts.select.arm(1, move || {
        drop(frame);
        let nested = selected.clone();
        selected.select.arm(1, move || nested.fail_select.set(true));
    });
    let result = device.buffer_info(survivor.as_com_ref()).into_result();
    assert_eq!(counts.select.remaining.get(), 0);
    assert_eq!(result.err(), Some(RENDER_E_BACKEND));
}

/// Sealed commands affect an interior region so the EGL fixture can verify
/// the exact outer clear color and count swaps independently of block order.
fn block(device: &mut IRenderDeviceWrapper, r: &ComArc<IRenderSurfaceAbi>, rect: Rect) -> ComBox<IRenderViewBlockAbi> {
    let mut f = device.begin_frame().into_result().unwrap();
    let mut v = device
        .begin_view(f.as_com_mut(), r.as_com_ref(), RenderViewRoot { local: rect, target: rect })
        .into_result()
        .unwrap();
    device.clear_color(v.as_com_mut(), 0xffabc123).into_result().unwrap();
    device.end_view(v.as_com_mut()).into_result().unwrap();
    let b = device.take_block(f.as_com_mut()).into_result().unwrap();
    device.end_frame(f.as_com_mut()).into_result().unwrap();
    b
}

#[com_object(persist = false, interfaces(IRenderStream))]
/// The last accessor may invalidate an earlier block.
struct Stream {
    blocks: Vec<ComBox<IRenderViewBlockAbi>>,
    last: Hook,
    calls: Rc<Cell<usize>>,
}
impl IRenderStream for Stream {
    fn view(&self, invocation: u64, index: u32) -> ComResult<ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        assert_eq!(invocation, 1);
        self.calls.set(self.calls.get() + 1);
        if index as usize + 1 == self.blocks.len() {
            self.last.run();
        }
        self.blocks.get(index as usize).map(ComBox::as_com_ref).ok_or(NC_E_INVALID_ARG).into()
    }
}

/// Selection during retirement releases the last builder owner. Only its
/// storage can pay for the inspection that calls the stream and frees the rest.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn retirement_reclaims_released_builder_before_stream_inspection() {
    let _session = native_session();
    let (mut device, probe, counts) = fixture();
    let owner = surface(&mut device);
    let block = block(&mut device, &owner, ROOT);
    let snapshot = probe.local(device.as_com_mut()).unwrap().snapshot(block.as_com_ref()).unwrap();
    let account = snapshot.account().clone();
    drop(snapshot);
    let mut builder = device.create_batch().into_result().unwrap();
    let empty: ComArc<IRenderStreamAbi> = ComArc::new(Empty);
    device
        .add_window_pass(
            builder.as_com_mut(),
            GpuPassInfo::window(SIZE, 1, 0, [0.; 4]),
            empty.as_com_ref(),
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let pressure = account.pending((account.limits.pending_bytes - account.pending_bytes()) as usize).unwrap();
    counts.select.arm(1, move || drop(builder));
    let stream = Stream {
        blocks: vec![block],
        last: Hook::default(),
        calls: Rc::default(),
    };
    stream.last.arm(1, move || drop(pressure));
    let stream: ComArc<IRenderStreamAbi> = ComArc::new(stream);
    device.render_window(RenderInfo { block_count: 1, ..INFO }, stream.as_com_ref()).unwrap();
    assert_eq!(counts.swaps.get(), 1);
}

/// A callback dropping the only surface owner cannot invalidate either sealed block or a replay.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn sealed_blocks_survive_surface_release_in_both_orders() {
    let _session = native_session();
    let (mut device, probe, counts) = fixture();
    for reverse in [false, true] {
        for phase in 0..3 {
            let owner = surface(&mut device);
            let second = surface(&mut device);
            let mut blocks = vec![block(&mut device, &owner, ROOT), block(&mut device, &second, ROOT)];
            if reverse {
                blocks.reverse()
            }
            let calls = Rc::new(Cell::new(0));
            let stream = Stream {
                blocks,
                last: Hook::default(),
                calls: calls.clone(),
            };
            let extent = device.extent().into_result().unwrap();
            let release = move || {
                assert_no_bootstrap(&extent.query().unwrap());
                assert_eq!(extent.size().into_result().unwrap(), SIZE);
                drop(owner)
            };
            match phase {
                0 => stream.last.arm(1, release),
                1 => counts.extent.arm(2, release),
                _ => counts.select.arm(1, release),
            }
            let stream: ComArc<IRenderStreamAbi> = ComArc::new(stream);
            let before = counts.swaps.get();
            let info = RenderInfo { block_count: 2, ..INFO };
            let result = device.render_window(info, stream.as_com_ref()).map_err(|e| e.status);
            assert_eq!(result, Ok(()));
            assert_eq!(calls.get(), 2);
            assert_eq!(counts.swaps.get(), before + 1);
            assert!(probe.local(device.as_com_mut()).unwrap().prepared_is_empty());
            device.render_window(info, stream.as_com_ref()).unwrap();
            assert_eq!(calls.get(), 4);
            assert_eq!(counts.swaps.get(), before + 2);
        }
    }
}

/// Observe both preflight and cleanup while the device is exclusively
/// borrowed. Early errors do not dispatch to the native driver at all.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn preflight_observation_and_maintenance_are_serialized() {
    let _session = native_session();
    let (mut device, probe, counts) = fixture();
    let extent = device.extent().into_result().unwrap();
    let empty: ComArc<IRenderStreamAbi> = ComArc::new(Empty);
    let before = counts.selections.get();
    let mut f = device.begin_frame().into_result().unwrap();
    assert_eq!(device.render_window(INFO, empty.as_com_ref()).unwrap_err().status, RENDER_E_BUSY);
    assert_eq!(device.synchronize_size(), ComResult::Err(RENDER_E_BUSY));
    device.abort_frame(f.as_com_mut()).into_result().unwrap();
    for info in [RenderInfo { invocation: 0, ..INFO }, RenderInfo { block_count: u32::MAX, ..INFO }] {
        assert_eq!(device.render_window(info, empty.as_com_ref()).unwrap_err().status, NC_E_INVALID_ARG);
    }
    assert_eq!(counts.selections.get(), before);
    // A well-formed stale request can select the context to retire older work.
    let stale = RenderInfo {
        size: Size { width: 1, height: 1 },
        ..INFO
    };
    assert_eq!(device.render_window(stale, empty.as_com_ref()).unwrap_err().status, RENDER_E_WINDOW_RETRY);
    probe.local(device.as_com_mut()).unwrap().reject_next_retirement();
    let failed = device.render_window(stale, empty.as_com_ref()).unwrap_err();
    assert_eq!(failed.status, RENDER_E_BACKEND);
    assert!(failed.message.contains("injected retirement failure"));
    assert_eq!(counts.swaps.get(), 0);
    for n in [1, 2] {
        let observer = extent.clone();
        counts.extent.arm(n, move || {
            assert_no_bootstrap(&observer.query().unwrap());
            assert_eq!(observer.size().into_result().unwrap(), SIZE);
        });
        device.render_window(INFO, empty.as_com_ref()).unwrap();
        assert_eq!(counts.extent.remaining.get(), 0);
        assert_eq!(counts.swaps.get(), n);
    }
    counts.select.arm(1, move || {
        assert_eq!(extent.size().into_result().unwrap(), SIZE);
        assert_no_bootstrap(&extent.query().unwrap());
    });
    device.maintain().unwrap();
    assert_eq!(counts.select.remaining.get(), 0);
    assert_eq!(counts.swaps.get(), 2);
    counts.fail_select.set(true);
    let err = device.render_window(INFO, empty.as_com_ref()).unwrap_err();
    assert_eq!(err.status, RENDER_E_BACKEND);
    assert!(err.message.contains("fixture selection failed"), "{err:?}");
    assert!(probe.local(device.as_com_mut()).unwrap().prepared_is_empty());
    assert!(device.maintain().is_err());
    assert_eq!(counts.swaps.get(), 2);
}

/// A failed native selection wins over simultaneous surface release. Later
/// commands on the rejected view must report exactly that same status.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn failed_selection_preserves_the_first_draw_error() {
    let _session = native_session();
    for nested in [false, true] {
        let (mut device, probe, counts) = fixture();
        let owner = surface(&mut device);
        let mesh = indexed_mesh(&mut device).unwrap();
        let mut f = device.begin_frame().into_result().unwrap();
        let mut v = device
            .begin_view(f.as_com_mut(), owner.as_com_ref(), RenderViewRoot { local: ROOT, target: ROOT })
            .into_result()
            .unwrap();
        let extra = nested.then(|| {
            let desc = GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage::VERTEX,
                memory: GpuMemory::Upload,
            };
            device.create_buffer(desc, neocogi_com_sdk::ComOption::None).into_result().unwrap()
        });
        let before = probe.local(device.as_com_mut()).unwrap().audit_attempts();
        let selected = counts.clone();
        counts.select.arm(1, move || {
            selected.fail_select.set(true);
            drop(extra);
            drop(owner);
        });
        assert_eq!(device.draw_geometry(v.as_com_mut(), mesh.as_com_ref(), 0, 2), ComResult::Err(RENDER_E_BACKEND));
        assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_attempts(), (before.0 + 1, before.1 + 6));
        assert_eq!(device.cancel_view(v.as_com_mut()), ComResult::Err(RENDER_E_BACKEND));
        assert_eq!(device.end_frame(f.as_com_mut()), ComResult::Err(RENDER_E_BACKEND));
        assert_eq!(device.abort_frame(f.as_com_mut()), ComResult::Err(RENDER_E_BACKEND));
        assert_eq!(device.view_state(f.as_com_mut()), ComResult::Err(NC_E_DROPPED));
        assert_eq!(counts.swaps.get(), 0);
    }
}

/// A failed selection on drop rejects the next submission.
/// The outer transport result still carries a valid diagnostic object.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn deletion_failure_returns_rejected_target_submissions() {
    let _session = native_session();
    for operation in 0..3 {
        let (mut device, _probe, counts) = fixture();
        let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
        let desc = GpuBufferDesc {
            byte_len: 4,
            usage: GpuBufferUsage::VERTEX,
            memory: GpuMemory::Upload,
        };
        let released = device.create_buffer(desc, neocogi_com_sdk::ComOption::None).into_result().unwrap();
        counts.fail_select.set(true);
        drop(released);
        let mut targets = device.query_mut::<IRenderTargetsAbi>().unwrap();
        let point = GpuAttachmentPoint::Color(0);
        let empty: ComArc<IRenderStreamAbi> = ComArc::new(Empty);
        let receipt = match operation {
            0 => targets.blit_result(
                surface.as_com_ref(),
                surface.as_com_ref(),
                GpuBlit {
                    src: point,
                    dst: point,
                    src_rect: ROOT,
                    dst_rect: ROOT,
                    flip_x: false,
                    flip_y: false,
                    filter: GpuFilter::Nearest,
                },
            ),
            1 => targets.read_pixels_result(surface.as_com_ref(), point, ROOT, GpuImageLayout::tightly_packed(32, 8).unwrap()),
            _ => targets.submit_result(surface.as_com_ref(), GpuPassInfo::color(SIZE, 1, 0, [0.; 4]), empty.as_com_ref()),
        }
        .into_result()
        .unwrap();
        assert_eq!(receipt.status().into_result(), Ok(RENDER_E_BACKEND.code()));
        assert_eq!(counts.swaps.get(), 0);
    }
}

/// Fence insertion selects the external context after all checked data is
/// ready. Dropping an unrelated surface there must preserve the accepted transfer.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn surface_release_during_fence_selection_preserves_transfers() {
    let _session = native_session();
    for copy in [false, true] {
        // Measure the control call on a fresh queue so the test need not
        // assume how many context selections preparation performs.
        let mut selections = 0;
        for release_surface in [false, true] {
            let (mut device, probe, counts) = fixture();
            let owner = surface(&mut device);
            let desc = GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage::COPY_SRC,
                memory: GpuMemory::Device,
            };
            let data = Bytes::source(vec![1, 2, 3, 4]);
            let src = device
                .create_buffer(desc, neocogi_com_sdk::ComOption::Some(data.as_com_ref()))
                .into_result()
                .unwrap();
            let src = device.current_buffer_page(src.as_com_ref()).into_result().unwrap();
            let mut dst = device
                .create_buffer(
                    GpuBufferDesc {
                        usage: GpuBufferUsage::COPY_DST,
                        memory: GpuMemory::Device,
                        ..desc
                    },
                    neocogi_com_sdk::ComOption::None,
                )
                .into_result()
                .unwrap();
            let start = counts.selections.get();
            if release_surface {
                counts.select.arm(selections, move || drop(owner));
            }
            let mut transfers = device.query_mut::<IRenderTransferAbi>().unwrap();
            let result = if copy {
                transfers.copy_buffer_result(
                    src.as_com_ref(),
                    dst.as_com_mut(),
                    GpuBufferCopy {
                        src_offset: 0,
                        dst_offset: 0,
                        byte_len: 4,
                    },
                )
            } else {
                transfers.read_buffer_result(src.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 4 })
            }
            .into_result()
            .unwrap();
            if release_surface {
                assert_eq!(counts.select.remaining.get(), 0);
            }
            check_outcome(&result, "transfer control").unwrap();
            selections = counts.selections.get() - start;
            assert!(selections >= 2);
            if copy {
                assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_buffer(dst.as_com_ref()).1, vec![1, 2, 3, 4]);
            }
        }
    }
}

/// A block destructor can release another builder during uniform deletion.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn block_destruction_reclaims_a_builder_before_the_next_command() {
    let _session = native_session();
    let (mut device, probe, counts) = fixture();
    let owner = surface(&mut device);
    let old = crate::gpu::testing::sampled::uniform_update_block(&mut device, &owner);
    device.maintain().unwrap();
    let snapshot = probe.local(device.as_com_mut()).unwrap().snapshot(old.as_com_ref()).unwrap();
    let account = snapshot.account().clone();
    let released = account.pending_bytes();
    let needed = 129 * std::mem::size_of_val(&snapshot.commands()[0]) as u64;
    drop(snapshot);

    let mut builder = device.create_batch().into_result().unwrap();
    let empty: ComArc<IRenderStreamAbi> = ComArc::new(Empty);
    device
        .add_window_pass(
            builder.as_com_mut(),
            GpuPassInfo::window(SIZE, 1, 0, [0.; 4]),
            empty.as_com_ref(),
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device
        .begin_view(frame.as_com_mut(), owner.as_com_ref(), RenderViewRoot { local: ROOT, target: ROOT })
        .into_result()
        .unwrap();
    for n in 0..128 {
        device.clear_color(view.as_com_mut(), n).into_result().unwrap();
    }

    // Even after dropping the block, the exact 129-element replacement
    // needs one more byte. Only the callback's builder can provide it.
    let available = needed - released - 1;
    let _pressure = account
        .pending((account.limits.pending_bytes - account.pending_bytes() - available) as usize)
        .unwrap();
    counts.select.arm(1, move || drop(builder));
    drop(old);
    device.clear_color(view.as_com_mut(), 128).into_result().unwrap();
    assert_eq!(counts.select.remaining.get(), 0);
    device.abort_frame(frame.as_com_mut()).into_result().unwrap();
}

/// Both receipt paths must poll before reserving their first list, even
/// when the application has no public receipt to poll itself.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn async_retirement_precedes_implicit_and_explicit_pass_storage() {
    let _session = native_session();
    for explicit in [false, true] {
        let (mut device, probe, counts) = fixture();
        let mut targets = device.query_mut::<IRenderTargetsAbi>().unwrap();
        let attachment = targets.create_attachment(GpuAttachmentDesc::color(SIZE)).into_result().unwrap();
        let source = crate::render::source::TargetDesc::color(attachment).source().unwrap();
        let target = targets.create_target(source.as_com_ref()).into_result().unwrap();
        let draw = block(&mut device, &target, ROOT);
        let account = probe.local(device.as_com_mut()).unwrap().snapshot(draw.as_com_ref()).unwrap().account().clone();
        let calls = Rc::new(Cell::new(0));
        let stream = ComArc::<IRenderStreamAbi>::new(Stream {
            blocks: vec![draw],
            last: Hook::default(),
            calls: calls.clone(),
        });
        let pass = GpuPassInfo::color(SIZE, 1, 1, [0.; 4]);
        let mut batch = device.create_batch().into_result().unwrap();
        if explicit {
            device
                .add_pass(batch.as_com_mut(), target.as_com_ref(), pass, stream.as_com_ref())
                .into_result()
                .unwrap();
        }
        let pressure = account.pending((account.limits.pending_bytes - account.pending_bytes()) as usize).unwrap();
        counts.select.arm(1, move || drop(pressure));
        let receipt = if explicit {
            device.submit_batch_result(batch.as_com_mut())
        } else {
            device
                .query_mut::<IRenderTargetsAbi>()
                .unwrap()
                .submit_result(target.as_com_ref(), pass, stream.as_com_ref())
        }
        .into_result()
        .unwrap();
        assert_eq!(receipt.status().into_result(), Ok(neocogi_com_sdk::NC_OK.code()));
        assert_eq!(calls.get(), 1);
        assert_eq!(counts.select.remaining.get(), 0);
    }
}

/// A completed query still occupies the only report slot for query data.
/// The extent callback may release it while submitting the next window.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn window_extent_can_release_the_previous_query_receipt() {
    use neocogi_com_sdk::{ComOption, NC_OK};
    let _session = native_session();
    let (mut device, _, counts) = fixture_with_budget(RenderBudget { query_count: 1, ..Default::default() });
    let owner = surface(&mut device);
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device
        .begin_view(frame.as_com_mut(), owner.as_com_ref(), RenderViewRoot { local: ROOT, target: ROOT })
        .into_result()
        .unwrap();
    let slot = device
        .begin_query(view.as_com_mut(), GpuQuery::AnySamplesPassedConservative)
        .into_result()
        .unwrap();
    device.end_query(view.as_com_mut(), slot).into_result().unwrap();
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let block = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    let calls = Rc::new(Cell::new(0));
    let stream = ComArc::<IRenderStreamAbi>::new(Stream {
        blocks: vec![block],
        last: Hook::default(),
        calls: calls.clone(),
    });
    let pass = GpuPassInfo::window(SIZE, 1, 1, INFO.clear.to_le_bytes().map(|b| f32::from(b) / 255.));
    let previous = device.submit_window_result(pass, stream.as_com_ref(), ComOption::None).into_result().unwrap();
    assert_eq!(previous.status().into_result(), Ok(NC_OK.code()));
    assert_eq!(
        device
            .query_mut::<IRenderCompletionAbi>()
            .unwrap()
            .wait(previous.as_com_ref(), 5_000_000_000)
            .into_result(),
        Ok(GpuCompletion::Complete)
    );
    let mut batch = device.create_batch().into_result().unwrap();
    device
        .add_window_pass(batch.as_com_mut(), pass, stream.as_com_ref(), ComOption::None)
        .into_result()
        .unwrap();
    counts.extent.arm(1, move || drop(previous));
    let receipt = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
    assert_eq!(receipt.status().into_result(), Ok(NC_OK.code()));
    assert_eq!(counts.extent.remaining.get(), 0);
    assert_eq!(calls.get(), 2);
    assert_eq!(counts.swaps.get(), 2);
}

/// Charge a real view. With a pipeline the draw becomes the only owner of
/// a native uniform, so discarding the frame can itself invoke the provider.
fn charged_view(
    device: &mut IRenderDeviceWrapper,
    owner: &ComArc<IRenderSurfaceAbi>,
    pipeline: Option<ComRef<'_, IGpuPipelineAbi>>,
) -> (ComBox<IRenderRecordingFrameAbi>, ComBox<IRenderViewAbi>) {
    let mut frame = device.begin_frame().into_result().unwrap();
    let root = RenderViewRoot { local: ROOT, target: ROOT };
    let mut view = device.begin_view(frame.as_com_mut(), owner.as_com_ref(), root).into_result().unwrap();
    device.clear_color(view.as_com_mut(), INFO.clear).into_result().unwrap();
    if let Some(pipeline) = pipeline {
        device.bind_pipeline(view.as_com_mut(), pipeline).into_result().unwrap();
        let page = crate::gpu::testing::bind_uniform(device, &mut view, GpuShaderStage::Fragment, 0, &[0; 16]).unwrap();
        device.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
        drop(page);
        device.maintain().unwrap();
    }
    (frame, view)
}

/// Exercise the real next selection even when the control will succeed.
fn next_selection(counts: &Rc<Counts>, fail: bool) {
    let weak = Rc::downgrade(counts);
    counts.select.arm(1, move || weak.upgrade().unwrap().fail_select.set(fail));
}

/// Check passive counters first, then exercise the latched device state.
fn check_retirement(device: &mut IRenderDeviceWrapper, counts: &Counts, lost: bool) {
    assert_eq!((counts.select.remaining.get(), counts.extent.remaining.get()), (0, 0));
    assert_eq!(device.maintain().err().map(|e| e.status), lost.then_some(RENDER_E_BACKEND));
}

/// Size observation and framebuffer selection can both abandon the frame.
/// An earlier extent error wins even if the last uniform then loses GL.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn framebuffer_queries_finish_abandoned_recordings() {
    let _session = native_session();
    let foreign = surface(&mut fixture().0);
    for info in [false, true] {
        for (release, fail_extent, lose_gl) in [
            (false, false, false),
            (true, false, false),
            (true, false, true),
            (true, true, false),
            (true, true, true),
        ] {
            let (mut device, probe, counts) = fixture();
            let owner = surface(&mut device);
            let image = device.create_surface(RenderSurfaceDesc::Image(SIZE)).into_result().unwrap();
            let pipeline = crate::gpu::testing::sampled::tint_pipeline(&mut device, &owner);
            let (frame, _view) = charged_view(&mut device, &owner, Some(pipeline.as_com_ref()));
            let before = probe.local(device.as_com_mut()).unwrap().audit_publications();
            assert!(before.0 > 0);
            let mut surviving = Some(frame);
            let abandoned = if release { surviving.take() } else { None };
            let hook = if info && !fail_extent { &counts.select } else { &counts.extent };
            hook.arm(1, move || drop(abandoned));
            counts.fail_extent.set(fail_extent);
            counts.fail_select.set(lose_gl);
            let mut query = |surface: &ComArc<IRenderSurfaceAbi>| {
                if info {
                    device
                        .query_mut::<IRenderTargetsAbi>()
                        .unwrap()
                        .target_info(surface.as_com_ref())
                        .into_result()
                        .map(|target| target.size)
                } else {
                    device.query_mut::<IRenderHostAbi>().unwrap().surface_size(surface.as_com_ref()).into_result()
                }
            };
            assert_eq!(query(&foreign), Err(RENDER_E_OWNER));
            assert_eq!(query(&image), Ok(SIZE));
            assert_eq!(hook.remaining.get(), 1);
            let result = query(&owner);
            let after = probe.local(device.as_com_mut()).unwrap().audit_publications();
            assert_eq!(after, if release { (0, 0, 0) } else { before });
            assert_eq!(
                result,
                if fail_extent {
                    Err(PLATFORM_E_BACKEND)
                } else if lose_gl {
                    Err(RENDER_E_BACKEND)
                } else {
                    Ok(SIZE)
                }
            );
            check_retirement(&mut device, &counts, lose_gl);
        }
    }
}

/// Calibrate against one healthy retirement so changes to the number of
/// selections cannot silently move the release ahead of retirement.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn maintenance_observes_loss_while_discarding_the_final_capture() {
    let _session = native_session();
    for fail in [false, true] {
        let (mut device, probe, counts) = fixture();
        let owner = surface(&mut device);
        let pipeline = crate::gpu::testing::sampled::tint_pipeline(&mut device, &owner);
        let (frame, _view) = charged_view(&mut device, &owner, Some(pipeline.as_com_ref()));
        let start = counts.selections.get();
        device.maintain().unwrap();
        assert!(probe.local(device.as_com_mut()).unwrap().audit_publications().0 > 0);
        let weak = Rc::downgrade(&counts);
        counts.select.arm(counts.selections.get() - start, move || {
            drop(frame);
            next_selection(&weak.upgrade().unwrap(), fail);
        });
        assert_eq!(device.maintain().err().map(|e| e.status), fail.then_some(RENDER_E_BACKEND));
        assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_publications(), (0, 0, 0));
        check_retirement(&mut device, &counts, fail);
    }
}

/// A native image released at the last retirement selection must be
/// deleted before another image can become public.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn native_image_publication_observes_early_and_late_deletion() {
    let _session = native_session();
    // The old texture must be the last owner even on an asynchronous driver.
    let _wait = crate::gpu::backends::glow::WaitOverride::complete();
    for late in [false, true] {
        for fail in [false, true] {
            let (mut device, probe, counts) = fixture();
            let start = counts.selections.get();
            let old = device.create_image(SIZE, InitialGpuData::None).unwrap();
            let selection = if late { counts.selections.get() - start } else { 1 };
            let weak = Rc::downgrade(&counts);
            counts.select.arm(selection, move || {
                next_selection(&weak.upgrade().unwrap(), fail);
                drop(old);
            });
            let result = device.create_image(SIZE, InitialGpuData::None);
            assert_eq!(result.as_ref().err().map(|e| e.status), fail.then_some(RENDER_E_BACKEND));
            assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_publications(), (0, usize::from(!fail), 0));
            check_retirement(&mut device, &counts, fail);
        }
    }
}

/// Allocation failure leaves only the provisional texture. Its destruction
/// can release the recording and lose GL, but must preserve the first error.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn failed_image_registration_finishes_native_cleanup() {
    let _session = native_session();
    // Exercise immediate deletion of the provisional image after upload.
    let _wait = crate::gpu::backends::glow::WaitOverride::complete();
    for fail in [false, true] {
        let (mut device, probe, counts) = fixture();
        let owner = surface(&mut device);
        let start = counts.selections.get();
        let control = device.create_image(SIZE, InitialGpuData::None).unwrap();
        let deletion = counts.selections.get() - start + 1;
        drop(control);
        device.maintain().unwrap();
        let (frame, _view) = charged_view(&mut device, &owner, None);
        let local = probe.local(device.as_com_mut()).unwrap();
        assert!(local.audit_publications().0 > 0);
        local.fail_image_registration();
        let weak = Rc::downgrade(&counts);
        counts.select.arm(deletion, move || {
            drop(frame);
            weak.upgrade().unwrap().fail_select.set(fail);
        });
        let error = device.create_image(SIZE, InitialGpuData::None).err().unwrap();
        assert_eq!(error.status, neocogi_com_sdk::NC_E_OUT_OF_MEMORY);
        assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_publications(), (0, 0, 0));
        check_retirement(&mut device, &counts, fail);
        if !fail {
            device.create_image(SIZE, InitialGpuData::None).unwrap();
        }
    }
}

/// A prior texture destructor can abandon the frame and lose GL before
/// export of a single-level attachment. Check both before publication.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn direct_attachment_exports_check_the_last_texture_release() {
    let _session = native_session();
    for fail in [false, true] {
        let (mut device, probe, counts) = fixture();
        // Submit the clear after this upload so waiting for the clear also
        // lets maintenance retire the upload's independent image reference.
        let old = device.create_image(SIZE, InitialGpuData::None).unwrap();
        let mut targets = device.query_mut::<IRenderTargetsAbi>().unwrap();
        let attachment = targets.create_attachment(GpuAttachmentDesc::color(SIZE)).into_result().unwrap();
        let source = crate::render::source::TargetDesc::color(attachment.clone()).source().unwrap();
        let target = targets.create_target(source.as_com_ref()).into_result().unwrap();
        let empty = ComArc::<IRenderStreamAbi>::new(Empty);
        let work = targets
            .submit_result(target.as_com_ref(), GpuPassInfo::color(SIZE, 1, 0, [0.; 4]), empty.as_com_ref())
            .into_result()
            .unwrap();
        assert_eq!(work.status().into_result(), Ok(neocogi_com_sdk::NC_OK.code()));
        let mut queue = device.query_mut::<IRenderCompletionAbi>().unwrap();
        assert_eq!(queue.wait(work.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
        drop(work);
        device.maintain().unwrap();
        assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_publications().0, 0);
        let (frame, _view) = charged_view(&mut device, &target, None);
        assert!(probe.local(device.as_com_mut()).unwrap().audit_publications().0 > 0);
        counts.select.arm(1, move || drop(frame));
        counts.fail_select.set(fail);
        drop(old);
        let result = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .completed_attachment(attachment.as_com_ref())
            .into_result();
        assert_eq!(result.as_ref().err().copied(), fail.then_some(RENDER_E_BACKEND));
        assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_publications(), (0, usize::from(!fail), 0));
        check_retirement(&mut device, &counts, fail);
    }
}

/// Disposal is irreversible, including when its finalizer loses the
/// context. Cancellation and expiration preserve the frame's work debits.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn destructive_recording_operations_report_loss_after_refund() {
    let _session = native_session();
    for expected in [Some(RenderViewState::Cancelled), Some(RenderViewState::Expired), None] {
        for fail in [false, true] {
            let (mut device, probe, counts) = fixture();
            let owner = surface(&mut device);
            let pipeline = crate::gpu::testing::sampled::tint_pipeline(&mut device, &owner);
            let (mut frame, mut view) = charged_view(&mut device, &owner, Some(pipeline.as_com_ref()));
            let local = probe.local(device.as_com_mut()).unwrap();
            assert!(local.audit_publications().0 > 0);
            assert_eq!(local.audit_attempts(), (2, 6));
            next_selection(&counts, fail);
            let result = match expected {
                Some(RenderViewState::Cancelled) => device.cancel_view(view.as_com_mut()),
                Some(_) => device.expire_view(frame.as_com_mut()),
                None => device.abort_frame(frame.as_com_mut()),
            };
            assert_eq!(result.into_result().err(), fail.then_some(RENDER_E_BACKEND));
            let local = probe.local(device.as_com_mut()).unwrap();
            assert_eq!(local.audit_publications(), (0, 0, 0));
            if expected.is_some() {
                assert_eq!(local.audit_attempts(), (2, 6));
            }
            assert_eq!(device.view_state(frame.as_com_mut()).into_result(), expected.ok_or(NC_E_DROPPED));
            check_retirement(&mut device, &counts, fail);
        }
    }
}

/// Dropping block A can delete the last native uniform. Never publish B
/// or expire its committed view until that selection and allocation succeed.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn block_transfer_checks_health_before_expiring_the_committed_view() {
    let _session = native_session();
    for fail in [false, true] {
        let (mut device, probe, counts) = fixture();
        let owner = surface(&mut device);
        let old = crate::gpu::testing::sampled::uniform_update_block(&mut device, &owner);
        device.maintain().unwrap();
        let old_bytes = probe.local(device.as_com_mut()).unwrap().audit_publications().0;
        let (mut frame, mut view) = charged_view(&mut device, &owner, None);
        device.end_view(view.as_com_mut()).into_result().unwrap();
        let local = probe.local(device.as_com_mut()).unwrap();
        let kept = local.audit_publications().0 - old_bytes;
        assert!(kept > 0 && old_bytes > 0);
        if !fail {
            local.fail_block_registration();
        }
        next_selection(&counts, fail);
        drop(old);
        let result = device.take_block(frame.as_com_mut()).into_result();
        let error = if fail { RENDER_E_BACKEND } else { neocogi_com_sdk::NC_E_OUT_OF_MEMORY };
        assert_eq!(result.err(), Some(error));
        assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_publications(), (kept, 0, 0));
        assert_eq!(device.view_state(frame.as_com_mut()).into_result(), Ok(RenderViewState::Committed));
        check_retirement(&mut device, &counts, fail);
        let transfer = device.take_block(frame.as_com_mut()).into_result();
        assert_eq!(transfer.as_ref().err().copied(), fail.then_some(RENDER_E_BACKEND));
        assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_publications(), (kept, 0, usize::from(!fail)));
        if !fail {
            assert_eq!(device.view_state(frame.as_com_mut()).into_result(), Ok(RenderViewState::Expired));
            assert_eq!(device.take_block(frame.as_com_mut()).into_result().err(), Some(RENDER_E_STATE));
        }
    }
}

mod recording;
mod geometry;
