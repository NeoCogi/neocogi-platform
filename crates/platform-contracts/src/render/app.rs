//! The host owns one application and its window for each run, along with
//! the service, loader and event clock. Embedders can continue to
//! use independent windows and external targets directly.
//!
//! Return [`Update::RequestClose`] for a user exit, including native
//! [`PollStatus::Close`]. A dirty editor can cancel, show its own save
//! dialog on later updates and request close again when ready. Neither
//! forced destruction nor browser unload guarantees another callback.
use super::{
    abi::{RenderError, RENDER_E_STATE},
    platform::*,
};
use neocogi_com_sdk::{com_object, ComArc, ComBox, ComResult, NcCopyFromBufferOffset, NcStatus, NC_E_INVALID_ARG};
use std::{cell::Cell, rc::Rc, task::Poll};

include!(env!("IDL_NEOCOGI_APPLICATION"));

/// The only ordinary tick results, shared by linked and COM applications.
pub use ApplicationAction as Update;

/// A short exclusive window projection. The window owns its rendering device.
pub type WindowBorrow<'a> = neocogi_com_sdk::ComMut<'a, IPlatformWindowAbi>;

/// The host schedules another tick for every outcome except closure or error.
#[derive(Debug, PartialEq, Eq)]
pub enum Step<O> {
    /// Continue at the ordinary cadence.
    Running,
    /// Yield until the next update opportunity.
    Idle,
    /// The app vetoed this request. Resume on the next tick.
    Cancelled,
    /// Only completion work remains. Yield to the event loop.
    Draining,
    /// Application and window have been released.
    Closed(O),
}

/// Linked application hooks. The host owns this value until shutdown finishes.
/// Keep all device-bound objects inside the session, including those reachable
/// through callbacks. Returning them in output or stashing them elsewhere
/// violates the application contract and can delay physical destruction.
/// Forced release drops state in order without invoking lifecycle callbacks.
pub trait Application {
    /// Detached results, such as a frame count, with no live session owners.
    type Output;

    /// Decide once per request, outside input delivery and recording.
    fn on_close_requested(&mut self) -> Result<CloseDecision, RenderError>;

    /// Observe already issued work and detach callbacks. Do not poll input,
    /// prepare another frame or issue new work here. Return pending to yield
    /// (always yield on the Web). An error ends drain and leaves protection
    /// of any unproven GPU use to device teardown.
    fn drain(&mut self, _window: WindowBorrow<'_>) -> Result<Poll<()>, RenderError> {
        Ok(Poll::Ready(()))
    }

    /// Called once after drain ends, including on update or drain failure.
    /// Invalidate any destinations for late replies before returning.
    fn shutdown(&mut self, window: WindowBorrow<'_>) -> Result<Self::Output, RenderError>;
}

/// Only this owner may advance the application. A closed runner is inert,
/// even when its host wrapper is still alive.
pub struct SingleWindow<A: Application> {
    /// Taken before invoking shutdown, including its error path.
    session: Option<Session<A>>,
}

/// Declaration order also releases all application fields before the window
/// on forced release and unwinding.
struct Session<A> {
    /// Private state with no owned window projection.
    app: A,
    /// One irreversible transition to completion-only work.
    phase: Phase,
    /// The original window, held until all application state is gone.
    window: ComBox<IPlatformWindowAbi>,
}

/// A cancelled request leaves the running phase unchanged.
enum Phase {
    /// The host may provide one update per tick.
    Running,
    /// The first error survives every subsequent drain and shutdown failure.
    Draining(Option<RenderError>),
}

impl<A: Application> SingleWindow<A> {
    /// Initialize from a short borrow of the already-created window. An
    /// initializer failure releases partial state without lifecycle hooks.
    pub fn new(
        mut window: ComBox<IPlatformWindowAbi>,
        initialize: impl FnOnce(&mut IPlatformWindowWrapper) -> Result<A, RenderError>,
    ) -> Result<Self, RenderError> {
        let app = initialize(&mut window)?;
        Ok(Self {
            session: Some(Session { app, phase: Phase::Running, window }),
        })
    }

