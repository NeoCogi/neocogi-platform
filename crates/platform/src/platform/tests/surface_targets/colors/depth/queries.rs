//! Exercise results through real render passes and completion receipts.
use super::*;
use neocogi_com_sdk::{NC_E_OUT_OF_RANGE};

fn record(device: &mut Device, resources: &ComArc<IRenderSurfaceAbi>, kind: GpuQuery) -> ComBox<IRenderPassAbi> {
    record_queries(device, resources, kind, true, 1).0
}

/// The first pass of the shutdown test needs only a color attachment.
/// Existing visibility tests require the second draw to fail its depth test.
fn record_queries(
    device: &mut Device,
    resources: &Surface,
    kind: GpuQuery,
    depth: bool,
    count: usize,
) -> (ComBox<IRenderPassAbi>, Vec<[PassOperationIndex; 4]>) {
    let source = Bytes::source(SOURCE.to_vec());
    let mut shader = |stage, entry: &[u8]| device.create_shader(stage, source.as_com_ref(), NcCopyFromBufferOffset::new(0, entry)).unwrap();
    let vs = shader(GpuShaderStage::Vertex, b"vs");
    let fs = shader(GpuShaderStage::Fragment, b"test");
    let mut desc = PipelineDesc::default();
    if depth {
        desc.state.depth.compare = GpuCompare::Less;
    }
    let pipeline = device
        .create_pipeline(resources.as_com_ref(), desc.source().unwrap().as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let size = device.surface_size(resources.as_com_ref()).into_result().unwrap();
    let mut view = clears(device, resources, size, &[(FULL, 0xff000000)]);
    let mut operations = Vec::new();
    for _ in 0..count {
        device
            .set_view_root(view.as_com_mut(), RenderViewRoot { local: FULL, target: FULL })
            .into_result()
            .unwrap();
        device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        let visible = device.begin_query(view.as_com_mut(), kind).into_result().unwrap();
        let primitives = device.begin_query(view.as_com_mut(), GpuQuery::PrimitivesWritten).into_result().unwrap();
        device.push_clip(view.as_com_mut(), FULL).into_result().unwrap();
        device.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
        device.pop(view.as_com_mut()).into_result().unwrap();
        if depth {
            // This clear may be a fullscreen triangle.
            device.clear_depth(view.as_com_mut(), 0.25).into_result().unwrap();
        }
        device.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
        device.end_query(view.as_com_mut(), visible).into_result().unwrap();
        let clears = device
            .begin_query(view.as_com_mut(), GpuQuery::AnySamplesPassedConservative)
            .into_result()
            .unwrap();
        device.clear_color(view.as_com_mut(), 0xff0000ff).into_result().unwrap();
        device.end_query(view.as_com_mut(), primitives).into_result().unwrap();
        device.end_query(view.as_com_mut(), clears).into_result().unwrap();
        let empty = device.begin_query(view.as_com_mut(), kind).into_result().unwrap();
        device.end_query(view.as_com_mut(), empty).into_result().unwrap();
        operations.push([visible, primitives, clears, empty]);
    }
    (view, operations)
}

fn answer(device: &mut Device, work: &ComBox<IGpuSubmissionAbi>, operation: PassOperationIndex) -> Result<u64, NcStatus> {
    device
        .query_mut::<IRenderCompletionAbi>()
        .unwrap()
        .query_result(
            work.as_com_ref(),
            GpuResultIndex {
                pass_index: PassIndex::STANDALONE,
                operation,
            },
        )
        .into_result()
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn pass_operations_follow_recording_order_and_count_only_user_draws() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let caps = device.capabilities().into_result().unwrap();
    let exact = caps.feature(GpuFeature::Occlusion).into_result().unwrap() == GpuSupport::Native;
    assert_eq!(caps.feature(GpuFeature::ConservativeOcclusion).into_result(), Ok(GpuSupport::Native));
    let kind = if exact {
        GpuQuery::AnySamplesPassed
    } else {
        GpuQuery::AnySamplesPassedConservative
    };
    let depth = [F::Depth16Unorm, F::Depth24Unorm, F::Depth32Float].into_iter().find_map(|format| {
        let mut desc = GpuAttachmentDesc::color(EXTENT);
        desc.texture.format = format;
        (caps.texture_support(desc.texture, 1).into_result().unwrap() != GpuSupport::Unsupported).then_some(desc)
    });
    // Repeat the query and callback lifetime checks on a window.
    let framebuffer = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    replay(device, framebuffer, kind, true);
    let Some(depth) = depth else { return };
    let depth = device.query_mut::<IRenderTargetsAbi>().unwrap().create_attachment(depth).into_result().unwrap();
    let color = device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .create_attachment(GpuAttachmentDesc::color(EXTENT))
        .into_result()
        .unwrap();
    let target = select_depth(device, &depth, Some(&color));
    replay(device, target, kind, false);
}

fn replay(device: &mut Device, target: Surface, kind: GpuQuery, window: bool) {
    let exact = kind == GpuQuery::AnySamplesPassed;
    let submit = |device: &mut Device, count| {
        let (mut commands, indices) = record_queries(device, &target, kind, true, count);
        let work = if window {
            let pass = GpuPassInfo::window([0.; 4]);
            device.submit_window_result(commands.as_com_mut(), pass, ComOption::None).into_result().unwrap()
        } else {
            let mut pass = GpuPassInfo::color([0.; 4]);
            pass.depth = ComOption::Some(GpuDepthOps {
                load: GpuLoad::Clear,
                store: GpuStore::Discard,
                clear: 1.,
            });
            device
                .query_mut::<IRenderTargetsAbi>()
                .unwrap()
                .submit_result(commands.as_com_mut(), pass)
                .into_result()
                .unwrap()
        };
        (work, indices)
    };
    let (work, ops) = submit(device, 2);
    check_outcome(&work, "repeated visibility queries").unwrap();
    assert_eq!(answer(device, &work, ops[0][0]), Err(RENDER_E_BUSY));
    wait(device, &work, NC_OK);
    assert_eq!(answer(device, &work, ops[0][0]), Ok(1));
    if exact {
        assert_eq!(answer(device, &work, ops[1][0]), Ok(0));
    }
    for (i, set) in ops.iter().enumerate() {
        assert_eq!(set.map(|index| index.value), std::array::from_fn(|j| (4 * i + j) as u32));
        for &operation in &set[1..] {
            assert_eq!(answer(device, &work, operation), Ok(0));
        }
    }
    assert_eq!(answer(device, &work, PassOperationIndex { value: 8 }), Err(NC_E_OUT_OF_RANGE));
    let (new, indices) = submit(device, 1);
    wait(device, &new, NC_OK);
    assert_eq!(answer(device, &work, ops[0][0]), Ok(1));
    drop((work, target));
    device.maintain().unwrap();
    assert_eq!(answer(device, &new, indices[0][0]), Ok(1));
    assert_eq!(answer(device, &new, ops[1][0]), Err(NC_E_OUT_OF_RANGE));
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn window_results_share_completion_with_a_cropped_capture() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let resources = surface.clone();
    let mut commands = record(device, &resources, GpuQuery::AnySamplesPassedConservative);
    assert_eq!(device.render_window(commands.as_com_mut(), 0xff000000).unwrap_err().status, RENDER_E_STATE);
    let pass = GpuPassInfo::window([0.; 4]);
    let capture = device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .target_info(surface.as_com_ref())
        .into_result()
        .unwrap()
        .window_capture;
    let crop = if capture == GpuSupport::Unsupported {
        ComOption::None
    } else {
        ComOption::Some(FULL)
    };
    // A clear-only prefix occupies ordinal zero. The visibility and
    // capture operations must still use the terminal window position.
    let colors = attachments(device);
    let prefix = select(device, &colors, 1);
    let copied = select(device, &colors, 2);
    let mut batch = device.create_batch().into_result().unwrap();
    add_clear(device, batch.as_com_mut(), prefix.as_com_ref(), GpuPassInfo::color([0.; 4]))
        .into_result()
        .unwrap();
    let blit_index = device
        .add_blit(
            batch.as_com_mut(),
            prefix.as_com_ref(),
            copied.as_com_ref(),
            GpuBlit {
                src: GpuAttachmentPoint::Color(0),
                dst: GpuAttachmentPoint::Color(1),
                src_rect: FULL,
                dst_rect: FULL,
                flip_x: false,
                flip_y: false,
                filter: GpuFilter::Nearest,
            },
        )
        .into_result()
        .unwrap();
    let (mut commands, indices) = record_queries(device, &resources, GpuQuery::AnySamplesPassedConservative, true, 1);
    let pass_index = device
        .add_window_pass(batch.as_com_mut(), commands.as_com_mut(), pass, crop)
        .into_result()
        .unwrap();
    assert_eq!(pass_index.value, 2);
    let work = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
    wait(device, &work, NC_OK);
    assert_eq!(answer(device, &work, indices[0][0]), Err(NC_E_OUT_OF_RANGE));
    let blit_result = GpuResultIndex {
        pass_index: blit_index,
        operation: indices[0][0],
    };
    assert_eq!(
        device
            .query_mut::<IRenderCompletionAbi>()
            .unwrap()
            .query_result(work.as_com_ref(), blit_result)
            .into_result(),
        Err(NC_E_OUT_OF_RANGE)
    );
    let lookup = |device: &mut Device, operation| {
        device
            .query_mut::<IRenderCompletionAbi>()
            .unwrap()
            .query_result(work.as_com_ref(), GpuResultIndex { pass_index, operation })
            .into_result()
    };
    assert_eq!(lookup(device, indices[0][0]), Ok(1));
    assert_eq!(lookup(device, indices[0][2]), Ok(0));
    if capture != GpuSupport::Unsupported {
        let mut pixels = NcOutputBuffer::new();
        device
            .query_mut::<IRenderCompletionAbi>()
            .unwrap()
            .readback(work.as_com_ref(), pixels.output(0, 32))
            .into_result()
            .unwrap();
        assert_eq!(pixels.as_slice(), RED.repeat(8));
    }
    assert_eq!(lookup(device, indices[0][0]), Ok(1));
}

/// The independent public fence may complete before the driver has collected
/// the command packet. A retirement error must precede query admission.
#[cfg(feature = "vulkan")]
#[test]
#[ignore = "requires a native Vulkan window"]
fn queried_windows_collect_native_storage_before_new_reservations() {
    use crate::gpu::backends::vulkan::surface_tests::{WindowScope, WINDOW_PROBE};
    let _session = native_session();
    let _scope = WindowScope::start();
    let mut native = window();
    let device = &mut native.window.device;
    let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let resources = surface.clone();
    let issue = |host: &mut Device| {
        let mut commands = record(host, &resources, GpuQuery::AnySamplesPassed);
        host.submit_window_result(commands.as_com_mut(), GpuPassInfo::window([0.; 4]), ComOption::None)
            .into_result()
            .unwrap()
    };
    WINDOW_PROBE.with_borrow_mut(|p| p.as_mut().unwrap().defer_retirement = true);
    let first = issue(device);
    wait(device, &first, NC_OK);
    WINDOW_PROBE.with_borrow_mut(|p| {
        let p = p.as_mut().unwrap();
        p.defer_retirement = false;
        p.retirement_pending = true;
    });
    // Retirement failure must precede the next acquire.
    let failed = issue(device);
    wait(device, &failed, RENDER_E_BACKEND);
    WINDOW_PROBE.with_borrow(|p| {
        let p = p.as_ref().unwrap();
        assert_eq!((p.acquires, p.retirement_errors), (1, 1));
    });
    drop(first);
    let next = issue(device);
    wait(device, &next, NC_OK);
}

/// Reclaim public registrations before polling the native proof. The
/// query commands still have their native pool and replay reservations,
/// but each begin/end interval belongs to the logical recording alone.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn unobserved_query_submission_retires_after_early_release() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let mut commands = record(device, &surface, GpuQuery::AnySamplesPassedConservative);
    let pass = GpuPassInfo::window([0.; 4]);
    let mut batch = device.create_batch().into_result().unwrap();
    device
        .add_window_pass(batch.as_com_mut(), commands.as_com_mut(), pass, ComOption::None)
        .into_result()
        .unwrap();
    // Every backend can observe completion during frame finish.
    // Withhold that observation while releasing the public receipt.
    #[cfg(feature = "vulkan")]
    let pending = {
        use crate::gpu::backends::vulkan::surface_tests::{WindowScope, WINDOW_PROBE};
        let scope = WindowScope::start();
        WINDOW_PROBE.with_borrow_mut(|p| p.as_mut().unwrap().defer_retirement = true);
        scope
    };
    #[cfg(feature = "wgpu")]
    {
        native.probe.local(device.as_com_mut()).unwrap().hold_graphics(true);
    }
    #[cfg(feature = "glow")]
    let pending = crate::gpu::backends::glow::WaitOverride::pending();
    let receipt = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
    assert_eq!(receipt.status().into_result(), Ok(NC_OK.code()));

    drop((commands, receipt, batch, surface));

    #[cfg(feature = "vulkan")]
    drop(pending);
    #[cfg(feature = "wgpu")]
    {
        native.probe.local(device.as_com_mut()).unwrap().hold_graphics(false);
    }
    #[cfg(feature = "glow")]
    {
        assert!(pending.calls() > 0);
        drop(pending);
    }
    {
        let mut queue = device.query_mut::<IRenderCompletionAbi>().unwrap();
        let marker = queue.fence_result().into_result().unwrap();
        assert_eq!(queue.wait(marker.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
    }
    device.maintain().unwrap();
}

/// A window can close with native queries, a pending capture and a
/// reserved immutable buffer even while all their public handles remain live.
#[cfg(feature = "wgpu")]
#[test]
#[ignore = "requires an SDL window and a native wgpu adapter"]
fn shutdown_with_unobserved_queries_capture_and_idle_buffer() {
    let _session = native_session();
    let mut fixture = window();
    let device = &mut fixture.window.device;
    let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let target = device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .target_info(surface.as_com_ref())
        .into_result()
        .unwrap();
    let capture = if target.window_capture == GpuSupport::Unsupported {
        ComOption::None
    } else {
        ComOption::Some(Rect { x: 0, y: 0, width: 2, height: 2 })
    };
    let kind = GpuQuery::AnySamplesPassedConservative;
    let colors = attachments(device);
    let image = select(device, &colors, 1);

    let bytes = Bytes::source(vec![1; 5]);
    let buffer = device
        .create_immutable_buffer(GpuBufferDesc {
                byte_len: 5,
                usage: GpuBufferUsage::VERTEX,
            }, bytes.as_com_ref())
        .into_result()
        .unwrap();
    // Each pass allocates and schedules its own query pool. Submit both
    // and the window capture together, then close without a public wait.
    let mut batch = device.create_batch().into_result().unwrap();
    let pass = GpuPassInfo::color([0.; 4]);
    let (mut first, _) = record_queries(device, &image, kind, false, 1);
    device.add_pass(batch.as_com_mut(), first.as_com_mut(), pass).into_result().unwrap();
    let mut commands = record(device, &surface, kind);
    device
        .add_window_pass(batch.as_com_mut(), commands.as_com_mut(), GpuPassInfo::window([0.; 4]), capture)
        .into_result()
        .unwrap();
    let receipt = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
    assert_eq!(receipt.status().into_result(), Ok(NC_OK.code()));

    let probe = fixture.probe.clone();
    drop(fixture);
    assert!(!probe.is_alive() && probe.native_alive());
    drop((receipt, batch, surface, commands, image, first, colors, buffer));
    assert!(!probe.native_alive());
}
