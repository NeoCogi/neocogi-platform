//! Real provider callbacks from inside generated device calls.
use super::*;
use crate::gpu::source::Bytes;
use crate::render::geometry::{create_geometry, GpuGeometryDesc, GpuVertexStream, GpuIndexDesc, GpuIndexData};
use crate::platform::tests::assert_no_bootstrap;

mod publication;

const SIZE: Size = Size { width: 32, height: 24 };
const ROOT: Rect = Rect { x: 3, y: 3, width: 8, height: 8 };
const CLEAR: u32 = 0xff2030a0;

/// Construct a dedicated built-in device, avoiding any external plugin casts.
fn fixture() -> (ComBox<IRenderDeviceAbi>, NativeProbe, Rc<Counts>) {
    let root = PlatformObject::new();
    let DrawableRequest::Gles3 { depth_bits } = requirements(&root).unwrap() else {
        panic!("GLES required")
    };
    let counts = Rc::<Counts>::default();
    let source = source(Pbuffer::new(counts.clone(), depth_bits)).unwrap();
    // SAFETY: the pbuffer owns this exact context, its display and original surfaces.
    let mut report = unsafe { attach_graphics(&root, source.as_com_ref()) }.unwrap();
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
    Static,
    Upload,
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
                editable: true,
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
        };
        let old = device.create_writable_buffer(desc).into_result().unwrap();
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
    let (mut device, _, counts) = fixture();
    let desc = GpuBufferDesc {
        byte_len: 4,
        usage: GpuBufferUsage::VERTEX,
    };
    let first = device.create_writable_buffer(desc).into_result().unwrap();
    let second = device.create_writable_buffer(desc).into_result().unwrap();
    counts.select.arm(1, move || drop(second));
    drop(first);
    let _new = device
        .create_writable_buffer(GpuBufferDesc { byte_len: 8, ..desc })
        .into_result()
        .unwrap();
    assert_eq!(counts.select.remaining.get(), 0);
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
    let frame = recorded_pass(&mut device, &owner, Some(pipeline.as_com_ref()));
    let desc = GpuBufferDesc {
        byte_len: 4,
        usage: GpuBufferUsage::VERTEX,
    };
    let old = device.create_writable_buffer(desc).into_result().unwrap();

    counts.select.arm(1, move || drop(frame));
    drop(old);
    let _new = device.create_writable_buffer(GpuBufferDesc { byte_len: 8, ..desc }).into_result().unwrap();
    assert_eq!(counts.select.remaining.get(), 0);
    assert!(!probe.local(device.as_com_mut()).unwrap().audit_publications().0);
}

/// A header can abandon the sole user of storage immediately before a scratch allocation.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn upload_header_callback_reclaims_abandoned_recording() {
    let _session = native_session();
    let (mut device, probe, _) = fixture();
    let owner = surface(&mut device);
    let pipeline = crate::gpu::testing::sampled::tint_pipeline(&mut device, &owner);
    let desc = GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Dynamic);
    let mut image = device.create_texture(desc, neocogi_com_sdk::ComOption::None).into_result().unwrap();
    let frame = recorded_pass(&mut device, &owner, Some(pipeline.as_com_ref()));

    let input = crate::gpu::resource::release_on_header(frame);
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
    assert!(!probe.local(device.as_com_mut()).unwrap().audit_publications().0);
}

