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

#[com_object(persist = false, interfaces(IPlatformWindow, IRenderer, IRenderResourceGroupFactory, IRenderSurfaceFactory))]
/// Counts application size queries and successful submissions while forwarding real native capabilities.
/// It never fabricates resource/target identities or bypasses the provider's frame-size validation.
struct ObservedWindow {
    /// Keeps the actual provider window and every forwarded interface alive throughout the loop.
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
    /// The window reports both through shared COM methods on the same thread.
    pause: Cell<Option<std::time::Instant>>,
    /// Shared observation of the actual recording arguments, needed to check viewport bounds as well as frame size.
    roots: Rc<RefCell<Vec<RenderViewRoot>>>,
}
impl IRenderDriverBound for ObservedWindow {
    /// Retains the actual driver token so all forwarded factory projections remain compatible.
    fn driver_identity(&self) -> ComResult<ComArc<IRenderDriverIdentityAbi>, NcStatus> {
        ComResult::from_fn(|| self.window.query::<IRendererAbi>()?.driver_identity().into_result())
    }
}
impl IPlatformWindow for ObservedWindow {
    /// The real host creates and authenticates the recorder's resource and target identities.
    fn graphics_host(&self) -> ComResult<ComArc<IRenderHostAbi>, NcStatus> {
        ComResult::from_fn(|| {
            ComArc::try_new(ObservedHost {
                host: self.window.graphics_host().into_result()?,
                roots: self.roots.clone(),
            })
        })
    }
    /// Clipboard authority is unchanged by this test's observation of drawing geometry.
    fn clipboard(&self) -> ComResult<ComArc<ITextClipboardAbi>, NcStatus> {
        self.window.clipboard()
    }
    /// Simulate suspension and check when input pressure first yields to drawing.
    /// Every submitted frame uses the real native pixel dimensions.
    fn size(&self) -> ComResult<Size, NcStatus> {
        ComResult::from_fn(|| {
            let previous = self.size_calls.get();
            self.size_calls.set(previous + 1);
            if matches!(self.scenario, Scenario::Pressure) && self.polls.get() != 256 {
                return Err(neocogi_com_sdk::NC_E_INVALID_ARG);
            }
            if matches!(self.scenario, Scenario::Suspended) || (matches!(self.scenario, Scenario::Resume) && previous == 0) {
                self.pause.set(Some(std::time::Instant::now()));
                Ok(Size::default())
            } else {
                self.window.size().into_result()
            }
        })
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

#[com_object(persist = false, interfaces(IRenderHost))]
/// Observes recording geometry while leaving maintenance/import preparation with the real host.
struct ObservedHost {
    /// Real native graphics authority; no resource or target identity is recreated by the fixture.
    host: ComArc<IRenderHostAbi>,
    /// COM's shared host/broker methods publish these small test observations through short local borrows.
    roots: Rc<RefCell<Vec<RenderViewRoot>>>,
}
impl IRenderDriverBound for ObservedHost {
    /// This forwarding host remains bound to the actual selected provider's driver.
    fn driver_identity(&self) -> ComResult<ComArc<IRenderDriverIdentityAbi>, NcStatus> {
        self.host.driver_identity()
    }
}
impl IRenderHost for ObservedHost {
    /// Keep real completion/retirement behavior before view geometry creation.
    fn maintain_result(&self) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        self.host.maintain_result()
    }
    /// Ordinary image imports still pass through the native host's permission/identity checks.
    fn import_texture_result(
        &self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        image: ComRef<'_, ITextureAbi>,
    ) -> ComResult<ComBox<ITextureImportResultAbi>, NcStatus> {
        self.host.import_texture_result(resources, image)
    }
    /// Native preparation errors remain visible rather than being replaced by fixture success.
    fn prepare_texture_result(
        &self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        texture: ComRef<'_, IGpuBufferAbi>,
    ) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        self.host.prepare_texture_result(resources, texture)
    }
    /// Add observation around the real broker without changing any session or sealed-block identity.
    fn recording_broker(&self) -> ComResult<ComArc<IRenderViewBrokerAbi>, NcStatus> {
        ComResult::from_fn(|| {
            ComArc::try_new(ObservedBroker {
                broker: self.host.recording_broker().into_result()?,
                roots: self.roots.clone(),
            })
        })
    }
}

