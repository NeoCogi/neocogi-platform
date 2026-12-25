//! The actual example loop must use physical drawable dimensions through either plugin assembly.
#![cfg(not(target_arch = "wasm32"))]
#[path = "../triangle.rs"]
mod triangle;

use neocogi_com_sdk::{ComResult, com_object, ComBox, ComArc, ComRef, NcCopyFromBufferOffset, NcStatus};
use neocogi_platform_examples::sdk::render::abi::*;
use neocogi_platform_examples::sdk::render::platform::*;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[path = "support/assembly.rs"]
mod assembly;

#[path = "support/device.rs"]
mod observer;
#[derive(Clone)]
#[com_object(persist = false, interfaces(IPlatformWindow))]
/// Input and recording observations are shared by the two independent owners.
struct ObservedWindow {
    /// Keeps the actual provider window alive throughout the loop.
    window: ComArc<IPlatformWindowAbi>,
    /// Shared COM methods need an interior counter; no callback or resource owner is stored in it.
    size_calls: Rc<Cell<u32>>,
    /// Counts only frames successfully accepted by the real renderer.
    submissions: Rc<Cell<u32>>,
    /// Poll script for early close and input pressure, independent of the real GPU.
    scenario: Scenario,
    /// Shared synchronous poll count retained after the application releases its window.
    polls: Rc<Cell<usize>>,
    /// Measure the pause between a simulated suspension or retry and the next poll.
    /// The device sets the timestamp and the next window poll consumes it.
    pause: Rc<Cell<Option<std::time::Instant>>>,
    /// Shared observation of the actual recording arguments, needed to check viewport bounds as well as frame size.
    roots: Rc<RefCell<Vec<RenderViewRoot>>>,
}
impl IPlatformWindow for ObservedWindow {
    /// Clipboard authority is unchanged by this test's observation of drawing geometry.
    fn clipboard(&self) -> ComResult<ComArc<ITextClipboardAbi>, NcStatus> {
        self.window.clipboard()
    }

    fn size(&self) -> ComResult<Size, NcStatus> {
        self.window.size()
    }
    /// Drive close at known points around the real rendering loop.
    fn poll(&self, destination: ComRef<'_, IInputSinkAbi>) -> ComResult<PollStatus, NcStatus> {
        if let Some(start) = self.pause.take()
            && start.elapsed() < std::time::Duration::from_millis(10)
        {
            return ComResult::Err(neocogi_com_sdk::NC_E_INVALID_ARG);
        }
        let i = self.polls.get();
        self.polls.set(i + 1);
        match self.scenario {
            Scenario::Native | Scenario::Resume => self.window.poll(destination),
            Scenario::Close => ComResult::Ok(PollStatus::Close),
            Scenario::Malformed => destination
                .input(UiInput::Cancel, NcCopyFromBufferOffset::new(0, b"x"))
                .into_result()
                .map(|_| PollStatus::Event)
                .into(),
            Scenario::Pressure if i < 256 => {
                if i.is_multiple_of(2) {
                    return ComResult::Err(PLATFORM_E_INPUT_LIMIT);
                }
                destination
                    .input(UiInput::Cancel, NcCopyFromBufferOffset::new(0, &[]))
                    .into_result()
                    .map(|_| PollStatus::Event)
                    .into()
            }
            Scenario::Pressure => ComResult::Ok(PollStatus::Close),
            // The native surface may request a retry before accepting its first frame.
            Scenario::One => ComResult::Ok(if self.submissions.get() == 0 { PollStatus::Idle } else { PollStatus::Close }),
            Scenario::Suspended | Scenario::Retry => ComResult::Ok(if i == 0 { PollStatus::Idle } else { PollStatus::Close }),
        }
    }
    /// Preserve native IME behavior without retaining or rewriting the supplied rectangle.
    fn text_input(&self, area: TextInputArea) -> ComResult<(), NcStatus> {
        self.window.text_input(area)
    }
}

