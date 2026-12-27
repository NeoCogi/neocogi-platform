//! Real provider callbacks from inside generated device calls.
use super::*;
use crate::gpu::source::Bytes;
use crate::render::geometry::{create_geometry, GpuGeometryDesc, GpuVertexStream, GpuIndexDesc, GpuIndexData};
use crate::platform::tests::{Empty, assert_no_bootstrap};

const SIZE: Size = Size { width: 32, height: 24 };
const ROOT: Rect = Rect { x: 3, y: 3, width: 8, height: 8 };
const INFO: RenderInfo = RenderInfo {
    size: SIZE,
    invocation: 1,
    block_count: 0,
    clear: 0xff2030a0,
};
type Owner = ComBox<IRenderResourceGroupAbi>;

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

/// Each iteration has its own controller and budget.
fn group(device: &mut IRenderDeviceWrapper) -> (Owner, ComArc<IRenderResourcesAbi>) {
    limited_group(device, Default::default())
}

/// Enforce the same live-byte accounting through a real GLES driver.
fn limited_group(device: &mut IRenderDeviceWrapper, limits: RenderGroupLimits) -> (Owner, ComArc<IRenderResourcesAbi>) {
    let target = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    assert_no_bootstrap(&target.query().unwrap());
    let owner = device
        .create_group(
            limits,
            target.as_com_ref(),
            RenderGroupPermissions {
                import_images: true,
                ..Default::default()
            },
        )
        .into_result()
        .unwrap();
    let handle = owner.resources().into_result().unwrap();
    assert_no_bootstrap(&handle.query().unwrap());
    (owner, handle)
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
fn indexed_mesh(device: &mut ComBox<IRenderDeviceAbi>, resources: &ComArc<IRenderResourcesAbi>) -> Result<ComBox<IGpuGeometryAbi>, NcStatus> {
    create_geometry(
        &mut device.query_mut().unwrap(),
        resources.as_com_ref(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[0, 1, 2]),
                update: GpuBufferUpdate::Dynamic,
            }),
            ranges: &[GpuDrawRange { first: 0, count: 3 }],
        },
    )
}

/// Deleting the first unused allocation calls the application. A terminal
/// selection failure takes priority even when that callback closes the group.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn creation_propagates_context_loss_during_buffer_deletion() {
    let _session = native_session();
    for close in [false, true] {
        let (mut device, _probe, counts) = fixture();
        let (owner, resources) = group(&mut device);
        let desc = GpuBufferDesc {
            byte_len: 4,
            usage: GpuBufferUsage::VERTEX,
            update: GpuBufferUpdate::Dynamic,
        };
        drop(
            device
                .create_buffer(resources.as_com_ref(), desc, neocogi_com_sdk::ComOption::None)
                .into_result()
                .unwrap(),
        );
        let selected = counts.clone();
        let mut surviving = Some(owner);
        let close_owner = if close { surviving.take() } else { None };
        counts.select.arm(2, move || {
            selected.fail_select.set(true);
            drop(close_owner);
        });
        let result = create_geometry(
            &mut device.query_mut().unwrap(),
            resources.as_com_ref(),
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

/// Retiring the first buffer drops the second from a table already visited.
/// Neither may block admission of the replacement at the exact byte limit.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn deletion_reclaims_another_buffer_released_by_the_provider() {
    let _session = native_session();
    let (mut device, probe, counts) = fixture();
    let (_owner, resources) = limited_group(&mut device, RenderGroupLimits { live_bytes: 32, ..Default::default() });
    let desc = GpuBufferDesc {
        byte_len: 4,
        usage: GpuBufferUsage::VERTEX,
        update: GpuBufferUpdate::Dynamic,
    };
    let first = device
        .create_buffer(resources.as_com_ref(), desc, neocogi_com_sdk::ComOption::None)
        .into_result()
        .unwrap();
    let second = device
        .create_buffer(resources.as_com_ref(), desc, neocogi_com_sdk::ComOption::None)
        .into_result()
        .unwrap();
    drop(first);
    counts.select.arm(2, move || drop(second));
    let _new = device
        .create_buffer(resources.as_com_ref(), GpuBufferDesc { byte_len: 8, ..desc }, neocogi_com_sdk::ComOption::None)
        .into_result()
        .unwrap();
    assert_eq!(counts.select.remaining.get(), 0);
    assert_eq!(probe.live_bytes(device.as_com_mut(), resources.as_com_ref()).unwrap(), 32);
}

/// A never-drawn static buffer owns a native allocation. The texture's
/// provider releases it in byte_count, immediately before scratch admission.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn texture_scratch_reclaims_unused_native_buffer_during_header() {
    let _session = native_session();
    let (mut device, probe, _counts) = fixture();
    let (_owner, resources) = limited_group(&mut device, RenderGroupLimits { live_bytes: 8, ..Default::default() });
    let desc = GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Dynamic);
    let mut image = device
        .create_texture(resources.as_com_ref(), desc, neocogi_com_sdk::ComOption::None)
        .into_result()
        .unwrap();
    let old = device
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Static,
            },
            neocogi_com_sdk::ComOption::Some(Bytes::source(vec![0; 4]).as_com_ref()),
        )
        .into_result()
        .unwrap();
    let input = crate::gpu::resource::release_on_header(old);
    assert_eq!(probe.live_bytes(device.as_com_mut(), resources.as_com_ref()).unwrap(), 8);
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
    assert_eq!(probe.live_bytes(device.as_com_mut(), resources.as_com_ref()).unwrap(), 4);
}

