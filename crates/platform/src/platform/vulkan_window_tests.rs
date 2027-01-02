//! Actual COM submission across a real SDL Vulkan surface and two advertised formats.
use super::*;
use crate::gpu::{
    backends::vulkan::surface_tests::{NATIVE_SESSION, WINDOW_PROBE, WindowScope},
    testing::sampled,
};
use neocogi_com_sdk::{ComResult, ComBox, ComRef};
use sdl2::{
    event::{Event, WindowEvent},
    keyboard::{Keycode, Mod},
};

#[com_object(persist = false, interfaces(IInputSink))]
/// Captures normal native COM sink delivery after injecting a lost surface.
struct InputSink {
    /// Each delivery copies its input and releases this short observation borrow.
    events: Rc<RefCell<Vec<UiInput>>>,
}

impl IInputSink for InputSink {
    /// The queued key and focus transitions carry no text.
    fn input(&self, event: UiInput, text: NcCopyFromBufferOffset<'_, u8>) -> ComResult<(), NcStatus> {
        assert!(text.as_slice().is_empty());
        self.events.borrow_mut().push(event);
        ComResult::Ok(())
    }
}

/// A terminal drawable failure does not consume later non-positional events.
fn check_surface_loss_input(host: &NativeHost, window_id: u32, window: &ComBox<IPlatformWindowAbi>) {
    assert_eq!(window.size(), ComResult::Err(RENDER_E_BACKEND));

    let event = |win_event| Event::Window { timestamp: 0, window_id, win_event };
    {
        let mut queues = host.queues.borrow_mut();
        let queue = queues.get_mut(&window_id).unwrap();
        *queue = Default::default();
        for event in [
            Event::MouseMotion {
                timestamp: 0,
                window_id,
                which: 0,
                mousestate: sdl2::mouse::MouseState::from_sdl_state(0),
                x: 2,
                y: 2,
                xrel: 1,
                yrel: 1,
            },
            event(WindowEvent::FocusLost),
            Event::KeyDown {
                timestamp: 0,
                window_id,
                keycode: Some(Keycode::Escape),
                scancode: None,
                keymod: Mod::NOMOD,
                repeat: false,
            },
            event(WindowEvent::Close),
        ] {
            queue.push(event);
        }
    }
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = ComArc::<IInputSinkAbi>::new(InputSink { events: events.clone() });
    assert_eq!(window.poll(sink.as_com_ref()), ComResult::Err(RENDER_E_BACKEND));
    assert!(events.borrow().is_empty());
    assert_eq!(window.poll(sink.as_com_ref()), ComResult::Ok(PollStatus::Event));
    assert_eq!(window.poll(sink.as_com_ref()), ComResult::Ok(PollStatus::Event));
    assert_eq!(window.poll(sink.as_com_ref()), ComResult::Ok(PollStatus::Close));
    assert!(matches!(
        events.borrow().as_slice(),
        [UiInput::Cancel, UiInput::Key(KeyStroke { key: KeyCode::Escape, .. })]
    ));
}

/// Resize the actual SDL window from a stream callback and query it through COM.
struct Resize {
    /// SDL needs mutable window access for this test's native resize.
    native: RefCell<sdl2::video::Window>,
    /// Invokes the normal size query while renderer state is detached.
    window: ComArc<IRenderExtentAbi>,
    /// Retains the reentrant observation outside the callback.
    observed: Cell<Option<Size>>,
}

#[com_object(persist = false, interfaces(IRenderStream))]
/// Retains a real draw block while optionally changing the window in its callback.
struct Stream {
    /// Sealed COM block includes shader, texture and draw commands.
    block: ComBox<IRenderViewBlockAbi>,
    /// Only the stale-size regression resizes from inside this callback.
    resize: Option<Rc<Resize>>,
}

impl IRenderStream for Stream {
    /// Reentrant metadata observation happens before returning a valid block.
    fn view(&self, _: u64, index: u32) -> ComResult<ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        ComResult::from_fn(|| {
            assert!(index < 2);
            if let Some(resize) = &self.resize {
                resize.native.borrow_mut().set_size(80, 64).unwrap();
                resize.observed.set(Some(resize.window.size().into_result()?));
            }
            Ok(self.block.as_com_ref())
        })
    }
}