impl observer::Observe for ObservedWindow {
    fn size(&mut self, actual: Size) -> Result<Size, NcStatus> {
        let previous = self.size_calls.get();
        self.size_calls.set(previous + 1);
        if matches!(self.scenario, Scenario::Pressure) && self.polls.get() != 256 {
            return Err(neocogi_com_sdk::NC_E_INVALID_ARG);
        }
        if matches!(self.scenario, Scenario::Suspended) || (matches!(self.scenario, Scenario::Resume) && previous == 0) {
            self.pause.set(Some(std::time::Instant::now()));
            Ok(Size::default())
        } else {
            Ok(actual)
        }
    }
    fn view(&mut self, root: RenderViewRoot) {
        self.roots.borrow_mut().push(root);
    }
    fn retry(&mut self) -> bool {
        if matches!(self.scenario, Scenario::Retry) {
            self.pause.set(Some(std::time::Instant::now()));
            return true;
        }
        false
    }
    fn submitted(&mut self, _: &mut ComBox<IRenderDeviceAbi>) {
        self.submissions.set(self.submissions.get() + 1);
    }
}

/// A genuine larger framebuffer exercises the same mismatch as HiDPI without assuming a display's scale.
/// Three successful native frames and one query per iteration prove the initial request is not reused.
#[test]
#[ignore = "requires a native display/adapter; Glow also permits SDL_VIDEODRIVER=offscreen"]
fn triangle_uses_current_drawable_pixels_and_suspended_iterations_do_not_consume_frames() {
    let platform = assembly::staged()
        .platform(assembly::backend().as_deref(), neocogi_platform_examples::Application::Standalone)
        .unwrap();
    for suspended in [false, true] {
        let WindowParts { window, device } = platform
            .create_window(
                NcCopyFromBufferOffset::new(0, b"triangle drawable regression"),
                Size { width: 640, height: 480 },
            )
            .unwrap();
        let actual = window.size().into_result().unwrap();
        assert_ne!(actual, triangle::INITIAL_SIZE, "this regression must exercise a real extent mismatch");
        let size_calls = Rc::new(Cell::new(0));
        let submissions = Rc::new(Cell::new(0));
        let roots = Rc::new(RefCell::new(Vec::new()));
        let observed = ObservedWindow {
            window,
            size_calls: size_calls.clone(),
            submissions: submissions.clone(),
            scenario: if suspended { Scenario::Resume } else { Scenario::Native },
            polls: Rc::new(Cell::new(0)),
            pause: Rc::default(),
            roots: roots.clone(),
        };
        let observed = WindowParts {
            window: ComArc::new(observed.clone()),
            device: observer::observe(device, observed),
        };
        assert_eq!(triangle::render_frames(observed, 3).unwrap(), 3);
        assert_eq!(submissions.get(), 3);
        let bounds = Rect {
            x: 0,
            y: 0,
            width: actual.width,
            height: actual.height,
        };
        assert_eq!(roots.borrow().len(), 3);
        for root in roots.borrow().iter() {
            assert_eq!(root.local, bounds, "view recording uses the actual pixel extent");
            assert_eq!(root.target, bounds, "target recording uses the same extent as submission");
        }
        assert_eq!(
            size_calls.get(),
            3 + u32::from(suspended),
            "query size once before recording each attempted frame"
        );
    }
}

/// Events are ordered from the first poll of an otherwise real window.
#[derive(Clone, Copy, Debug)]
enum Scenario {
    /// Delegate the entire queue to SDL.
    Native,
    /// Suspend once, then delegate geometry and polling to the native window.
    Resume,
    /// Close before the first size query.
    Close,
    /// Cancel carrying forbidden text must be rejected before any rendering.
    Malformed,
    /// Close on the iteration after a single frame.
    One,
    /// Stay suspended until the close transition is polled.
    Suspended,
    /// Close immediately after a retryable submission failure.
    Retry,
    /// Keep a close queued behind 256 alternating callbacks and oversized packets.
    Pressure,
}