/// Close and destruction each invalidate admission even though make_current
/// succeeds. The old storage and the caller's output must remain untouched.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn selection_rechecks_group_before_publication_or_transfer() {
    use Operation::*;
    let _session = native_session();
    let (mut device, probe, counts) = fixture();
    let image = device.create_image(Size { width: 1, height: 1 }, InitialGpuData::None).unwrap();
    let (_sibling, other) = group(&mut device);
    let desc = GpuBufferDesc {
        byte_len: 4,
        usage: GpuBufferUsage::VERTEX,
        update: GpuBufferUpdate::Static,
    };
    let sibling = device
        .create_buffer(
            other.as_com_ref(),
            GpuBufferDesc { update: GpuBufferUpdate::Dynamic, ..desc },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    for close in [false, true] {
        for op in [Geometry, Indices, Dynamic, Streamed, Static, Upload, Info, Read, Import, Prepare] {
            let (mut owner, resources) = group(&mut device);
            let mut buffer = device
                .create_buffer(
                    resources.as_com_ref(),
                    GpuBufferDesc { update: GpuBufferUpdate::Dynamic, ..desc },
                    neocogi_com_sdk::ComOption::None,
                )
                .into_result()
                .unwrap();
            device
                .upload_buffer(buffer.as_com_mut(), NcCopyFromBufferOffset::new(0, &[4, 3, 2, 1]))
                .into_result()
                .unwrap();
            let texture = device.import_texture(resources.as_com_ref(), image.as_com_ref()).unwrap();
            let mut mesh = indexed_mesh(&mut device, &resources).unwrap();
            let before = probe.local(device.as_com_mut()).unwrap().audit_buffer(buffer.as_com_ref());
            let indices = probe.local(device.as_com_mut()).unwrap().audit_indices(mesh.as_com_ref());
            let mut output = NcOutputBuffer::new();
            let source = Bytes::source(vec![8; 4]);
            // In the explicit-close case keep the closed controller alive
            // until after all assertions, isolating close from destruction.
            let retained = Rc::new(Cell::new(None));
            let keep = retained.clone();
            counts.select.arm(if matches!(op, Static) { 2 } else { 1 }, move || {
                if close {
                    owner.close().into_result().unwrap();
                    keep.set(Some(owner))
                } else {
                    drop(owner)
                }
            });
            let err = match op {
                Geometry => indexed_mesh(&mut device, &resources).unwrap_err(),
                Indices => device
                    .update_indices_u16(mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, &[1]))
                    .into_result()
                    .unwrap_err(),
                Dynamic => device
                    .create_buffer(
                        resources.as_com_ref(),
                        GpuBufferDesc { update: GpuBufferUpdate::Dynamic, ..desc },
                        neocogi_com_sdk::ComOption::None,
                    )
                    .into_result()
                    .unwrap_err(),
                Streamed => device
                    .create_buffer(
                        resources.as_com_ref(),
                        GpuBufferDesc {
                            update: GpuBufferUpdate::Streamed,
                            ..desc
                        },
                        neocogi_com_sdk::ComOption::None,
                    )
                    .into_result()
                    .unwrap_err(),
                Static => device
                    .create_buffer(resources.as_com_ref(), desc, neocogi_com_sdk::ComOption::Some(source.as_com_ref()))
                    .into_result()
                    .unwrap_err(),
                Upload => device
                    .upload_buffer(buffer.as_com_mut(), NcCopyFromBufferOffset::new(0, &[9; 4]))
                    .into_result()
                    .unwrap_err(),
                Read => device.read_buffer(buffer.as_com_ref(), output.output(0, 4)).into_result().unwrap_err(),
                Info => device.buffer_info(buffer.as_com_ref()).into_result().unwrap_err(),
                Import => device.import_texture(resources.as_com_ref(), image.as_com_ref()).unwrap_err().status,
                Prepare => device.prepare_texture(resources.as_com_ref(), texture.as_com_ref()).unwrap_err().status,
            };
            assert_eq!(err, NC_E_DROPPED, "{op:?}, close={close}");
            assert_eq!(counts.select.remaining.get(), 0);
            assert!(output.is_empty());
            assert_eq!(retained.take().is_some(), close);
            assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_buffer(buffer.as_com_ref()), before);
            assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_indices(mesh.as_com_ref()), indices);
            device.buffer_info(sibling.as_com_ref()).into_result().unwrap();
        }
    }
    assert_eq!(counts.swaps.get(), 0);
}