/// A never-drawn static buffer owns a native allocation. The texture's
/// provider releases it in byte_count, immediately before scratch admission.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn texture_scratch_reclaims_unused_native_buffer_during_header() {
    let _session = native_session();
    // With a capture, scratch already fits. The spare needs the released bytes.
    for capture in [false, true] {
        let (mut device, probe, _counts) = fixture();
        let desc = GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Dynamic);
        let mut image = device.create_texture(desc, neocogi_com_sdk::ComOption::None).into_result().unwrap();
        let _pin = capture.then(|| probe.local(device.as_com_mut()).unwrap().pin_texture(image.as_com_ref()));
        let old = device
            .create_immutable_buffer(GpuBufferDesc {
                    byte_len: 4,
                    usage: GpuBufferUsage::VERTEX,
                }, Bytes::source(vec![0; 4]).as_com_ref())
            .into_result()
            .unwrap();
        let input = crate::gpu::resource::release_on_header(old);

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
    };
    let sibling = device
        .create_writable_buffer(desc)
        .into_result()
        .unwrap();
    for op in [Geometry, Indices, Dynamic, Static, Upload, Import, Prepare] {
        let owner = surface(&mut device);

        let texture = device.import_texture(image.as_com_ref()).unwrap();
        let mut mesh = indexed_mesh(&mut device).unwrap();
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
                .create_writable_buffer(desc)
                .into_result()
                .map(drop)
                .unwrap(),
            Static => device
                .create_immutable_buffer(desc, source.as_com_ref())
                .into_result()
                .map(drop)
                .unwrap(),
            Upload => device
                .append_buffer(GpuBufferUsage::VERTEX, NcCopyFromBufferOffset::new(0, &[9; 4]))
                .into_result()
                .map(drop)
                .unwrap(),
            Import => device.import_texture(image.as_com_ref()).map(drop).unwrap(),
            Prepare => device.prepare_texture(texture.as_com_ref()).map(drop).unwrap(),
        };
        assert_eq!(counts.select.remaining.get(), 0);
        sibling.desc().into_result().unwrap();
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

            let mut view = crate::gpu::testing::region(&mut *device, owner.as_com_ref(), RenderViewRoot { local: ROOT, target: ROOT })
                .into_result()
                .unwrap();
            device.clear_color(view.as_com_mut(), CLEAR).into_result().unwrap();
            let local = probe.local(device.as_com_mut()).unwrap();
            assert!(local.audit_pending(mesh.as_com_ref()));
            let before = local.audit_indices(mesh.as_com_ref());
            let release = if release_surface { Some(owner) } else { None };
            let selected = counts.clone();
            counts.select.arm(if matches!(op, Static) { 2 } else { 1 }, move || {
                selected.fail_select.set(fail);
                drop(view);
                drop(release);
            });
            let status = match op {
                Geometry => indexed_mesh(&mut device).map(drop),
                Indices => device
                    .append_indices_u16(mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, &[1, 1, 2]))
                    .into_result(),
                Dynamic => device
                    .create_writable_buffer(desc)
                    .into_result()
                    .map(drop),
                Static => device
                    .create_immutable_buffer(desc, Bytes::source(vec![0; 4]).as_com_ref())
                    .into_result()
                    .map(drop),
                Upload => device
                    .append_buffer(GpuBufferUsage::VERTEX, NcCopyFromBufferOffset::new(0, &[9; 4]))
                    .into_result()
                    .map(drop),
                _ => unreachable!(),
            };
            // A second device call could mask delayed cleanup.
            let local = probe.local(device.as_com_mut()).unwrap();
            assert_eq!(counts.select.remaining.get(), 0);
            assert_eq!(status, expected, "{op:?}, fail={fail}, release_surface={release_surface}");
            assert!(
                !local.audit_pending(mesh.as_com_ref()),
                "{op:?}, fail={fail}, release_surface={release_surface}"
            );
            let after = local.audit_indices(mesh.as_com_ref());
            if matches!(op, Indices) && status.is_ok() {
                assert_ne!(after.1, before.1);
            } else {
                assert_eq!(after, before);
            }
        }
    }
}

/// A query or a buffer released during its selection can abandon the frame.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn buffer_creation_discards_frames_abandoned_during_selection_or_reclamation() {
    let _session = native_session();
    for (at, fail) in [(1, false), (1, true), (2, false), (2, true)] {
        let (mut device, probe, counts) = fixture();
        let owner = surface(&mut device);
        let mesh = indexed_mesh(&mut device).unwrap();
        let desc = GpuBufferDesc {
            byte_len: 4,
            usage: GpuBufferUsage::VERTEX,
        };
        let survivor = device.create_writable_buffer(desc).into_result().unwrap();
        let temporary = (at == 2).then(|| device.create_writable_buffer(desc).into_result().unwrap());
        let root = RenderViewRoot { local: ROOT, target: ROOT };
        let mut view = crate::gpu::testing::region(&mut *device, owner.as_com_ref(), root).into_result().unwrap();
        device.clear_color(view.as_com_mut(), CLEAR).into_result().unwrap();
        assert!(probe.local(device.as_com_mut()).unwrap().audit_pending(mesh.as_com_ref()));
        let selected = counts.clone();
        counts.select.arm(1, move || {
            if let Some(temporary) = temporary {
                selected.select.arm(1, move || drop(view));
                selected.fail_select.set(fail);
                drop(temporary);
            } else {
                drop(view);
                selected.fail_select.set(fail);
            }
        });
        let status = device.create_writable_buffer(survivor.desc().into_result().unwrap()).into_result().map(drop);
        // Another encoder call could discard the frame and hide a late release.
        let pending = probe.local(device.as_com_mut()).unwrap().audit_pending(mesh.as_com_ref());
        assert_eq!(counts.select.remaining.get(), 0);
        assert_eq!(status, if fail { Err(RENDER_E_BACKEND) } else { Ok(()) });
        assert!(!pending, "selection {at}, failure {fail}");
    }
}