    /// Run one update or advance an existing drain. Return from polling
    /// and end or abort any recording before returning from the closure.
    /// Never recursively enter this runner. A terminal result releases
    /// both owners before returning and subsequent calls fail with state.
    pub fn tick(&mut self, update: impl FnOnce(&mut A, &mut WindowBorrow<'_>) -> Result<Update, RenderError>) -> Result<Step<A::Output>, RenderError> {
        let session = self.session.as_mut().ok_or(RENDER_E_STATE)?;
        if matches!(session.phase, Phase::Running) {
            let error = match update(&mut session.app, &mut session.window.as_com_mut()) {
                Ok(Update::Continue) => return Ok(Step::Running),
                Ok(Update::Idle) => return Ok(Step::Idle),
                Ok(Update::RequestClose) => match session.app.on_close_requested() {
                    Ok(CloseDecision::Cancel) => return Ok(Step::Cancelled),
                    Ok(CloseDecision::Accept) => None,
                    Ok(_) => Some(NC_E_INVALID_ARG.into()),
                    Err(error) => Some(error),
                },
                Ok(Update::Complete) => None,
                Ok(_) => Some(NC_E_INVALID_ARG.into()),
                Err(error) => Some(error),
            };
            session.phase = Phase::Draining(error);
        }
        let Phase::Draining(first) = &mut session.phase else { unreachable!() };
        match session.app.drain(session.window.as_com_mut()) {
            Ok(Poll::Pending) => return Ok(Step::Draining),
            Ok(Poll::Ready(())) => {}
            Err(error) => {
                first.get_or_insert(error);
            }
        }
        let error = first.take();
        let mut session = self.session.take().expect("active session");
        let result = session.app.shutdown(session.window.as_com_mut());
        let result = match error {
            Some(error) => {
                drop(result);
                Err(error)
            }
            None => result.map(Step::Closed),
        };
        drop(session);
        result
    }
}

/// The host owns both exclusive COM objects. Only scheduling decisions and
/// status cross this boundary. Keep both providers loaded through release.
pub struct ApplicationSession(SingleWindow<Plugin>);

/// Private so callers cannot bypass initialization or take the application.
struct Plugin(ComBox<IApplicationAbi>);

impl ApplicationSession {
    /// Install both owners before init. On failure, partial application state
    /// is destroyed while its original window is still alive.
    pub fn new(window: ComBox<IPlatformWindowAbi>, app: ComBox<IApplicationAbi>) -> Result<Self, RenderError> {
        let mut session = Session {
            app: Plugin(app),
            phase: Phase::Running,
            window,
        };
        session.app.0.init(session.window.as_com_mut()).into_result()?;
        Ok(Self(SingleWindow { session: Some(session) }))
    }

    /// Supply elapsed seconds for one tick. A draining session only observes
    /// existing work. Yield to the host between pending drain attempts.
    pub fn tick(&mut self, elapsed_seconds: f64) -> Result<Step<()>, RenderError> {
        self.0.tick(|app, window| Ok(app.0.tick(window.as_com_mut(), elapsed_seconds).into_result()?))
    }
}

impl Application for Plugin {
    type Output = ();

    fn on_close_requested(&mut self) -> Result<CloseDecision, RenderError> {
        Ok(self.0.on_close_requested().into_result()?)
    }

    fn drain(&mut self, window: WindowBorrow<'_>) -> Result<Poll<()>, RenderError> {
        Ok(if self.0.drain(window).into_result()? {
            Poll::Ready(())
        } else {
            Poll::Pending
        })
    }

    fn shutdown(&mut self, window: WindowBorrow<'_>) -> Result<(), RenderError> {
        Ok(self.0.shutdown(window).into_result()?)
    }
}

/// A single-event mailbox for applications that ignore text. Every event
/// and its borrowed text are validated. Apps consuming text must instead
/// copy it in their own sink before returning.
pub struct WindowInput {
    /// The synchronous sink has no path back into the window.
    sink: ComArc<IInputSinkAbi>,
    /// A shared callback cannot hold an exclusive borrow of the caller.
    slot: Rc<Cell<Option<UiInput>>>,
}

impl WindowInput {
    /// Create one sink per application, outside the polling loop.
    pub fn new() -> Result<Self, NcStatus> {
        let slot = Rc::new(Cell::new(None));
        let sink = ComArc::try_new(InputSink { event: slot.clone() })?;
        Ok(Self { sink, slot })
    }