/// A resource operation must release the recording in the same call, even
/// when its context callback revokes the group or reports a driver failure.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn resource_selection_releases_abandoned_frames_before_returning() {
    use Operation::*;
    let _session = native_session();
    let desc = GpuBufferDesc {
        byte_len: 4,
        usage: GpuBufferUsage::VERTEX,
        update: GpuBufferUpdate::Static,
    };
    for op in [Geometry, Indices, Dynamic, Static, Upload] {
        for (fail, revoke, expected) in [
            (false, false, Ok(())),
            (false, true, Err(NC_E_DROPPED)),
            (true, false, Err(RENDER_E_BACKEND)),
            (true, true, Err(RENDER_E_BACKEND)),
        ] {
            // A failed make_current can leave this device unavailable.
            let (mut device, probe, counts) = fixture();
            let (owner, resources) = group(&mut device);
            let mut mesh = indexed_mesh(&mut device, &resources).unwrap();
            let mut buffer = device
                .create_buffer(
                    resources.as_com_ref(),
                    GpuBufferDesc { update: GpuBufferUpdate::Dynamic, ..desc },
                    neocogi_com_sdk::ComOption::None,
                )
                .into_result()
                .unwrap();
            let mut frame = device.begin_frame().into_result().unwrap();
            let mut view = device
                .begin_view(frame.as_com_mut(), RenderViewRoot { local: ROOT, target: ROOT }, resources.as_com_ref())
                .into_result()
                .unwrap();
            device.clear_color(view.as_com_mut(), INFO.clear).into_result().unwrap();
            let local = probe.local(device.as_com_mut()).unwrap();
            assert!(local.audit_pending(mesh.as_com_ref()) > 0);
            let before = local.audit_indices(mesh.as_com_ref());
            let release = if revoke { Some(owner) } else { None };
            let selected = counts.clone();
            counts.select.arm(if matches!(op, Static) { 2 } else { 1 }, move || {
                selected.fail_select.set(fail);
                drop(frame);
                drop(release);
            });
            let status = match op {
                Geometry => indexed_mesh(&mut device, &resources).map(drop),
                Indices => device.update_indices_u16(mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, &[1])).into_result(),
                Dynamic => device
                    .create_buffer(
                        resources.as_com_ref(),
                        GpuBufferDesc { update: GpuBufferUpdate::Dynamic, ..desc },
                        neocogi_com_sdk::ComOption::None,
                    )
                    .into_result()
                    .map(drop),
                Static => device
                    .create_buffer(
                        resources.as_com_ref(),
                        desc,
                        neocogi_com_sdk::ComOption::Some(Bytes::source(vec![0; 4]).as_com_ref()),
                    )
                    .into_result()
                    .map(drop),
                Upload => device.upload_buffer(buffer.as_com_mut(), NcCopyFromBufferOffset::new(0, &[9; 4])).into_result(),
                _ => unreachable!(),
            };
            // A second device call could mask delayed cleanup.
            let local = probe.local(device.as_com_mut()).unwrap();
            assert_eq!(counts.select.remaining.get(), 0);
            assert_eq!(status, expected, "{op:?}, fail={fail}, revoke={revoke}");
            assert_eq!(local.audit_pending(mesh.as_com_ref()), 0, "{op:?}, fail={fail}, revoke={revoke}");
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

/// A draw borrows only a view. Its independently held frame can disappear
/// before capture, as can the group owning the bound resources.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn draw_selection_rechecks_the_frame_and_controller() {
    let _session = native_session();
    let (mut device, _, counts) = fixture();
    for indexed in [false, true] {
        for drop_frame in [false, true] {
            let (owner, resources) = group(&mut device);
            let mesh = indexed_mesh(&mut device, &resources).unwrap();
            let mut frame = device.begin_frame().into_result().unwrap();
            let mut view = device
                .begin_view(frame.as_com_mut(), RenderViewRoot { local: ROOT, target: ROOT }, resources.as_com_ref())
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
                assert_eq!(draw(), ComResult::Err(NC_E_DROPPED));
                assert_eq!(device.take_block(frame.as_com_mut()).into_result().unwrap_err(), NC_E_DROPPED);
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
    let (mut device, _, counts) = fixture();
    let (_owner, resources) = group(&mut device);
    let vertices = device
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 36,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Dynamic,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let mesh = create_geometry(
        &mut device.query_mut().unwrap(),
        resources.as_com_ref(),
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
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Vertex,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"vs"),
        )
        .unwrap();
    let fs = device
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Fragment,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"fs"),
        )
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
                step: GpuStepMode::Instance { divisor: 1 },
            },
        ],
        attributes: vec![
            GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32, 3, GpuVertexConversion::Float),
            GpuVertexAttribute::stream(1, 7, 0, GpuVertexFormat::Float32, 3, GpuVertexConversion::Float),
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
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: ROOT, target: ROOT }, resources.as_com_ref())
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
    counts.select.arm(1, move || drop(vertices));
    assert_eq!(device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1), ComResult::Err(NC_E_DROPPED));
    assert_eq!(counts.select.remaining.get(), 0);
    assert_eq!(device.take_block(frame.as_com_mut()).into_result().unwrap_err(), NC_E_DROPPED);
    device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    assert_eq!(counts.swaps.get(), 0);
}