/// A selected pass holds its target even if the caller releases the surface.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn draw_selection_preserves_failure_after_surface_release() {
    let _session = native_session();
    let (mut device, _, counts) = fixture();
    for indexed in [false, true] {
        let owner = surface(&mut device);
        let mesh = indexed_mesh(&mut device).unwrap();
        let mut view = crate::gpu::testing::region(&mut *device, owner.as_com_ref(), RenderViewRoot { local: ROOT, target: ROOT })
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
        counts.select.arm(1, move || drop(owner));
        assert_eq!(draw(), ComResult::Err(RENDER_E_STATE));
        assert_eq!(device.clear_color(view.as_com_mut(), 0), ComResult::Err(RENDER_E_STATE));
        assert_eq!(counts.select.remaining.get(), 0);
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

    let vertices = crate::gpu::testing::upload(&mut device, GpuBufferUsage::VERTEX, &[0; 36]).unwrap();
    let mesh = create_geometry(
        &mut device.query_mut().unwrap(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[Some(GpuVertexStream {
                buffer: vertices.as_com_ref(),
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
    let mut view = crate::gpu::testing::region(&mut *device, resources.as_com_ref(), RenderViewRoot { local: ROOT, target: ROOT })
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
    let expired = probe.local(device.as_com_mut()).unwrap().input_expired(vertices.as_com_ref());
    counts.select.arm(1, move || {
        drop(vertices);
        assert!(expired());
    });
    assert_eq!(device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1), ComResult::Err(NC_E_DROPPED));
    assert_eq!(counts.select.remaining.get(), 0);
    drop(view);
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
    let pipeline = crate::gpu::testing::sampled::tint_pipeline(&mut device, &owner);
    let root = RenderViewRoot { local: ROOT, target: ROOT };
    let mut view = crate::gpu::testing::region(&mut *device, owner.as_com_ref(), root).into_result().unwrap();
    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let page = resident_uniform(&mut device, &mut view);
    device.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    let expired = probe.local(device.as_com_mut()).unwrap().input_expired(page.query_ref::<IGpuBufferAbi>().unwrap());
    assert!(!expired());
    counts.select.arm(1, move || {
        drop(page);
        assert!(expired());
    });
    assert_eq!(device.draw(view.as_com_mut(), 3, 1, 0), ComResult::Err(NC_E_DROPPED));
    assert_eq!(counts.select.remaining.get(), 0);
    assert_eq!(device.clear_color(view.as_com_mut(), 0), ComResult::Err(NC_E_DROPPED));
    drop(view);
    let mut fresh = recorded_pass(&mut device, &owner, None);
    device.render_window(fresh.as_com_mut(), CLEAR).unwrap();
    assert_eq!(counts.swaps.get(), 1);
}

/// Native buffer deletion can abandon the frame. Inspect it before another device call.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn buffer_publication_observes_abandonment_during_late_deletion() {
    let _session = native_session();
    for fail in [false, true] {
        let (mut device, probe, counts) = fixture();
        let owner = surface(&mut device);
        let mesh = indexed_mesh(&mut device).unwrap();
        let desc = GpuBufferDesc {
            byte_len: 4,
            usage: GpuBufferUsage::VERTEX,
        };
        let old = device.create_writable_buffer(desc).into_result().unwrap();
        let root = RenderViewRoot { local: ROOT, target: ROOT };
        let mut view = crate::gpu::testing::region(&mut *device, owner.as_com_ref(), root).into_result().unwrap();
        device.clear_color(view.as_com_mut(), CLEAR).into_result().unwrap();
        let selected = counts.clone();
        // Storage selection followed by one native reservation.
        counts.select.arm(2, move || {
            let nested = selected.clone();
            selected.select.arm(1, move || {
                nested.fail_select.set(fail);
                drop(view);
            });
            drop(old);
        });
        let result = device.create_writable_buffer(desc).into_result();
        assert_eq!(counts.select.remaining.get(), 0);
        assert!(!probe.local(device.as_com_mut()).unwrap().audit_pending(mesh.as_com_ref()));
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
    let frame = recorded_pass(&mut device, &owner, Some(pipeline.as_com_ref()));
    let selected = counts.clone();
    counts.select.arm(2, move || {
        drop(frame);
        next_selection(&selected, true);
    });
    let desc = GpuBufferDesc { byte_len: 4, usage: GpuBufferUsage::VERTEX };
    let result = device.create_writable_buffer(desc).into_result();
    assert_eq!(result.err(), Some(RENDER_E_BACKEND));
    assert_eq!(counts.select.remaining.get(), 0);
    assert!(!probe.local(device.as_com_mut()).unwrap().audit_publications().0);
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
    let desc = GpuBufferDesc {
        byte_len: 4,
        usage: GpuBufferUsage::VERTEX,
    };
    let data = Bytes::source(vec![0; 4]);
    let survivor = device.create_immutable_buffer(desc, data.as_com_ref()).into_result().unwrap();
    let root = RenderViewRoot { local: ROOT, target: ROOT };
    let mut view = crate::gpu::testing::region(&mut *device, owner.as_com_ref(), root).into_result().unwrap();
    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let page = resident_uniform(&mut device, &mut view);
    device.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    drop(page);
    let selected = counts.clone();
    counts.select.arm(1, move || {
        drop(view);
        let nested = selected.clone();
        selected.select.arm(1, move || nested.fail_select.set(true));
    });
    let result = device.create_writable_buffer(survivor.desc().into_result().unwrap()).into_result();
    assert_eq!(counts.select.remaining.get(), 0);
    assert_eq!(result.err(), Some(RENDER_E_BACKEND));
}

/// Sealed commands affect an interior region so the EGL fixture can verify
/// The target is retained while selecting a context and issuing a pass.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn pass_survives_surface_release_during_selection() {
    let _session = native_session();
    let (mut device, _, counts) = fixture();
    let owner = surface(&mut device);
    let mut pass = recorded_pass(&mut device, &owner, None);
    counts.select.arm(1, move || drop(owner));
    device.render_window(pass.as_com_mut(), CLEAR).unwrap();
    assert_eq!(counts.select.remaining.get(), 0);
    assert_eq!(counts.swaps.get(), 1);
}

/// Observe both preflight and cleanup while the device is exclusively
/// borrowed. Early errors do not dispatch to the native driver at all.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn preflight_observation_and_maintenance_are_serialized() {
    let _session = native_session();
    let (mut device, probe, counts) = fixture();
    let drawable = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let extent = device.extent(drawable.as_com_ref()).into_result().unwrap();
    let before = counts.selections.get();
    let active = device.begin_pass(drawable.as_com_ref(), SIZE).into_result().unwrap();
    assert_eq!(device.begin_pass(drawable.as_com_ref(), SIZE).into_result().err(), Some(RENDER_E_BUSY));
    assert_eq!(device.synchronize_size(drawable.as_com_ref()), ComResult::Err(RENDER_E_BUSY));
    drop(active);
    assert_eq!(
        device.begin_pass(drawable.as_com_ref(), Size { width: 0, height: 1 }).into_result().err(),
        Some(NC_E_INVALID_ARG)
    );
    assert_eq!(counts.selections.get(), before);
    // A well-formed stale request can select the context to retire older work.
    let stale = Size { width: 1, height: 1 };
    let mut pass = device.begin_pass(drawable.as_com_ref(), stale).into_result().unwrap();
    assert_eq!(device.render_window(pass.as_com_mut(), CLEAR).unwrap_err().status, RENDER_E_WINDOW_RETRY);
    let mut pass = device.begin_pass(drawable.as_com_ref(), stale).into_result().unwrap();
    probe.local(device.as_com_mut()).unwrap().reject_next_retirement();
    let failed = device.render_window(pass.as_com_mut(), CLEAR).unwrap_err();
    assert_eq!(failed.status, RENDER_E_BACKEND);
    assert!(failed.message.contains("injected retirement failure"));
    assert_eq!(counts.swaps.get(), 0);
    for n in [1, 2] {
        let observer = extent.clone();
        counts.extent.arm(n, move || {
            assert_no_bootstrap(&observer.query().unwrap());
            assert_eq!(observer.size().into_result().unwrap(), SIZE);
        });
        let mut pass = device.begin_pass(drawable.as_com_ref(), SIZE).into_result().unwrap();
        device.render_window(pass.as_com_mut(), CLEAR).unwrap();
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
    let mut pass = device.begin_pass(drawable.as_com_ref(), SIZE).into_result().unwrap();
    counts.fail_select.set(true);
    let err = device.render_window(pass.as_com_mut(), CLEAR).unwrap_err();
    assert_eq!(err.status, RENDER_E_BACKEND);
    assert!(err.message.contains("fixture selection failed"), "{err:?}");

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
        let (mut device, _, counts) = fixture();
        let owner = surface(&mut device);
        let mesh = indexed_mesh(&mut device).unwrap();
        let mut v = crate::gpu::testing::region(&mut *device, owner.as_com_ref(), RenderViewRoot { local: ROOT, target: ROOT })
            .into_result()
            .unwrap();
        let extra = nested.then(|| {
            let desc = GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage::VERTEX,
            };
            device.create_writable_buffer(desc).into_result().unwrap()
        });

        let selected = counts.clone();
        counts.select.arm(1, move || {
            selected.fail_select.set(true);
            drop(extra);
            drop(owner);
        });
        assert_eq!(device.draw_geometry(v.as_com_mut(), mesh.as_com_ref(), 0, 2), ComResult::Err(RENDER_E_BACKEND));

        assert_eq!(device.clear_color(v.as_com_mut(), 0), ComResult::Err(RENDER_E_BACKEND));
        assert_eq!(device.render_window(v.as_com_mut(), 0).unwrap_err().status, RENDER_E_BACKEND);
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
        };
        let released = device.create_writable_buffer(desc).into_result().unwrap();
        let mut pass = device.begin_pass(surface.as_com_ref(), SIZE).into_result().unwrap();
        counts.fail_select.set(true);
        drop(released);
        let mut targets = device.query_mut::<IRenderTargetsAbi>().unwrap();
        let point = GpuAttachmentPoint::Color(0);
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
            _ => targets.submit_result(pass.as_com_mut(), GpuPassInfo::color([0.; 4])),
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
            let (mut device, _probe, counts) = fixture();
            let owner = surface(&mut device);
            let desc = GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage::NONE,
            };
            let data = Bytes::source(vec![1, 2, 3, 4]);
            let src = device
                .create_immutable_buffer(desc, data.as_com_ref())
                .into_result()
                .unwrap();
            let mut dst = device
                .create_writable_buffer(GpuBufferDesc {
                        usage: GpuBufferUsage::NONE,
                        ..desc
                    })
                .into_result()
                .unwrap();
            let start = counts.selections.get();
            if release_surface {
                counts.select.arm(selections, move || drop(owner));
            }
            let mut transfers = device.query_mut::<IRenderTransferAbi>().unwrap();
            let result = if copy {
                transfers.copy_buffer_result(
                    src.query_ref::<IGpuBufferAbi>().unwrap(),
                    dst.as_com_mut(),
                    GpuBufferCopy {
                        src_offset: 0,
                        dst_offset: 0,
                        byte_len: 4,
                    },
                )
            } else {
                transfers.read_immutable_buffer_result(src.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 4 })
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
                let mut queue = device.query_mut::<IRenderCompletionAbi>().unwrap();
                assert_eq!(queue.wait(result.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
                let read = device.query_mut::<IRenderTransferAbi>().unwrap()
                    .read_writable_buffer_result(dst.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 4 }).into_result().unwrap();
                let mut queue = device.query_mut::<IRenderCompletionAbi>().unwrap();
                assert_eq!(queue.wait(read.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
                let mut out = neocogi_com_sdk::NcOutputBuffer::new();
                queue.readback(read.as_com_ref(), out.output(0, 4)).into_result().unwrap();
                assert_eq!(out.as_slice(), &[1, 2, 3, 4]);
            }
        }
    }
}

