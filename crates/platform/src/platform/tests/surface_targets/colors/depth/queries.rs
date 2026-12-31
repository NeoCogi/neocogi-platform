//! Exercise results through real render passes and completion receipts.
use super::*;
use neocogi_com_sdk::{NC_E_OUT_OF_RANGE};

#[com_object(persist = false, interfaces(IRenderStream))]
/// Reuse the same sealed contribution, varying only the stream position.
struct Repeat {
    /// A shared stream callback may release an existing receipt. The
    /// caller inserts it between submissions and the next callback takes it.
    release: std::rc::Rc<std::cell::Cell<Option<ComBox<IGpuSubmissionAbi>>>>,
    /// A clear-only block has no operations.
    clear: ComBox<IRenderViewBlockAbi>,
    /// This block writes depth so the next occurrence gets a different answer.
    test: ComBox<IRenderViewBlockAbi>,
}
impl IRenderStream for Repeat {
    fn view(&self, invocation: u64, index: u32) -> ComResult<neocogi_com_sdk::ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        drop(self.release.take());
        ComResult::Ok(if invocation == 1 && index == 0 {
            self.clear.as_com_ref()
        } else {
            self.test.as_com_ref()
        })
    }
}

fn record(device: &mut Device, resources: &ComArc<IRenderSurfaceAbi>, kind: GpuQuery) -> ComBox<IRenderViewBlockAbi> {
    record_queries(device, resources, kind, true)
}

/// The first pass of the shutdown test needs only a color attachment.
/// Existing visibility tests require the second draw to fail its depth test.
fn record_queries(device: &mut Device, resources: &ComArc<IRenderSurfaceAbi>, kind: GpuQuery, depth: bool) -> ComBox<IRenderViewBlockAbi> {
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
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device
        .begin_view(frame.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: FULL, target: FULL })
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
    assert_eq!([visible, primitives, clears, empty], [0, 1, 2, 3]);
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let block = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    block
}

