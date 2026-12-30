//! Last-owner deletion during recording and completion, through the public ABI.
use super::*;

/// Frame expiry outranks a newly stale binding. A failed nested selection
/// while dropping the recording instead makes the device loss observable.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn draw_checks_frame_and_health_after_the_final_destructor() {
    let _session = native_session();
    for fail in [false, true] {
        let (mut device, probe, counts) = fixture();
        let owner = surface(&mut device);
        let pipeline = crate::gpu::testing::sampled::tint_pipeline(&mut device, &owner);
        let desc = GpuBufferDesc { byte_len: 4, usage: GpuBufferUsage::VERTEX, memory: GpuMemory::Upload };
        let old = device.create_buffer(desc, neocogi_com_sdk::ComOption::None).into_result().unwrap();
        let (frame, mut view) = charged_view(&mut device, &owner, Some(pipeline.as_com_ref()));
        drop(old);
        // Select for the draw, then delete the old buffer. The abandoned
        // recording owns the final reference to the drawn uniform.
        let weak = Rc::downgrade(&counts);
        counts.select.arm(2, move || {
            drop(frame);
            next_selection(&weak.upgrade().unwrap(), fail);
        });
        let result = device.draw(view.as_com_mut(), 3, 1, 0);
        assert_eq!(result, ComResult::Err(if fail { RENDER_E_BACKEND } else { NC_E_DROPPED }));
        assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_publications().0, 0);
        check_retirement(&mut device, &counts, fail);
    }
}

/// A narrow block drain can lose the device even on a CPU-only command.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn begin_and_clear_check_health_after_reclaiming_an_old_block() {
    let _session = native_session();
    for begin in [false, true] {
        for fail in [false, true] {
            let (mut device, probe, counts) = fixture();
            let owner = surface(&mut device);
            let old = crate::gpu::testing::sampled::uniform_update_block(&mut device, &owner);
            device.maintain().unwrap();
            let mut frame = device.begin_frame().into_result().unwrap();
            let root = RenderViewRoot { local: ROOT, target: ROOT };
            let mut view = (!begin).then(|| device.begin_view(frame.as_com_mut(), owner.as_com_ref(), root).into_result().unwrap());
            drop(old);
            next_selection(&counts, fail);
            let error = if let Some(view) = &mut view {
                device.clear_color(view.as_com_mut(), INFO.clear).into_result().err()
            } else {
                device.begin_view(frame.as_com_mut(), owner.as_com_ref(), root).into_result().err()
            };
            assert_eq!(error, fail.then_some(RENDER_E_BACKEND));
            if fail {
                assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_publications().0, 0);
            }
            drop(frame);
            check_retirement(&mut device, &counts, fail);
        }
    }
}

/// A fence result belongs to the accepted submission. Settling a frame
/// abandoned by the provider must neither delay refunds nor reissue work.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn completion_settles_recording_and_preserves_the_queue_result() {
    let _session = native_session();
    for mode in ["poll", "wait", "server"] {
        for fail in [false, true] {
            let (mut device, probe, counts) = fixture();
            let owner = surface(&mut device);
            let fence = device.query_mut::<IRenderCompletionAbi>().unwrap().fence_result().into_result().unwrap();
            let (frame, _view) = charged_view(&mut device, &owner, None);
            assert!(probe.local(device.as_com_mut()).unwrap().audit_publications().0 > 0);
            let weak = Rc::downgrade(&counts);
            counts.select.arm(1, move || {
                drop(frame);
                weak.upgrade().unwrap().fail_select.set(fail);
            });
            let work = fence.as_com_ref();
            {
                let mut queue = device.query_mut::<IRenderCompletionAbi>().unwrap();
                if mode == "server" {
                    assert_eq!(queue.wait_gpu(work).into_result().err(), fail.then_some(RENDER_E_BACKEND));
                } else {
                    let result = if mode == "poll" { queue.poll(work) } else { queue.wait(work, 5_000_000_000) };
                    let observed = result.into_result().unwrap();
                    if fail {
                        assert_eq!(observed, GpuCompletion::Failed);
                    } else if mode == "wait" {
                        assert_eq!(observed, GpuCompletion::Complete);
                    } else {
                        assert!(matches!(observed, GpuCompletion::Pending | GpuCompletion::Complete));
                    }
                }
            }
            assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_publications().0, 0);
            let mut queue = device.query_mut::<IRenderCompletionAbi>().unwrap();
            let expected = if fail { GpuCompletion::Failed } else { GpuCompletion::Complete };
            assert_eq!(queue.wait(work, 5_000_000_000).into_result(), Ok(expected));
            assert_eq!(queue.poll(work).into_result(), Ok(expected));
            assert_eq!(counts.select.remaining.get(), 0);
        }
    }
}