    /// Consume one queue position. Apply any accompanying input before
    /// deciding on Close. Oversized undelivered text also costs one poll.
    pub fn poll(&mut self, window: &IPlatformWindowWrapper) -> Result<(PollStatus, Option<UiInput>), NcStatus> {
        finish_poll(&self.slot, window.poll(self.sink.as_com_ref()))
    }
}

#[com_object(persist = false, interfaces(IInputSink))]
/// Synchronous platform callback. Validate and publish without rendering or polling.
struct InputSink {
    /// One callback per synchronous poll. The shared COM receiver must
    /// publish without borrowing the application or the window across dispatch.
    event: Rc<Cell<Option<UiInput>>>,
}
impl IInputSink for InputSink {
    /// Validate before publishing even when the application ignores the text payload.
    fn input(&self, event: UiInput, text: NcCopyFromBufferOffset<'_, u8>) -> ComResult<(), NcStatus> {
        if let Err(status) = event.validate(text) {
            return ComResult::Err(status);
        }
        if self.event.get().is_some() {
            return ComResult::Err(neocogi_com_sdk::NC_E_INVALID_ARG);
        }
        self.event.set(Some(event));
        ComResult::Ok(())
    }
}

/// Empty the callback slot even when polling fails. An oversized text
/// event is consumed without a callback, just like a non-input transition.
fn finish_poll(slot: &Cell<Option<UiInput>>, result: ComResult<PollStatus, NcStatus>) -> Result<(PollStatus, Option<UiInput>), NcStatus> {
    let event = slot.take();
    let status = match result {
        ComResult::Err(PLATFORM_E_INPUT_LIMIT) if event.is_none() => PollStatus::Event,
        other => other.into_result()?,
    };
    match status {
        PollStatus::Idle | PollStatus::Event | PollStatus::Close => Ok((status, event)),
        _ => Err(NC_E_INVALID_ARG),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Rejected calls from an independent producer cannot occupy the slot or replace pending input.
    #[test]
    fn mailbox_rejects_malformed_input_before_delivery() {
        let slot = Rc::new(Cell::new(None));
        let sink: ComArc<IInputSinkAbi> = ComArc::new(InputSink { event: slot.clone() });
        let key = |key, modifiers| {
            UiInput::Key(KeyStroke {
                key,
                action: KeyAction::Pressed { repeat: false },
                modifiers,
            })
        };
        let escape = key(KeyCode::Escape, 0);
        let send = |event, offset, text: &[u8]| sink.input(event, NcCopyFromBufferOffset::new(offset, text)).into_result();
        let bytes = vec![b'x'; MAX_TEXT_INPUT_BYTES + 1];
        for (event, offset, text) in [
            (key(KeyCode::Escape, 16), 0, &b""[..]),
            (key(KeyCode::Function(25), 0), 0, b""),
            (key(KeyCode::Character(0xd800), 0), 0, b""),
            (escape, 1, b""),
            (escape, 0, b"x"),
            (UiInput::Text, 1, b"x"),
            (UiInput::Text, 0, b"\xff"),
            (UiInput::Text, 0, bytes.as_slice()),
        ] {
            assert_eq!(send(event, offset, text), Err(NC_E_INVALID_ARG));
            assert_eq!(finish_poll(&slot, ComResult::Ok(PollStatus::Event)), Ok((PollStatus::Event, None)));
            send(escape, 0, b"").unwrap();
            assert_eq!(send(event, offset, text), Err(NC_E_INVALID_ARG));
            assert_eq!(slot.take(), Some(escape));
        }
        send(UiInput::Text, 0, &bytes[..MAX_TEXT_INPUT_BYTES]).unwrap();
        assert_eq!(slot.take(), Some(UiInput::Text));
    }

    /// A poll with no callback cannot replay the preceding event. A duplicate
    /// callback must leave the original value intact, even on error paths.
    #[test]
    fn mailbox_drains_exactly_one_input_per_poll() {
        let slot = Rc::new(Cell::new(None));
        let sink: ComArc<IInputSinkAbi> = ComArc::new(InputSink { event: slot.clone() });
        let send = |event| sink.input(event, NcCopyFromBufferOffset::new(0, b"")).into_result();
        let motion = UiInput::Pointer(Point { x: 3, y: 4 });
        send(motion).unwrap();
        assert_eq!(send(UiInput::Cancel), Err(neocogi_com_sdk::NC_E_INVALID_ARG));
        assert_eq!(finish_poll(&slot, ComResult::Ok(PollStatus::Event)), Ok((PollStatus::Event, Some(motion))));
        for result in [ComResult::Ok(PollStatus::Event), ComResult::Err(PLATFORM_E_INPUT_LIMIT)] {
            assert_eq!(finish_poll(&slot, result), Ok((PollStatus::Event, None)));
        }
        send(UiInput::PointerLeft).unwrap();
        assert_eq!(
            finish_poll(&slot, ComResult::Ok(PollStatus::Close)),
            Ok((PollStatus::Close, Some(UiInput::PointerLeft)))
        );
        send(motion).unwrap();
        assert_eq!(finish_poll(&slot, ComResult::Err(PLATFORM_E_INPUT_LIMIT)), Err(PLATFORM_E_INPUT_LIMIT));
        assert_eq!(slot.get(), None);
    }
}