/// Sealed commands affect an interior region so the EGL fixture can verify
/// the exact outer clear color and count swaps independently of block order.
fn block(device: &mut IRenderDeviceWrapper, r: &ComArc<IRenderResourcesAbi>, rect: Rect) -> ComBox<IRenderViewBlockAbi> {
    let mut f = device.begin_frame().into_result().unwrap();
    let mut v = device
        .begin_view(f.as_com_mut(), RenderViewRoot { local: rect, target: rect }, r.as_com_ref())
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

/// Stream and final extent precede acceptance. Context selection happens
/// after acceptance, and must never turn an accepted frame into half a frame.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn revocation_covers_whole_frames_in_both_orders() {
    let _session = native_session();
    let (mut device, probe, counts) = fixture();
    for reverse in [false, true] {
        for phase in 0..3 {
            let (owner, r) = group(&mut device);
            let (_other, s) = group(&mut device);
            let mut blocks = vec![block(&mut device, &r, ROOT), block(&mut device, &s, ROOT)];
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
            assert_eq!(result, if phase == 2 { Ok(()) } else { Err(NC_E_DROPPED) });
            assert_eq!(calls.get(), 2);
            assert_eq!(counts.swaps.get(), before + usize::from(phase == 2));
            assert!(probe.local(device.as_com_mut()).unwrap().prepared_is_empty());
            assert_eq!(device.render_window(info, stream.as_com_ref()).unwrap_err().status, NC_E_DROPPED);
            assert_eq!(counts.swaps.get(), before + usize::from(phase == 2));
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

/// A failed native selection wins over a simultaneous close. Later
/// commands on the rejected view must report exactly that same status.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn failed_selection_preserves_the_first_draw_error() {
    let _session = native_session();
    // Draws also reclaim registrations for draw-time storage.
    for selection in 1..=2 {
        let (mut device, probe, counts) = fixture();
        let (owner, r) = group(&mut device);
        let mesh = indexed_mesh(&mut device, &r).unwrap();
        let mut f = device.begin_frame().into_result().unwrap();
        let mut v = device
            .begin_view(f.as_com_mut(), RenderViewRoot { local: ROOT, target: ROOT }, r.as_com_ref())
            .into_result()
            .unwrap();
        if selection == 2 {
            let desc = GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Dynamic,
            };
            drop(
                device
                    .create_buffer(r.as_com_ref(), desc, neocogi_com_sdk::ComOption::None)
                    .into_result()
                    .unwrap(),
            );
        }
        let before = probe.local(device.as_com_mut()).unwrap().audit_attempts();
        let selected = counts.clone();
        counts.select.arm(selection, move || {
            selected.fail_select.set(true);
            drop(owner);
        });
        assert_eq!(device.draw_geometry(v.as_com_mut(), mesh.as_com_ref(), 0, 2), ComResult::Err(RENDER_E_BACKEND));
        assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_attempts(), (before.0 + 1, before.1 + 6));
        assert_eq!(device.cancel_view(v.as_com_mut()), ComResult::Err(RENDER_E_BACKEND));
        assert_eq!(device.end_frame(f.as_com_mut()), ComResult::Err(RENDER_E_BACKEND));
        device.abort_frame(f.as_com_mut()).into_result().unwrap();
        assert_eq!(counts.swaps.get(), 0);
    }
}