/// An operation can implicitly retire a previously abandoned recording.
/// Do not publish an owner or mutate the extent if that loses the context.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn entry_checks_loss_while_retiring_abandoned_commands() {
    let _session = native_session();
    for op in ["frame", "sync", "size", "resize", "image"] {
        for fail in [false, true] {
            let (mut device, probe, counts) = fixture();
            let owner = surface(&mut device);
            let image = device.create_surface(RenderSurfaceDesc::Image(SIZE)).into_result().unwrap();
            let empty: ComArc<IRenderStreamAbi> = ComArc::new(Empty);
            device.query_mut::<IRenderHostAbi>().unwrap().render_image(image.as_com_ref(), INFO, empty.as_com_ref()).unwrap();
            let pipeline = crate::gpu::testing::sampled::tint_pipeline(&mut device, &owner);
            let (frame, _view) = charged_view(&mut device, &owner, Some(pipeline.as_com_ref()));
            drop(frame);
            next_selection(&counts, fail);
            let resized = Size { width: 12, height: 12 };
            let error = match op {
                "sync" => device.synchronize_size().into_result().err(),
                "frame" => device.begin_frame().into_result().err(),
                "size" => device.query_mut::<IRenderHostAbi>().unwrap().surface_size(image.as_com_ref()).into_result().err(),
                "resize" => device.query_mut::<IRenderHostAbi>().unwrap().resize(image.as_com_ref(), resized).into_result().err(),
                "image" => device.query_mut::<IRenderHostAbi>().unwrap().completed_image(image.as_com_ref()).into_result().err(),
                _ => unreachable!(),
            };
            assert_eq!(error, fail.then_some(RENDER_E_BACKEND), "{op}");
            assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_publications().0, 0);
            let info = device.query_mut::<IRenderTargetsAbi>().unwrap().target_info(image.as_com_ref()).into_result().unwrap();
            assert_eq!(info.size, if op == "resize" && !fail { resized } else { SIZE });
            check_retirement(&mut device, &counts, fail);
        }
    }
}

/// A visible capture records both commands. At the second growth the
/// one-command prefix coexists with the new two-command allocation. A
/// builder released in selection must return the missing byte in time.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn feedback_and_raster_charge_both_attempts_and_reuse_released_quota() {
    let _session = native_session();
    for release in [false, true] {
        let (mut device, probe, counts) = fixture();
        let owner = surface(&mut device);
        let pipeline = crate::gpu::testing::feedback::pipeline(&mut device, &owner, GpuFeedbackMode::Interleaved, false);
        let sample = block(&mut device, &owner, ROOT);
        let snapshot = probe.local(device.as_com_mut()).unwrap().snapshot(sample.as_com_ref()).unwrap();
        let account = snapshot.account().clone();
        let peak = 3 * std::mem::size_of_val(&snapshot.commands()[0]) as u64;
        drop((snapshot, sample));
        device.maintain().unwrap();

        let mut builder = device.create_batch().into_result().unwrap();
        let empty: ComArc<IRenderStreamAbi> = ComArc::new(Empty);
        device.add_window_pass(builder.as_com_mut(), GpuPassInfo::window(SIZE, 1, 0, [0.; 4]), empty.as_com_ref(), neocogi_com_sdk::ComOption::None).into_result().unwrap();
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), owner.as_com_ref(), RenderViewRoot { local: ROOT, target: ROOT }).into_result().unwrap();
        device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        device.begin_transform_feedback(view.as_com_mut(), GpuFeedbackPrimitive::Triangles, NcCopyFromBufferOffset::new(0, &[144])).into_result().unwrap();
        let _pressure = account.pending((account.limits.pending_bytes - account.pending_bytes() - (peak - 1)) as usize).unwrap();
        let mut live = Some(builder);
        let abandoned = if release { live.take() } else { None };
        counts.select.arm(1, move || drop(abandoned));
        let result = device.draw(view.as_com_mut(), 3, 2, 0).into_result();
        assert_eq!(counts.select.remaining.get(), 0);
        assert_eq!(probe.local(device.as_com_mut()).unwrap().audit_attempts(), (2, 12));
        assert_eq!(result, if release { Ok(()) } else { Err(neocogi_com_sdk::NC_E_OUT_OF_RANGE) });
        device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    }
}
