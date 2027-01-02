//! A full window releases input and graphics together. Clipboard capabilities may survive.
use neocogi_com_sdk::ComResult;
use super::*;

#[com_object(persist = false, interfaces(IInputSink))]
/// Records only copied text commits, ignoring construction/focus transitions.
struct TextSink {
    /// The synchronous input receiver and assertion share no window ownership.
    text: Rc<RefCell<Vec<String>>>,
}
impl IInputSink for TextSink {
    fn input(&self, event: UiInput, text: NcCopyFromBufferOffset<'_, u8>) -> ComResult<(), NcStatus> {
        if event == UiInput::Text {
            self.text.borrow_mut().push(String::from_utf8(text.as_slice().to_vec()).unwrap());
        }
        ComResult::Ok(())
    }
}

#[com_object(persist = false, interfaces(IClipboardCompletion))]
/// Copies the bounded receipt while the native clipboard owns its text storage.
struct ClipboardReceipt {
    /// COM callbacks share a receiver, with no borrow retained beyond delivery.
    results: Rc<RefCell<Vec<(i32, String)>>>,
}

impl IClipboardCompletion for ClipboardReceipt {
    /// Both an empty write receipt and a successful read must arrive once.
    fn complete(&self, result: i32, text: NcCopyFromBufferOffset<'_, u8>) -> ComResult<(), NcStatus> {
        self.results
            .borrow_mut()
            .push((result, std::str::from_utf8(text.as_slice()).unwrap().to_owned()));
        ComResult::Ok(())
    }
}

/// The retained clipboard keeps SDL services alive through actual window destruction.
#[test]
#[ignore = "requires an isolated clipboard, for example SDL_VIDEODRIVER=offscreen with Glow"]
fn retained_clipboard_survives_application_window_destruction() {
    let _session = native_session();
    let platform = PlatformObject::new();
    let mut native = platform.window("clipboard-only lifetime", SIZE).unwrap();
    let id = native.sdl().window.id();
    // SAFETY: this fixture called the built-in constructor in this binary.
    let probe = unsafe { testing::NativeProbe::observe(&mut native.device) };
    let host = Rc::downgrade(&native.sdl().host);
    let window = ComBox::<IPlatformWindowAbi>::new(native);
    let clipboard = window.clipboard().into_result().unwrap();
    assert!(clipboard.query::<IPlatformWindowAbi>().is_err());
    assert!(clipboard.query::<IRenderDeviceAbi>().is_err());
    #[cfg(windows)]
    let private_owner = {
        let host = host.upgrade().unwrap();
        (host.video.current_video_driver() == "windows").then(|| {
            let owner = host.clipboard_window().unwrap();
            assert_ne!(owner.id(), id);
            assert!(!host.queues.borrow().contains_key(&owner.id()));
            (owner.id(), host.video.clone(), window.clipboard().into_result().unwrap())
        })
    };
    drop(window);
    drop(platform);
    assert!(!probe.is_alive());
    assert!(host.upgrade().is_none());
    // SAFETY: SDL's lookup may return null for an unknown ID or an inactive video service.
    // The returned pointer is only checked for existence and never dereferenced.
    assert!(unsafe { sdl2::sys::SDL_GetWindowFromID(id) }.is_null());
    #[cfg(windows)]
    if let Some((private_id, _, _)) = &private_owner {
        // SAFETY: A projection retains the private window while checking its registration.
        assert!(!unsafe { sdl2::sys::SDL_GetWindowFromID(*private_id) }.is_null());
    }

    let results = Rc::new(RefCell::new(Vec::new()));
    let receipt = ComArc::<IClipboardCompletionAbi>::new(ClipboardReceipt { results: results.clone() });
    let value = "retained clipboard é☃";
    clipboard
        .write(
            NcCopyFromBufferOffset::new(0, value.as_bytes()),
            neocogi_com_sdk::SharedBorrow::from_arc(&receipt),
        )
        .into_result()
        .unwrap();
    clipboard.read(neocogi_com_sdk::SharedBorrow::from_arc(&receipt)).into_result().unwrap();
    assert_eq!(results.borrow().as_slice(), [(0, String::new()), (0, value.to_owned())]);
    clipboard
        .write(NcCopyFromBufferOffset::new(0, &[]), neocogi_com_sdk::SharedBorrow::from_arc(&receipt))
        .into_result()
        .unwrap();
    sdl2::set_error("unrelated earlier SDL error").unwrap();
    clipboard.read(neocogi_com_sdk::SharedBorrow::from_arc(&receipt)).into_result().unwrap();
    assert_eq!(results.borrow().as_slice()[2..], [(0, String::new()), (0, String::new())]);
    #[cfg(windows)]
    if let Some((private_id, _video, second)) = private_owner {
        drop(clipboard);
        // SAFETY: The fixture retains the video subsystem for both handle existence queries.
        assert!(!unsafe { sdl2::sys::SDL_GetWindowFromID(private_id) }.is_null());
        drop(second);
        assert!(unsafe { sdl2::sys::SDL_GetWindowFromID(private_id) }.is_null());
    }
}