fn answer(device: &mut Device, work: &ComBox<IGpuSubmissionAbi>, block_index: u32, operation: u32) -> Result<u64, NcStatus> {
    device
        .query_mut::<IRenderCompletionAbi>()
        .unwrap()
        .query_result(work.as_com_ref(), GpuResultIndex { pass_index: 0, block_index, operation })
        .into_result()
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn replay_uses_stream_positions_and_counts_only_user_draws() {
    let _session = native_session();
    let mut native = window_with_budget(RenderBudget { query_count: 8, ..Default::default() });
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
    // Repeat the budget and callback lifetime checks on a window even
    // when this adapter offers no readable offscreen depth format.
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
    let release = std::rc::Rc::new(std::cell::Cell::new(None));
    let stream = ComArc::<IRenderStreamAbi>::new(Repeat {
        release: release.clone(),
        clear: clear_block(device, &target, FULL, 0xff000000),
        test: record(device, &target, kind),
    });
    let submit = |device: &mut Device, invocation, count| {
        if window {
            let pass = GpuPassInfo::window(SIZE, invocation, count, [0.; 4]);
            return device.submit_window_result(pass, stream.as_com_ref(), ComOption::None).into_result().unwrap();
        }
        let mut pass = GpuPassInfo::color(EXTENT, invocation, count, [0.; 4]);
        pass.depth = ComOption::Some(GpuDepthOps {
            load: GpuLoad::Clear,
            store: GpuStore::Discard,
            clear: 1.,
        });
        device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .submit_result(target.as_com_ref(), pass, stream.as_com_ref())
            .into_result()
            .unwrap()
    };
    // Reject the third occurrence before issue, then use the entire budget.
    let excessive = submit(device, 2, 3);
    wait(device, &excessive, NC_E_OUT_OF_RANGE);
    let work = submit(device, 1, 3);
    check_outcome(&work, "repeated visibility queries").unwrap();
    assert_eq!(answer(device, &work, 1, 0), Err(RENDER_E_BUSY));
    wait(device, &work, NC_OK);
    assert_eq!(answer(device, &work, 0, 0), Err(NC_E_OUT_OF_RANGE));
    assert_eq!(answer(device, &work, 1, 0), Ok(1));
    if exact {
        assert_eq!(answer(device, &work, 2, 0), Ok(0));
    }
    for position in 1..=2 {
        for operation in 1..=3 {
            assert_eq!(answer(device, &work, position, operation), Ok(0));
        }
        assert_eq!(answer(device, &work, position, 4), Err(NC_E_OUT_OF_RANGE));
    }
    let retained = submit(device, 2, 1);
    wait(device, &retained, NC_E_OUT_OF_RANGE);
    assert_eq!(answer(device, &work, 1, 0), Ok(1));
    // Admission must retire the receipt released during the provider call.
    release.set(Some(work));
    let new = submit(device, 2, 1);
    wait(device, &new, NC_OK);
    assert_eq!(answer(device, &new, 0, 0), Ok(1));
    assert_eq!(answer(device, &new, 1, 0), Err(NC_E_OUT_OF_RANGE));
    drop((stream, target));
    device.maintain().unwrap();
    assert_eq!(answer(device, &new, 0, 0), Ok(1));
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn window_results_share_completion_with_a_cropped_capture() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let resources = surface.clone();
    let blocks = stream(vec![record(device, &resources, GpuQuery::AnySamplesPassedConservative)]);
    let old = RenderInfo {
        size: SIZE,
        invocation: 1,
        clear: 0xff000000,
        block_count: 1,
    };
    assert_eq!(device.render_window(old, blocks.as_com_ref()).unwrap_err().status, RENDER_E_STATE);
    let pass = GpuPassInfo::window(SIZE, 2, 1, [0.; 4]);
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
    let attachments = attachments(device);
    let prefix = select(device, &attachments, 1);
    let empty = stream(vec![]);
    let mut batch = device.create_batch().into_result().unwrap();
    device
        .add_pass(
            batch.as_com_mut(),
            prefix.as_com_ref(),
            GpuPassInfo::color(EXTENT, 1, 0, [0.; 4]),
            empty.as_com_ref(),
        )
        .into_result()
        .unwrap();
    assert_eq!(device.add_window_pass(batch.as_com_mut(), pass, blocks.as_com_ref(), crop).into_result(), Ok(1));
    let work = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
    drop(blocks);
    wait(device, &work, NC_OK);
    assert_eq!(answer(device, &work, 0, 0), Err(neocogi_com_sdk::NC_E_OUT_OF_RANGE));
    let lookup = |device: &mut Device, operation| {
        device
            .query_mut::<IRenderCompletionAbi>()
            .unwrap()
            .query_result(work.as_com_ref(), GpuResultIndex { pass_index: 1, block_index: 0, operation })
            .into_result()
    };
    assert_eq!(lookup(device, 0), Ok(1));
    assert_eq!(lookup(device, 2), Ok(0));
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
    assert_eq!(lookup(device, 0), Ok(1));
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
    let stream = ComArc::<IRenderStreamAbi>::new(Repeat {
        release: Default::default(),
        clear: clear_block(device, &resources, FULL, 0xff000000),
        test: record(device, &resources, GpuQuery::AnySamplesPassed),
    });
    let issue = |host: &mut Device| {
        host.submit_window_result(GpuPassInfo::window(SIZE, 2, 2, [0.; 4]), stream.as_com_ref(), ComOption::None)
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
    // The first receipt also exhausts the query count. Retire before
    // checking that limit and acquire nothing if observation fails.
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
fn unobserved_query_submission_releases_the_logical_block_before_its_proof() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let block = record(device, &surface, GpuQuery::AnySamplesPassedConservative);
    let snapshot = native.probe.local(device.as_com_mut()).unwrap().snapshot(block.as_com_ref()).unwrap();
    let account = snapshot.account().clone();
    let weak = std::rc::Rc::downgrade(&snapshot);
    let capacity = snapshot.retain_capacity().bytes() as u64;
    let replay = snapshot.replay_bytes() as u64;
    let ranges = account.pending_bytes() - capacity;
    assert!(ranges > 0);
    drop(snapshot);
    let source = stream(vec![block]);
    let pass = GpuPassInfo::window(SIZE, 1, 1, [0.; 4]);
    let mut batch = device.create_batch().into_result().unwrap();
    device
        .add_window_pass(batch.as_com_mut(), pass, source.as_com_ref(), ComOption::None)
        .into_result()
        .unwrap();
    // Every backend can observe completion during frame finish.
    // Withhold that observation while testing the independent block lifetime.
    #[cfg(feature = "vulkan")]
    let pending = {
        use crate::gpu::backends::vulkan::surface_tests::{WindowScope, WINDOW_PROBE};
        let scope = WindowScope::start();
        WINDOW_PROBE.with_borrow_mut(|p| p.as_mut().unwrap().defer_retirement = true);
        scope
    };
    #[cfg(feature = "wgpu")]
    {
        native.probe.local(device.as_com_mut()).unwrap().creation_probe().hold_graphics = true;
    }
    #[cfg(feature = "glow")]
    let pending = crate::gpu::backends::glow::WaitOverride::pending();
    let receipt = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
    assert_eq!(receipt.status().into_result(), Ok(NC_OK.code()));
    let before = account.pending_bytes();
    drop((source, receipt, batch, surface));
    // No maintenance call between final public release and inspection.
    assert!(weak.upgrade().is_none());
    assert_eq!(account.pending_bytes(), before - ranges);
    assert!(account.pending_bytes() >= capacity + replay);
    #[cfg(feature = "vulkan")]
    drop(pending);
    #[cfg(feature = "wgpu")]
    {
        native.probe.local(device.as_com_mut()).unwrap().creation_probe().hold_graphics = false;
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
    assert_eq!(account.pending_bytes(), 0);
}

/// A window can close with native queries, a pending capture and a
/// private upload even while all their public handles remain live.
#[cfg(feature = "wgpu")]
#[test]
#[ignore = "requires an SDL window and a native wgpu adapter"]
fn shutdown_with_unobserved_queries_capture_and_private_copy() {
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
    let first = stream(vec![record_queries(device, &image, kind, false)]);
    let commands = stream(vec![record(device, &surface, kind)]);
    let local = fixture.probe.local(device.as_com_mut()).unwrap();
    let account = local.creation_account();
    local.creation_probe().hold_until_wait = true;
    let bytes = Bytes::source(vec![1; 5]);
    let buffer = device
        .create_buffer(
            GpuBufferDesc {
                byte_len: 5,
                usage: GpuBufferUsage::VERTEX,
                memory: GpuMemory::Device,
            },
            ComOption::Some(bytes.as_com_ref()),
        )
        .into_result()
        .unwrap();
    // Each pass allocates and schedules its own query pool. Submit both
    // and the window capture together, then close without a public wait.
    let mut batch = device.create_batch().into_result().unwrap();
    let pass = GpuPassInfo::color(EXTENT, 1, 1, [0.; 4]);
    device
        .add_pass(batch.as_com_mut(), image.as_com_ref(), pass, first.as_com_ref())
        .into_result()
        .unwrap();
    device
        .add_window_pass(batch.as_com_mut(), GpuPassInfo::window(SIZE, 2, 1, [0.; 4]), commands.as_com_ref(), capture)
        .into_result()
        .unwrap();
    let receipt = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
    assert_eq!(receipt.status().into_result(), Ok(NC_OK.code()));
    let creation = fixture.probe.local(device.as_com_mut()).unwrap().creation_probe();
    assert_eq!((creation.submissions, creation.waits), (1, 0));
    assert!(account.linear_bytes() >= 21 && account.pending_bytes() > 0);
    let probe = fixture.probe.clone();
    drop(fixture);
    assert!(!probe.is_alive() && !probe.native_alive());
    assert_eq!((account.pending_bytes(), account.linear_bytes(), account.live_bytes()), (0, 0, 0));
    drop((receipt, batch, surface, commands, image, first, colors, buffer));
}
