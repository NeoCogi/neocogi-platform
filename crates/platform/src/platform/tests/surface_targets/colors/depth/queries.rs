//! Exercise results through real render passes and completion receipts.
use super::*;
use neocogi_com_sdk::{NC_E_DROPPED, NC_E_OUT_OF_RANGE};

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

fn record(device: &mut Device, resources: &ComArc<IRenderResourcesAbi>, kind: GpuQuery) -> ComBox<IRenderViewBlockAbi> {
    let source = Bytes::source(SOURCE.to_vec());
    let mut shader = |stage, entry: &[u8]| {
        device
            .create_shader(resources.as_com_ref(), stage, source.as_com_ref(), NcCopyFromBufferOffset::new(0, entry))
            .unwrap()
    };
    let vs = shader(GpuShaderStage::Vertex, b"vs");
    let fs = shader(GpuShaderStage::Fragment, b"test");
    let mut desc = PipelineDesc::default();
    desc.state.depth.compare = GpuCompare::Less;
    let pipeline = device
        .create_pipeline(resources.as_com_ref(), desc.source().unwrap().as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: FULL, target: FULL }, resources.as_com_ref())
        .into_result()
        .unwrap();
    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let visible = device.begin_query(view.as_com_mut(), kind).into_result().unwrap();
    let primitives = device.begin_query(view.as_com_mut(), GpuQuery::PrimitivesWritten).into_result().unwrap();
    device.push_clip(view.as_com_mut(), FULL).into_result().unwrap();
    device.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    device.pop(view.as_com_mut()).into_result().unwrap();
    // This clear may be a fullscreen triangle. The second draw always fails.
    device.clear_depth(view.as_com_mut(), 0.25).into_result().unwrap();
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

fn owner(device: &mut Device, surface: &Surface) -> ComBox<IRenderResourceGroupAbi> {
    device
        .create_group(
            RenderGroupLimits { query_count: 8, ..Default::default() },
            surface.as_com_ref(),
            RenderGroupPermissions {
                allow_queries: true,
                clear_depth: true,
                read_depth: true,
                ..color_permissions()
            },
        )
        .into_result()
        .unwrap()
}

fn answer(device: &mut Device, work: &ComBox<IGpuSubmissionAbi>, block_index: u32, operation: u32) -> Result<u64, NcStatus> {
    device
        .query_mut::<IRenderCompletionAbi>()
        .unwrap()
        .query_result(work.as_com_ref(), GpuResultIndex { block_index, operation })
        .into_result()
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn replay_uses_stream_positions_and_counts_only_user_draws() {
    let _session = native_session();
    let mut native = window();
    let mut device = &mut native.window.device;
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
    replay(&mut device, &framebuffer, kind, true);
    let Some(depth) = depth else { return };
    let depth = device.query_mut::<IRenderTargetsAbi>().unwrap().create_attachment(depth).into_result().unwrap();
    let color = device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .create_attachment(GpuAttachmentDesc::color(EXTENT))
        .into_result()
        .unwrap();
    let target = select_depth(&mut device, &depth, Some(&color));
    replay(&mut device, &target, kind, false);
}

fn replay(device: &mut Device, target: &Surface, kind: GpuQuery, window: bool) {
    let exact = kind == GpuQuery::AnySamplesPassed;
    let mut group = owner(device, target);
    let resources = group.resources().into_result().unwrap();
    let release = std::rc::Rc::new(std::cell::Cell::new(None));
    let stream = ComArc::<IRenderStreamAbi>::new(Repeat {
        release: release.clone(),
        clear: clear_block(device, &resources, FULL, 0xff000000),
        test: record(device, &resources, kind),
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
    group.close().into_result().unwrap();
    assert_eq!(answer(device, &new, 0, 0), Err(NC_E_DROPPED));
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn window_results_share_completion_with_a_cropped_capture() {
    let _session = native_session();
    let mut native = window();
    let mut device = &mut native.window.device;
    let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let group = owner(&mut device, &surface);
    let resources = group.resources().into_result().unwrap();
    let blocks = stream(vec![record(&mut device, &resources, GpuQuery::AnySamplesPassedConservative)]);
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
    let work = device.submit_window_result(pass, blocks.as_com_ref(), crop).into_result().unwrap();
    drop(blocks);
    wait(&mut device, &work, NC_OK);
    assert_eq!(answer(&mut device, &work, 0, 0), Ok(1));
    assert_eq!(answer(&mut device, &work, 0, 2), Ok(0));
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
    assert_eq!(answer(&mut device, &work, 0, 0), Ok(1));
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
    let mut device = &mut native.window.device;
    let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let group = owner(&mut device, &surface);
    let resources = group.resources().into_result().unwrap();
    let stream = ComArc::<IRenderStreamAbi>::new(Repeat {
        release: Default::default(),
        clear: clear_block(&mut device, &resources, FULL, 0xff000000),
        test: record(&mut device, &resources, GpuQuery::AnySamplesPassed),
    });
    let issue = |host: &mut Device| {
        host.submit_window_result(GpuPassInfo::window(SIZE, 2, 2, [0.; 4]), stream.as_com_ref(), ComOption::None)
            .into_result()
            .unwrap()
    };
    WINDOW_PROBE.with_borrow_mut(|p| p.as_mut().unwrap().defer_retirement = true);
    let first = issue(&mut device);
    wait(&mut device, &first, NC_OK);
    WINDOW_PROBE.with_borrow_mut(|p| {
        let p = p.as_mut().unwrap();
        p.defer_retirement = false;
        p.retirement_pending = true;
    });
    // The first receipt also exhausts the query count. Retire before
    // checking that limit and acquire nothing if observation fails.
    let failed = issue(&mut device);
    wait(&mut device, &failed, RENDER_E_BACKEND);
    WINDOW_PROBE.with_borrow(|p| {
        let p = p.as_ref().unwrap();
        assert_eq!((p.acquires, p.retirement_errors), (1, 1));
    });
    drop(first);
    let next = issue(&mut device);
    wait(&mut device, &next, NC_OK);
}