/// Bound the entire graphics fixture and capture the actual entry helper's frame counts.
#[test]
#[ignore = "requires native display and adapter"]
fn triangle_polls_before_drawing_and_reports_early_close() {
    use std::{
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    // Poll count (SDL varies), size count and accepted frames. One can need extra attempts.
    const CASES: [(Scenario, usize, u32, u32); 7] = [
        (Scenario::Close, 1, 0, 0),
        (Scenario::Malformed, 1, 0, 0),
        (Scenario::One, 2, 1, 1),
        (Scenario::Suspended, 2, 1, 0),
        (Scenario::Retry, 2, 1, 0),
        (Scenario::Pressure, 257, 1, 1),
        (Scenario::Native, 0, 0, 0),
    ];
    const CHILD: &str = "NEOCOGI_TRIANGLE_CLOSE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let copy = tempfile::NamedTempFile::new().unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "triangle_polls_before_drawing_and_reports_early_close", "--ignored", "--nocapture"])
            .env(CHILD, "1")
            .stdout(Stdio::from(copy.reopen().unwrap()))
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(45);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                let log = std::fs::read_to_string(copy.path()).unwrap();
                assert!(status.success(), "{log}");
                for (scenario, _, _, frames) in CASES {
                    if !matches!(scenario, Scenario::Malformed) {
                        assert!(log.contains(&format!("{scenario:?} Rendered {frames} platform frames.")), "{log}");
                    }
                }
                return;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("Triangle did not exit after Close");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    // Keep SDL alive across the last forwarded window, even when the dynamic provider
    // maintains its own Rust-side SDL lifetime count.
    let events = sdl2::init().unwrap().event().unwrap();
    let platform = assembly::staged()
        .platform(assembly::backend().as_deref(), neocogi_platform_examples::Application::Standalone)
        .unwrap();
    for (scenario, expected_polls, expected_sizes, expected_frames) in CASES {
        let WindowParts { window, device } = platform
            .create_window(NcCopyFromBufferOffset::new(0, b"close"), triangle::INITIAL_SIZE)
            .unwrap();
        if matches!(scenario, Scenario::Native) {
            events.push_event(sdl2::event::Event::Quit { timestamp: 0 }).unwrap();
        }
        let polls = Rc::new(Cell::new(0));
        let sizes = Rc::new(Cell::new(0));
        let submissions = Rc::new(Cell::new(0));
        let observed = ObservedWindow {
            window,
            scenario,
            polls: polls.clone(),
            pause: Rc::default(),
            size_calls: sizes.clone(),
            submissions: submissions.clone(),
            roots: Rc::default(),
        };
        let observed = WindowParts {
            window: ComArc::new(observed.clone()),
            device: observer::observe(device, observed),
        };
        print!("{scenario:?} ");
        let outcome = triangle::run(observed, 3);
        if matches!(scenario, Scenario::Malformed) {
            assert_eq!(outcome.unwrap_err().status, neocogi_com_sdk::NC_E_INVALID_ARG);
        } else {
            outcome.unwrap();
        }
        assert_eq!(submissions.get(), expected_frames, "{scenario:?}");
        if matches!(scenario, Scenario::One) {
            // Every additional attempt needs one idle poll and one fresh size.
            assert!(sizes.get() >= expected_sizes);
            assert_eq!(polls.get(), sizes.get() as usize + 1);
        } else {
            assert_eq!(sizes.get(), expected_sizes, "{scenario:?}");
            if matches!(scenario, Scenario::Native) {
                // SDL can deliver creation and focus changes before our Quit.
                assert!(polls.get() > 0);
            } else {
                assert_eq!(polls.get(), expected_polls, "{scenario:?}");
            }
        }
    }
}