/// A separate SDL X11 client can paste after the Platform and every public window are gone.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "set NEOCOGI_TEST_ISOLATED_X11=1 on a private X11 server with no clipboard manager"]
fn retained_x11_clipboard_serves_an_external_client_without_application_pumping() {
    use x11rb::protocol::xproto::ConnectionExt;

    if std::env::var_os("NEOCOGI_TEST_ISOLATED_X11").as_deref() != Some("1".as_ref()) {
        return;
    }
    let _session = native_session();
    let platform = PlatformObject::new();
    let mut native = platform.window("clipboard responder lifetime", SIZE).unwrap();
    assert_eq!(native.sdl().host.video.current_video_driver(), "x11");
    let host = Rc::downgrade(&native.sdl().host);
    // SAFETY: this fixture called the built-in constructor in this binary.
    let probe = unsafe { testing::NativeProbe::observe(&mut native.device) };
    let window = ComBox::<IPlatformWindowAbi>::new(native);
    let writer = window.clipboard().into_result().unwrap();
    let retained = window.clipboard().into_result().unwrap();
    drop(window);
    drop(platform);
    assert!(host.upgrade().is_none() && !probe.is_alive());

    let results = Rc::new(RefCell::new(Vec::new()));
    let receipt = ComArc::<IClipboardCompletionAbi>::new(ClipboardReceipt { results: results.clone() });
    let value = "NeoCogi retained text é☃";
    writer
        .write(
            NcCopyFromBufferOffset::new(0, value.as_bytes()),
            neocogi_com_sdk::SharedBorrow::from_arc(&receipt),
        )
        .into_result()
        .unwrap();
    assert_eq!(results.borrow().as_slice(), [(0, String::new())]);
    drop(writer);

    let (peer, _) = x11rb::connect(None).unwrap();
    let selection = peer.intern_atom(false, b"CLIPBOARD").unwrap().reply().unwrap().atom;
    assert_ne!(peer.get_selection_owner(selection).unwrap().reply().unwrap().owner, x11rb::NONE);
    let external = sdl2::init().unwrap();
    let video = external.video().unwrap();
    assert_eq!(video.current_video_driver(), "x11");
    assert_eq!(video.clipboard().clipboard_text().unwrap(), value);

    drop(retained);
    assert_eq!(peer.get_selection_owner(selection).unwrap().reply().unwrap().owner, x11rb::NONE);
    assert_eq!(results.borrow().len(), 1);
}

/// The X11 test runs this in a separate process so no owner event pump can answer the query.
#[cfg(unix)]
#[test]
#[ignore = "used as the unresponsive X11 clipboard owner by the receipt regression"]
fn stalled_clipboard_owner_fixture() {
    let Some(ready) = std::env::var_os("NEOCOGI_TEST_CLIPBOARD_OWNER_READY") else {
        return;
    };
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    assert_eq!(video.current_video_driver(), "x11");
    let _window = video.window("Clipboard test owner", 2, 2).hidden().build().unwrap();
    let clipboard = video.clipboard();
    clipboard.set_clipboard_text("stalled external selection").unwrap();
    // Round-trip the ownership request to the server before becoming unresponsive.
    assert_eq!(clipboard.clipboard_text().unwrap(), "stalled external selection");
    std::fs::write(ready, []).unwrap();
    std::thread::sleep(std::time::Duration::from_secs(8));
}