/// Both standalone and batched submissions poll for retirement.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn async_retirement_precedes_implicit_and_explicit_pass_storage() {
    let _session = native_session();
    for explicit in [false, true] {
        let (mut device, _, counts) = fixture();
        let mut targets = device.query_mut::<IRenderTargetsAbi>().unwrap();
        let attachment = targets.create_attachment(GpuAttachmentDesc::color(SIZE)).into_result().unwrap();
        let source = crate::render::source::TargetDesc::color(attachment).source().unwrap();
        let target = targets.create_target(source.as_com_ref()).into_result().unwrap();
        let mut draw = recorded_pass(&mut device, &target, None);
        let pass = GpuPassInfo::color([0.; 4]);
        let mut batch = device.create_batch().into_result().unwrap();
        if explicit {
            device.add_pass(batch.as_com_mut(), draw.as_com_mut(), pass).into_result().unwrap();
        }

        counts.select.arm(1, || {});
        let receipt = if explicit {
            device.submit_batch_result(batch.as_com_mut())
        } else {
            device.query_mut::<IRenderTargetsAbi>().unwrap().submit_result(draw.as_com_mut(), pass)
        }
        .into_result()
        .unwrap();
        assert_eq!(receipt.status().into_result(), Ok(neocogi_com_sdk::NC_OK.code()));
        assert_eq!(counts.select.remaining.get(), 0);
    }
}