#[com_object(persist = false, interfaces(IRenderViewBroker))]
/// Returns a bounded recording owner around the actual provider's frame.
struct ObservedBroker {
    /// Canonical broker remains responsible for operation gates and group accounting.
    broker: ComArc<IRenderViewBrokerAbi>,
    /// The test retains observations after the recording owner has dropped.
    roots: Rc<RefCell<Vec<RenderViewRoot>>>,
}
impl IRenderViewBroker for ObservedBroker {
    /// Preserve the real broker's admission and cleanup while capturing its view arguments.
    fn begin_frame(&self) -> ComResult<ComBox<IRenderRecordingFrameAbi>, NcStatus> {
        ComResult::from_fn(|| {
            ComBox::try_new(ObservedFrame {
                frame: self.broker.begin_frame().into_result()?,
                roots: self.roots.clone(),
            })
        })
    }
}

#[com_object(persist = false, interfaces(IRenderRecordingFrame), ownership=exclusive)]
/// Owns the real exclusive frame; returned sessions and sealed blocks remain entirely native-provider objects.
struct ObservedFrame {
    /// Drop/finish/abort retain their normal revocation and immutable-block ownership semantics.
    frame: ComBox<IRenderRecordingFrameAbi>,
    /// Only metadata is recorded; no renderer resource is retained in the observation vector.
    roots: Rc<RefCell<Vec<RenderViewRoot>>>,
}
impl IRenderRecordingFrame for ObservedFrame {
    /// End the short observation borrow before invoking the foreign provider's recording method.
    fn begin_view(&mut self, root: RenderViewRoot, resources: ComRef<'_, IRenderResourcesAbi>) -> ComResult<ComBox<IRenderViewSessionAbi>, NcStatus> {
        self.roots.borrow_mut().push(root);
        self.frame.begin_view(root, resources)
    }
    /// A complete native frame still checks that every session was harvested or cancelled.
    fn finish(&mut self) -> ComResult<(), NcStatus> {
        self.frame.finish()
    }
    /// Abandonment delegates real payload revocation and releases the same frame's quota charges.
    fn abort(&mut self) -> ComResult<(), NcStatus> {
        self.frame.abort()
    }
}
impl IRenderResourceGroupFactory for ObservedWindow {
    /// Delegate unchanged target/permission arguments to the real authenticated factory.
    fn create_group(
        &self,
        limits: RenderGroupLimits,
        surface: ComRef<'_, IRenderSurfaceAbi>,
        permissions: RenderGroupPermissions,
    ) -> ComResult<ComBox<IRenderResourceGroupAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.window
                .query::<IRenderResourceGroupFactoryAbi>()?
                .create_group(limits, surface, permissions)
                .into_result()
        })
    }
}
impl IRenderSurfaceFactory for ObservedWindow {
    /// Returned targets belong to the real device; the test introduces no alternate surface implementation.
    fn create_surface(&self, desc: RenderSurfaceDesc) -> ComResult<ComArc<IRenderSurfaceAbi>, NcStatus> {
        ComResult::from_fn(|| self.window.query::<IRenderSurfaceFactoryAbi>()?.create_surface(desc).into_result())
    }
}
impl IRenderer for ObservedWindow {
    /// Native submission enforces actual pixel dimensions and validates every recorded view's bounds.
    fn render_result(&self, info: RenderInfo, stream: ComRef<'_, IRenderStreamAbi>) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        ComResult::from_fn(|| {
            if matches!(self.scenario, Scenario::Retry) {
                self.pause.set(Some(std::time::Instant::now()));
                return Ok(operation_result(Err(RENDER_E_WINDOW_RETRY.into())));
            }
            let report = self.window.query::<IRendererAbi>()?.render_result(info, stream).into_result()?;
            if neocogi_com_sdk::NcStatus::from_code(report.status().into_result()?).is_ok() {
                self.submissions.set(self.submissions.get() + 1);
            }
            Ok(report)
        })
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
        let window = platform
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
        let observed: ComArc<IPlatformWindowAbi> = ComArc::new(ObservedWindow {
            window,
            size_calls: size_calls.clone(),
            submissions: submissions.clone(),
            scenario: if suspended { Scenario::Resume } else { Scenario::Native },
            polls: Rc::new(Cell::new(0)),
            pause: Cell::new(None),
            roots: roots.clone(),
        });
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
        let window = platform
            .create_window(NcCopyFromBufferOffset::new(0, b"close"), triangle::INITIAL_SIZE)
            .unwrap();
        if matches!(scenario, Scenario::Native) {
            events.push_event(sdl2::event::Event::Quit { timestamp: 0 }).unwrap();
        }
        let polls = Rc::new(Cell::new(0));
        let sizes = Rc::new(Cell::new(0));
        let submissions = Rc::new(Cell::new(0));
        let observed: ComArc<IPlatformWindowAbi> = ComArc::new(ObservedWindow {
            window,
            scenario,
            polls: polls.clone(),
            pause: Cell::new(None),
            size_calls: sizes.clone(),
            submissions: submissions.clone(),
            roots: Rc::default(),
        });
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