/// A genuine X11 selection timeout delivers one failed receipt through generated COM.
#[cfg(unix)]
#[test]
#[ignore = "set NEOCOGI_TEST_ISOLATED_X11=1 on a private X11 server with the SDL2 X11 driver"]
fn external_clipboard_timeout_returns_one_failed_receipt() {
    use std::{
        process::Command,
        time::{Duration, Instant},
    };

    if std::env::var_os("NEOCOGI_TEST_ISOLATED_X11").as_deref() != Some("1".as_ref()) {
        return;
    }
    /// Reaps the stalled fixture even when an assertion fails.
    struct Owner(std::process::Child);
    impl Drop for Owner {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let _session = native_session();
    let platform = PlatformObject::new();
    let native = platform.window("clipboard reader", SIZE).unwrap();
    assert_eq!(native.sdl().host.video.current_video_driver(), "x11");
    let window = ComBox::<IPlatformWindowAbi>::new(native);
    let clipboard = window.clipboard().into_result().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let ready = directory.path().join("clipboard-owner-ready");
    let mut owner = Owner(
        Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "stalled_clipboard_owner_fixture"])
            .env("NEOCOGI_TEST_CLIPBOARD_OWNER_READY", &ready)
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(4);
    while !ready.exists() {
        assert!(
            Instant::now() < deadline && owner.0.try_wait().unwrap().is_none(),
            "X11 owner did not become ready"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let results = Rc::new(RefCell::new(Vec::new()));
    let receipt = ComArc::<IClipboardCompletionAbi>::new(ClipboardReceipt { results: results.clone() });
    clipboard.read(neocogi_com_sdk::SharedBorrow::from_arc(&receipt)).into_result().unwrap();
    assert_eq!(results.borrow().as_slice(), [(PLATFORM_E_BACKEND.code(), String::new())]);
}

/// Closing one full window removes its route and device while the other keeps polling.
#[test]
#[ignore = "requires native SDL; run with SDL_VIDEODRIVER=offscreen for GL"]
fn window_release_stops_input_and_execution_together() {
    let _session = native_session();
    let platform = PlatformObject::new();
    let mut native = platform.window("first input route", SIZE).unwrap();
    let id = native.sdl().window.id();
    // SAFETY: this fixture called the built-in constructor in this binary.
    let probe = unsafe { testing::NativeProbe::observe(&mut native.device) };
    let host = native.sdl().host.clone();
    let window = ComBox::<IPlatformWindowAbi>::new(native);
    let native_b = platform.window("live input lifetime", SIZE).unwrap();
    let id_b = native_b.sdl().window.id();
    let platform_b = ComBox::<IPlatformWindowAbi>::new(native_b);
    drop(window);
    assert!(!probe.is_alive());
    assert!(!host.queues.borrow().contains_key(&id), "input routing belongs to the released public window");

    let text = Rc::new(RefCell::new(Vec::new()));
    let sink: ComArc<IInputSinkAbi> = ComArc::new(TextSink { text: text.clone() });
    while platform_b.poll(sink.as_com_ref()).into_result().unwrap() == PollStatus::Event {}
    text.borrow_mut().clear();
    push_sdl_text(id, "abandoned A");
    push_sdl_text(id_b, "live B");
    while platform_b.poll(sink.as_com_ref()).into_result().unwrap() == PollStatus::Event {}
    assert_eq!(&*text.borrow(), &["live B"]);
    assert!(!host.queues.borrow().contains_key(&id));
    // A different Platform root can start only when the last route is
    // released. The old root, its video host and an undelivered event survive.
    push_sdl_text(id_b, "late B");
    drop(platform_b);
    let next = PlatformObject::new().window("next input owner", SIZE).unwrap();
    push_sdl_text(next.sdl().window.id(), "new root");
    let next = ComBox::<IPlatformWindowAbi>::new(next);
    while next.poll(sink.as_com_ref()).into_result().unwrap() == PollStatus::Event {}
    assert_eq!(&*text.borrow(), &["live B", "new root"]);
    drop((next, platform, host));
    assert!(!probe.is_alive(), "graphics release must still retire the native device");
}

/// Exercise the runner and a real SDL queue together. The pending quit
/// consumes no later input and the veto retains the original device.
#[test]
#[ignore = "requires an SDL native display and a graphics adapter"]
fn veto_coalesced_quit_then_present_and_accept_the_next_close() {
    use neocogi_platform::render::{
        abi::RenderError,
        app::{Application, CloseDecision, SingleWindow, Step, Update, WindowBorrow},
    };
    use sdl2::event::Event;

    /// Ordinary fields own the image across veto and presentation.
    struct Session {
        image: ComArc<ITextureAbi>,
        probe: testing::NativeProbe,
        decisions: usize,
        presentations: usize,
    }
    impl Drop for Session {
        fn drop(&mut self) {
            // The whole application, including this image, releases before
            // the window. The weak probe never extends either lifetime.
            assert!(self.probe.is_alive() && self.probe.native_alive());
            assert_eq!(self.image.size().into_result().unwrap(), SIZE);
        }
    }
    impl Application for Session {
        type Output = (usize, usize);
        fn on_close_requested(&mut self) -> Result<CloseDecision, RenderError> {
            self.decisions += 1;
            Ok(if self.decisions == 1 { CloseDecision::Cancel } else { CloseDecision::Accept })
        }
        fn shutdown(&mut self, _: WindowBorrow<'_>) -> Result<Self::Output, RenderError> {
            Ok((self.decisions, self.presentations))
        }
    }

    let _session = native_session();
    let platform = PlatformObject::new();
    let mut native = platform.window("cancel close", SIZE).unwrap();
    let id = native.sdl().window.id();
    let host = native.sdl().host.clone();
    // SAFETY: the built-in constructor created this device in the same binary.
    let probe = unsafe { testing::NativeProbe::observe(&mut native.device) };
    let window = ComBox::<IPlatformWindowAbi>::new(native);
    let text = Rc::new(RefCell::new(Vec::new()));
    let sink = ComArc::<IInputSinkAbi>::new(TextSink { text: text.clone() });
    while window.poll(sink.as_com_ref()).into_result().unwrap() == PollStatus::Event {}
    text.borrow_mut().clear();
    let mut app = SingleWindow::new(window, |window| {
        let image = window.device().into_result()?.create_image(SIZE, InitialGpuData::None)?;
        Ok(Session {
            image,
            probe: probe.clone(),
            decisions: 0,
            presentations: 0,
        })
    })
    .unwrap();
    let empty = ComArc::<IRenderStreamAbi>::new(Empty);
    let update = |app: &mut Session, window: &mut WindowBorrow<'_>| -> Result<_, RenderError> {
        for _ in 0..64 {
            match window.poll(sink.as_com_ref()).into_result()? {
                PollStatus::Close => return Ok(Update::RequestClose),
                PollStatus::Event => continue,
                PollStatus::Idle => break,
                _ => panic!("unexpected input status"),
            }
        }
        assert!(probe.is_alive());
        let drawable = window.device().into_result()?.create_surface(RenderSurfaceDesc::Framebuffer).into_result()?;
        window
            .device()
            .into_result()?
            .render_window(drawable.as_com_ref(), RenderInfo { block_count: 0, ..info() }, empty.as_com_ref())?;
        app.presentations += 1;
        Ok(Update::Continue)
    };
    let events = sdl2::init().unwrap().event().unwrap();
    push_sdl_text(id, "A");
    events.push_event(Event::Quit { timestamp: 0 }).unwrap();
    events.push_event(Event::Quit { timestamp: 0 }).unwrap();
    push_sdl_text(id, "B");
    assert_eq!(app.tick(update).unwrap(), Step::Cancelled);
    assert_eq!(&*text.borrow(), &["A"]);
    assert!(host.queues.borrow().contains_key(&id));
    assert_eq!(app.tick(update).unwrap(), Step::Running);
    assert_eq!(&*text.borrow(), &["A", "B"]);
    events.push_event(Event::Quit { timestamp: 0 }).unwrap();
    assert_eq!(app.tick(update).unwrap(), Step::Closed((2, 1)));
    assert!(!host.queues.borrow().contains_key(&id));
    assert!(!probe.is_alive() && !probe.native_alive());
    assert_eq!(app.tick(update).unwrap_err().status, RENDER_E_STATE);
}