/// The extent callback can release the completed query receipt during the next submission.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn window_extent_can_release_the_previous_query_receipt() {
    use neocogi_com_sdk::{ComOption, NC_OK};
    let _session = native_session();
    let (mut device, _, counts) = fixture();
    let owner = surface(&mut device);
    let record = |device: &mut IRenderDeviceWrapper| {
        let mut view = device.begin_pass(owner.as_com_ref(), SIZE).into_result().unwrap();
        let slot = device
            .begin_query(view.as_com_mut(), GpuQuery::AnySamplesPassedConservative)
            .into_result()
            .unwrap();
        device.end_query(view.as_com_mut(), slot).into_result().unwrap();
        view
    };
    let mut view = record(&mut device);
    let pass = GpuPassInfo::window(CLEAR.to_le_bytes().map(|b| f32::from(b) / 255.));
    let previous = device.submit_window_result(view.as_com_mut(), pass, ComOption::None).into_result().unwrap();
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
    let mut view = record(&mut device);
    device
        .add_window_pass(batch.as_com_mut(), view.as_com_mut(), pass, ComOption::None)
        .into_result()
        .unwrap();
    counts.extent.arm(1, move || drop(previous));
    let receipt = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
    assert_eq!(receipt.status().into_result(), Ok(NC_OK.code()));
    assert_eq!(counts.extent.remaining.get(), 0);
    assert_eq!(counts.swaps.get(), 2);
}