/// Verifies final size admission, preparation for the selected generation and the
/// different recovery rules before acquisition and after queue submission.
#[test]
#[ignore = "requires an SDL native display and Vulkan surface with two advertised color formats"]
fn vulkan_com_window_prepares_the_selected_generation_and_retries_only_before_issue() {
    let _native = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let _scope = WindowScope::start();
    let mut object = PlatformObject::new()
        .window("Vulkan COM presentation generations", Size { width: 64, height: 64 })
        .unwrap();
    let native = object.sdl().window.clone();
    let events = object.sdl().host.clone();
    // SAFETY: this fixture called the built-in constructor in this binary.
    let probe = unsafe { testing::NativeProbe::observe(&mut object.device) };
    let device = &mut object.device;
    let drawable = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let window = device.extent(drawable.as_com_ref()).into_result().unwrap();
    let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let resources = surface.clone();
    let make_stream = |device: &mut IRenderDeviceWrapper, size: Size, resize| {
        let root = Rect {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
        };
        let block = sampled::block(device, &resources, root, Size { width: 1, height: 1 }, &[255; 4]);
        ComArc::<IRenderStreamAbi>::new(Stream { block, resize })
    };
    let old = window.size().into_result().unwrap();
    let previous = make_stream(device, old, None);
    let info = RenderInfo {
        size: old,
        clear: 0xff111111,
        invocation: 1,
        block_count: 1,
    };
    let queries_before = WINDOW_PROBE.with_borrow(|slot| slot.as_ref().unwrap().capability_queries);
    device.render_window(drawable.as_com_ref(), info, RenderBlocks::Stream(previous.as_com_ref())).unwrap();
    let (mut acquires, format) = WINDOW_PROBE.with_borrow(|slot| {
        let probe = slot.as_ref().unwrap();
        assert_eq!(probe.capability_queries - queries_before, 2, "COM observes before and after callbacks");
        (probe.acquires, *probe.formats.last().unwrap())
    });

    let presentation = |device: &mut ComBox<IRenderDeviceAbi>| {
        use crate::render::abi::IRenderTargetsAbi;
        let mut targets = device.query_mut::<IRenderTargetsAbi>().unwrap();
        let info = targets.target_info(surface.as_com_ref()).into_result().unwrap();
        let neocogi_com_sdk::ComOption::Some(format) = info.presentation else {
            panic!("missing presentation format")
        };
        format
    };
    let first_format = presentation(device);
    let resize = Rc::new(Resize {
        native: RefCell::new(native.clone()),
        window: window.clone(),
        observed: Cell::new(None),
    });
    let resizing = make_stream(device, old, Some(resize.clone()));
    let stale = device.render_window(drawable.as_com_ref(), RenderInfo { invocation: 2, ..info }, RenderBlocks::Stream(resizing.as_com_ref())).unwrap_err();
    let current = window.size().into_result().unwrap();
    assert_ne!(old, current);
    assert_eq!(device.surface_size(surface.as_com_ref()).into_result().unwrap(), current);
    assert_eq!(resize.observed.get(), Some(current));
    assert_eq!(stale.status, RENDER_E_WINDOW_RETRY);
    WINDOW_PROBE.with_borrow_mut(|slot| {
        let probe = slot.as_mut().unwrap();
        assert_eq!(probe.acquires, acquires);
        assert!(probe.formats.as_slice() == [format]);
        probe.exclude_format = Some(format);
    });

    let next = make_stream(device, current, None);
    let info = RenderInfo { size: current, invocation: 3, ..info };
    device.render_window(drawable.as_com_ref(), info, RenderBlocks::Stream(next.as_com_ref())).unwrap();
    WINDOW_PROBE.with_borrow_mut(|slot| {
        let probe = slot.as_mut().unwrap();
        acquires += 1;
        assert_eq!(probe.acquires, acquires);
        assert_eq!(probe.formats.len(), 2);
        assert_ne!(probe.formats[1].as_raw(), format.as_raw());
        probe.reject_present = true;
    });

    assert_ne!(presentation(device), first_format);

    let rejected = device.render_window(drawable.as_com_ref(), RenderInfo { invocation: 4, ..info }, RenderBlocks::Stream(next.as_com_ref())).unwrap_err();
    assert_eq!(rejected.status, RENDER_E_BACKEND);
    assert!(rejected.message.contains("Vulkan presentation rejected an out-of-date swapchain"));
    WINDOW_PROBE.with_borrow(|slot| assert_eq!(slot.as_ref().unwrap().formats.len(), 3));
    let current = window.size().into_result().unwrap();
    let retry = make_stream(device, current, None);
    // Finish through both slots, including the one used by the rejected call.
    for invocation in [5, 6] {
        device
            .render_window(drawable.as_com_ref(), RenderInfo { size: current, invocation, ..info }, RenderBlocks::Stream(retry.as_com_ref()))
            .unwrap();
    }
    WINDOW_PROBE.with_borrow(|slot| {
        let probe = slot.as_ref().unwrap();
        assert_eq!(probe.formats.len(), 3);
        assert_eq!(probe.acquires, acquires + 3);
    });
    assert!(rejected.message.contains("Vulkan presentation rejected an out-of-date swapchain"));
    WINDOW_PROBE.with_borrow_mut(|slot| {
        let probe = slot.as_mut().unwrap();
        probe.reject_present = true;
        probe.fail_retirement = true;
    });
    let retired = device
        .render_window(drawable.as_com_ref(), RenderInfo { size: current, invocation: 7, ..info }, RenderBlocks::Stream(retry.as_com_ref()))
        .unwrap_err();
    assert_eq!(retired.status, RENDER_E_BACKEND);
    assert!(
        retired
            .message
            .contains("Vulkan presentation rejected an out-of-date swapchain after submission")
    );
    WINDOW_PROBE.with_borrow(|slot| assert_eq!(slot.as_ref().unwrap().retirement_errors, 1));
    device
        .render_window(drawable.as_com_ref(), RenderInfo { size: current, invocation: 8, ..info }, RenderBlocks::Stream(retry.as_com_ref()))
        .unwrap();

    let acquires = WINDOW_PROBE.with_borrow_mut(|slot| {
        let probe = slot.as_mut().unwrap();
        probe.reject_acquire = true;
        probe.acquires
    });
    let rejected = device
        .render_window(drawable.as_com_ref(), RenderInfo { size: current, invocation: 9, ..info }, RenderBlocks::Stream(retry.as_com_ref()))
        .unwrap_err();
    assert_eq!(rejected.status, RENDER_E_WINDOW_RETRY);
    assert!(rejected.message.contains("Vulkan swapchain changed during frame acquisition"));
    WINDOW_PROBE.with_borrow(|slot| assert_eq!(slot.as_ref().unwrap().acquires, acquires));
    device
        .render_window(drawable.as_com_ref(), RenderInfo { size: current, invocation: 10, ..info }, RenderBlocks::Stream(retry.as_com_ref()))
        .unwrap();

    WINDOW_PROBE.with_borrow_mut(|slot| {
        let probe = slot.as_mut().unwrap();
        probe.fail_submit = true;
        probe.fail_retirement = true;
    });
    let terminal = device
        .render_window(drawable.as_com_ref(), RenderInfo { size: current, invocation: 11, ..info }, RenderBlocks::Stream(retry.as_com_ref()))
        .unwrap_err();
    assert_eq!(terminal.status, RENDER_E_BACKEND);
    assert!(terminal.message.contains("queue_submit") && terminal.message.contains("ERROR_OUT_OF_DEVICE_MEMORY"));
    let later = device
        .render_window(drawable.as_com_ref(), RenderInfo { size: current, invocation: 12, ..info }, RenderBlocks::Stream(retry.as_com_ref()))
        .unwrap_err();
    assert_eq!(later.status, RENDER_E_BACKEND);
    assert!(later.message.contains("unavailable"));
    WINDOW_PROBE.with_borrow(|slot| {
        let probe = slot.as_ref().unwrap();
        assert_eq!(probe.acquires, acquires + 2);
        assert_eq!(probe.retirement_errors, 2);
    });
    // Repeated rejection on an unavailable executor must never fill the
    // 64 completion reports or trigger a second native marker attempt.
    {
        use crate::render::abi::{IRenderCompletionAbi, RENDER_E_OWNER};
        let mut completion = device.query_mut::<IRenderCompletionAbi>().unwrap();
        for _ in 0..65 {
            let work = completion.fence_result().into_result().unwrap();
            assert!(!work.accepted().into_result().unwrap());
            assert_eq!(work.status().into_result(), Ok(RENDER_E_BACKEND.code()));
            assert_eq!(completion.poll(work.as_com_ref()).into_result(), Err(RENDER_E_OWNER));
        }
    }
    probe.local(device.as_com_mut()).unwrap().inject_surface_loss();
    let mut host = object.publish().unwrap();
    let window = host.take_initial_window().into_result().unwrap();
    check_surface_loss_input(&events, native.id(), &window);
}