/// A physical failure during preflight is an immediate rejected submission.
/// The outer transport result still carries a valid diagnostic object.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn deletion_failure_returns_rejected_target_submissions() {
    let _session = native_session();
    for operation in 0..3 {
        let (mut device, _probe, counts) = fixture();
        let (_owner, resources) = group(&mut device);
        let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
        let desc = GpuBufferDesc {
            byte_len: 4,
            usage: GpuBufferUsage::VERTEX,
            update: GpuBufferUpdate::Dynamic,
        };
        drop(
            device
                .create_buffer(resources.as_com_ref(), desc, neocogi_com_sdk::ComOption::None)
                .into_result()
                .unwrap(),
        );
        counts.fail_select.set(true);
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
/// ready. Closing the group at that point must still prevent acceptance.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn closing_group_during_fence_selection_rejects_transfers() {
    let _session = native_session();
    for copy in [false, true] {
        // Measure the control call on a fresh queue so the test need not
        // assume how many context selections preparation performs.
        let mut selections = 0;
        for revoke in [false, true] {
            let (mut device, probe, counts) = fixture();
            let target = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
            let owner = device
                .create_group(
                    RenderGroupLimits { transfer_bytes: 8, ..Default::default() },
                    target.as_com_ref(),
                    RenderGroupPermissions {
                        allow_transfers: true,
                        ..Default::default()
                    },
                )
                .into_result()
                .unwrap();
            let r = owner.resources().into_result().unwrap();
            let desc = GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage::COPY_SRC,
                update: GpuBufferUpdate::Static,
            };
            let data = Bytes::source(vec![1, 2, 3, 4]);
            let src = device
                .create_buffer(r.as_com_ref(), desc, neocogi_com_sdk::ComOption::Some(data.as_com_ref()))
                .into_result()
                .unwrap();
            let mut dst = device
                .create_buffer(
                    r.as_com_ref(),
                    GpuBufferDesc {
                        usage: GpuBufferUsage::COPY_DST,
                        update: GpuBufferUpdate::Device,
                        ..desc
                    },
                    neocogi_com_sdk::ComOption::None,
                )
                .into_result()
                .unwrap();
            let start = counts.selections.get();
            if revoke {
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
                transfers.read_buffer_result(src.as_com_ref(), 0, 4)
            }
            .into_result()
            .unwrap();
            if revoke {
                assert_eq!(counts.select.remaining.get(), 0);
                assert_eq!(result.status().into_result(), Ok(NC_E_DROPPED.code()));
                assert_eq!(
                    device.query_mut::<IRenderCompletionAbi>().unwrap().poll(result.as_com_ref()).into_result(),
                    Err(RENDER_E_OWNER)
                );
                assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_buffer(dst.as_com_ref()).1, vec![0; 4]);
            } else {
                check_outcome(&result, "transfer control").unwrap();
                selections = counts.selections.get() - start;
                assert!(selections >= 2);
                if copy {
                    assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_buffer(dst.as_com_ref()).1, vec![1, 2, 3, 4]);
                }
            }
        }
    }
}