/// This fixture needs an eagerly reserved allocation. A transient input
/// would have no native destructor until the first preparation.
fn resident_uniform(device: &mut IRenderDeviceWrapper, view: &mut ComBox<IRenderPassAbi>) -> ComBox<IImmutableGpuBufferAbi> {
    let data = Bytes::source(vec![0; 16]);
    let desc = GpuBufferDesc {
        byte_len: 16,
        usage: GpuBufferUsage::UNIFORM,
    };
    let input = device.create_immutable_buffer(desc, data.as_com_ref()).into_result().unwrap();
    device
        .bind_uniform_buffer(
            view.as_com_mut(),
            GpuShaderStage::Fragment,
            0,
            input.query_ref::<IGpuBufferAbi>().unwrap(),
            GpuBufferRange { offset: 0, byte_len: 16 },
        )
        .into_result()
        .unwrap();
    input
}

/// Record a view. With a pipeline, the draw becomes the only owner of a native uniform, so discarding the
/// frame can itself invoke the provider.
fn recorded_pass(
    device: &mut IRenderDeviceWrapper,
    owner: &ComArc<IRenderSurfaceAbi>,
    pipeline: Option<ComRef<'_, IGpuPipelineAbi>>,
) -> ComBox<IRenderPassAbi> {
    let root = RenderViewRoot { local: ROOT, target: ROOT };
    let mut view = device.begin_pass(owner.as_com_ref(), SIZE).into_result().unwrap();
    device.set_view_root(view.as_com_mut(), root).into_result().unwrap();
    device.clear_color(view.as_com_mut(), CLEAR).into_result().unwrap();
    if let Some(pipeline) = pipeline {
        device.bind_pipeline(view.as_com_mut(), pipeline).into_result().unwrap();
        let page = resident_uniform(device, &mut view);
        device.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
        drop(page);
        device.maintain().unwrap();
    }
    view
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
    // A retained surface now pins its physical owner. Keep this foreign
    // surface independent of the Mesa display each pbuffer terminates.
    use crate::gpu::testing::{Backend, Core, TestDevice};
    let foreign = TestDevice::<Backend>::new(Core::new()).unwrap().framebuffer().unwrap();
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
            let frame = recorded_pass(&mut device, &owner, Some(pipeline.as_com_ref()));
            let before = probe.local(device.as_com_mut()).unwrap().audit_publications();
            assert!(before.0);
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
            assert_eq!(after, if release { (false, 0, 0) } else { before });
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
        let frame = recorded_pass(&mut device, &owner, Some(pipeline.as_com_ref()));
        let start = counts.selections.get();
        device.maintain().unwrap();
        assert!(probe.local(device.as_com_mut()).unwrap().audit_publications().0);
        let weak = Rc::downgrade(&counts);
        counts.select.arm(counts.selections.get() - start, move || {
            drop(frame);
            next_selection(&weak.upgrade().unwrap(), fail);
        });
        assert_eq!(device.maintain().err().map(|e| e.status), fail.then_some(RENDER_E_BACKEND));
        assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_publications(), (false, 0, 0));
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
            assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_publications(), (false, usize::from(!fail), 0));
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
        let frame = recorded_pass(&mut device, &owner, None);
        let local = probe.local(device.as_com_mut()).unwrap();
        assert!(local.audit_publications().0);
        local.fail_image_registration();
        let weak = Rc::downgrade(&counts);
        counts.select.arm(deletion, move || {
            drop(frame);
            weak.upgrade().unwrap().fail_select.set(fail);
        });
        let error = device.create_image(SIZE, InitialGpuData::None).err().unwrap();
        assert_eq!(error.status, neocogi_com_sdk::NC_E_OUT_OF_MEMORY);
        assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_publications(), (false, 0, 0));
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
        let mut pass = device.begin_pass(target.as_com_ref(), SIZE).into_result().unwrap();
        let work = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .submit_result(pass.as_com_mut(), GpuPassInfo::color([0.; 4]))
            .into_result()
            .unwrap();
        drop(pass);
        assert_eq!(work.status().into_result(), Ok(neocogi_com_sdk::NC_OK.code()));
        let mut queue = device.query_mut::<IRenderCompletionAbi>().unwrap();
        assert_eq!(queue.wait(work.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
        drop(work);
        device.maintain().unwrap();
        assert!(!probe.local(device.as_com_mut()).unwrap().audit_publications().0);
        let frame = recorded_pass(&mut device, &target, None);
        assert!(probe.local(device.as_com_mut()).unwrap().audit_publications().0);
        counts.select.arm(1, move || drop(frame));
        counts.fail_select.set(fail);
        drop(old);
        let result = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .completed_attachment(attachment.as_com_ref())
            .into_result();
        assert_eq!(result.as_ref().err().copied(), fail.then_some(RENDER_E_BACKEND));
        assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_publications(), (false, usize::from(!fail), 0));
        check_retirement(&mut device, &counts, fail);
    }
}

/// Registration failure must leave no recording to strand the device.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn failed_pass_registration_leaves_device_idle() {
    let _session = native_session();
    let (mut device, probe, _) = fixture();
    let owner = surface(&mut device);
    probe.local(device.as_com_mut()).unwrap().fail_pass_registration();
    assert_eq!(
        device.begin_pass(owner.as_com_ref(), SIZE).into_result().err(),
        Some(neocogi_com_sdk::NC_E_OUT_OF_MEMORY)
    );
    let mut pass = recorded_pass(&mut device, &owner, None);
    device.render_window(pass.as_com_mut(), CLEAR).unwrap();
}

mod geometry;
mod recording;