/// Releasing the public stream cannot invalidate work held by an occupied slot.
#[test]
#[ignore = "requires an SDL native display and Vulkan surface"]
fn synchronous_window_replay_follows_its_slot_after_public_drop() {
    let _native = NATIVE_SESSION.lock().unwrap_or_else(|e| e.into_inner());
    let _scope = WindowScope::start();
    let mut object = PlatformObject::new().window("Synchronous replay", Size { width: 64, height: 64 }).unwrap();
    // SAFETY: The device came from this binary's own constructor.
    let probe = unsafe { testing::NativeProbe::observe(&mut object.device) };
    let device = &mut object.device;
    let drawable = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let size = device.synchronize_size(drawable.as_com_ref()).into_result().unwrap();
    let root = Rect {
        x: 0,
        y: 0,
        width: size.width,
        height: size.height,
    };
    let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let block = sampled::block(device, &surface, root, Size { width: 1, height: 1 }, &[255; 4]);
    let snapshot = probe.local(device.as_com_mut()).unwrap().snapshot(block.as_com_ref()).unwrap();

    drop(snapshot);
    let stream = ComArc::<IRenderStreamAbi>::new(Stream { block, resize: None });
    WINDOW_PROBE.with_borrow_mut(|slot| slot.as_mut().unwrap().defer_retirement = true);
    for invocation in 1..=2 {
        device
            .render_window(
                drawable.as_com_ref(),
                RenderInfo {
                    size,
                    clear: 0xff111111,
                    invocation,
                    block_count: 2,
                },
                RenderBlocks::Stream(stream.as_com_ref()),
            )
            .unwrap();
    }
    // Wait behind both graphics submissions without letting the executor
    // retire either slot. Its next call must observe completion before
    // reserving references and replay, without an application maintenance call.
    {
        use crate::render::abi::{IRenderCompletionAbi, GpuCompletion};
        let mut completion = device.query_mut::<IRenderCompletionAbi>().unwrap();
        let marker = completion.fence_result().into_result().unwrap();
        assert_eq!(completion.wait(marker.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
    }

    WINDOW_PROBE.with_borrow_mut(|slot| slot.as_mut().unwrap().defer_retirement = false);
    device
        .render_window(
            drawable.as_com_ref(),
            RenderInfo {
                size,
                clear: 0xff111111,
                invocation: 3,
                block_count: 2,
            },
            RenderBlocks::Stream(stream.as_com_ref()),
        )
        .unwrap();

    WINDOW_PROBE.with_borrow_mut(|slot| slot.as_mut().unwrap().defer_retirement = true);
    device
        .render_window(
            drawable.as_com_ref(),
            RenderInfo {
                size,
                clear: 0xff111111,
                invocation: 4,
                block_count: 2,
            },
            RenderBlocks::Stream(stream.as_com_ref()),
        )
        .unwrap();
    drop((stream, surface));
    device.maintain().unwrap();

    drop(object);
}
