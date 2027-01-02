//! Actual COM submission across a real SDL Vulkan surface and two advertised formats.
use super::*;
use crate::gpu::{
    backends::vulkan::surface_tests::{NATIVE_SESSION, WINDOW_PROBE, WindowScope},
    testing::sampled,
};
use neocogi_com_sdk::{ComResult, ComBox};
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
    let mut native = object.sdl().window.clone();
    let events = object.sdl().host.clone();
    // SAFETY: this fixture called the built-in constructor in this binary.
    let probe = unsafe { testing::NativeProbe::observe(&mut object.device) };
    let device = &mut object.device;
    let drawable = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let window = device.extent(drawable.as_com_ref()).into_result().unwrap();
    let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let resources = surface.clone();
    let record = |device: &mut IRenderDeviceWrapper, size: Size| {
        let root = Rect {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
        };
        sampled::block(device, &resources, root, Size { width: 1, height: 1 }, &[255; 4])
    };
    let old = window.size().into_result().unwrap();
    let mut previous = record(device, old);
    let queries_before = WINDOW_PROBE.with_borrow(|slot| slot.as_ref().unwrap().capability_queries);
    device.render_window(previous.as_com_mut(), 0xff111111).unwrap();
    let (mut acquires, format) = WINDOW_PROBE.with_borrow(|slot| {
        let probe = slot.as_ref().unwrap();
        assert_eq!(probe.capability_queries - queries_before, 2, "extent synchronization and swapchain preparation");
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
    let mut resizing = record(device, old);
    native.set_size(80, 64).unwrap();
    let stale = device.render_window(resizing.as_com_mut(), 0xff111111).unwrap_err();
    let current = window.size().into_result().unwrap();
    assert_ne!(old, current);
    assert_eq!(device.surface_size(surface.as_com_ref()).into_result().unwrap(), current);
    assert_eq!(stale.status, RENDER_E_WINDOW_RETRY);
    WINDOW_PROBE.with_borrow_mut(|slot| {
        let probe = slot.as_mut().unwrap();
        assert_eq!(probe.acquires, acquires);
        assert!(probe.formats.as_slice() == [format]);
        probe.exclude_format = Some(format);
    });

    let submit = |device: &mut IRenderDeviceWrapper, size| {
        let mut pass = record(device, size);
        device.render_window(pass.as_com_mut(), 0xff111111)
    };
    submit(device, current).unwrap();
    WINDOW_PROBE.with_borrow_mut(|slot| {
        let probe = slot.as_mut().unwrap();
        acquires += 1;
        assert_eq!(probe.acquires, acquires);
        assert_eq!(probe.formats.len(), 2);
        assert_ne!(probe.formats[1].as_raw(), format.as_raw());
        probe.reject_present = true;
    });

    assert_ne!(presentation(device), first_format);

    let rejected = submit(device, current).unwrap_err();
    assert_eq!(rejected.status, RENDER_E_BACKEND);
    assert!(rejected.message.contains("Vulkan presentation rejected an out-of-date swapchain"));
    WINDOW_PROBE.with_borrow(|slot| assert_eq!(slot.as_ref().unwrap().formats.len(), 3));
    let current = window.size().into_result().unwrap();
    // Finish through both slots, including the one used by the rejected call.
    for _ in 0..2 {
        submit(device, current).unwrap();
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
    let retired = submit(device, current).unwrap_err();
    assert_eq!(retired.status, RENDER_E_BACKEND);
    assert!(
        retired
            .message
            .contains("Vulkan presentation rejected an out-of-date swapchain after submission")
    );
    WINDOW_PROBE.with_borrow(|slot| assert_eq!(slot.as_ref().unwrap().retirement_errors, 1));
    submit(device, current).unwrap();

    let acquires = WINDOW_PROBE.with_borrow_mut(|slot| {
        let probe = slot.as_mut().unwrap();
        probe.reject_acquire = true;
        probe.acquires
    });
    let rejected = submit(device, current).unwrap_err();
    assert_eq!(rejected.status, RENDER_E_WINDOW_RETRY);
    assert!(rejected.message.contains("Vulkan swapchain changed during frame acquisition"));
    WINDOW_PROBE.with_borrow(|slot| assert_eq!(slot.as_ref().unwrap().acquires, acquires));
    submit(device, current).unwrap();

    WINDOW_PROBE.with_borrow_mut(|slot| {
        let probe = slot.as_mut().unwrap();
        probe.fail_submit = true;
        probe.fail_retirement = true;
    });
    let terminal = submit(device, current).unwrap_err();
    assert_eq!(terminal.status, RENDER_E_BACKEND);
    assert!(terminal.message.contains("queue_submit") && terminal.message.contains("ERROR_OUT_OF_DEVICE_MEMORY"));
    let mut later = device.begin_pass(drawable.as_com_ref(), current).into_result().unwrap();
    let failure = device.render_window(later.as_com_mut(), 0xff111111).unwrap_err();
    assert_eq!(failure.status, RENDER_E_BACKEND);
    assert!(failure.message.contains("unavailable"));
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

/// A slot owns its issued graphics until retirement even after pass release.
#[test]
#[ignore = "requires an SDL native display and Vulkan surface"]
fn synchronous_window_replay_follows_its_slot_after_public_drop() {
    let _native = NATIVE_SESSION.lock().unwrap_or_else(|e| e.into_inner());
    let _scope = WindowScope::start();
    let mut object = PlatformObject::new().window("Synchronous replay", Size { width: 64, height: 64 }).unwrap();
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
    let submit = |device: &mut IRenderDeviceWrapper| {
        let mut pass = sampled::block(device, &surface, root, Size { width: 1, height: 1 }, &[255; 4]);
        device.render_window(pass.as_com_mut(), 0xff111111).unwrap();
    };
    WINDOW_PROBE.with_borrow_mut(|slot| slot.as_mut().unwrap().defer_retirement = true);
    for _ in 0..2 {
        submit(device);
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
    submit(device);

    WINDOW_PROBE.with_borrow_mut(|slot| slot.as_mut().unwrap().defer_retirement = true);
    submit(device);
    drop(surface);
    device.maintain().unwrap();

    drop(object);
}
