//! One standalone application owns one window for one run. The surrounding
//! host owns its service, loader and event clock. Embedders can continue to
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

/// Synchronous response to one delivered close request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseDecision {
    /// Stop ordinary updates permanently and begin draining.
    Accept,
    /// Consume this request and keep the same window and application.
    Cancel,
}

/// Result of one ordinary update, after releasing all window projections.
#[derive(Debug, PartialEq, Eq)]
pub enum Update<T> {
    /// Continue at the host's normal cadence.
    Continue(T),
    /// Ask the app before accepting an ordered user or host exit.
    RequestClose,
    /// Finish a controlled run, such as a completed capture tour.
    Complete,
}

/// The host schedules another tick for every outcome except closure or error.
#[derive(Debug, PartialEq, Eq)]
pub enum Step<T, O> {
    /// Value returned by an ordinary update.
    Running(T),
    /// The app vetoed this request. Resume on the next tick.
    Cancelled,
    /// Only completion work remains. Yield to the event loop.
    Draining,
    /// Application and window have been released.
    Closed(O),
}

/// Lifecycle hooks run locally in the application or its plugin. No trait
/// object is passed to Platform. Dropping a runner never calls these hooks.
pub trait Application {
    /// Detached results, such as a frame count, with no live session owners.
    type Output;

    /// Decide once per request, outside input delivery and recording.
    fn on_close_requested(&mut self) -> CloseDecision;

    /// Observe already issued work and detach callbacks. Do not poll input,
    /// prepare another frame or issue new work here. Return pending to yield
    /// (always yield on the Web). An error ends drain and leaves protection
    /// of any unproven GPU use to device teardown.
    fn drain(&mut self, _window: &mut IPlatformWindowWrapper) -> Result<Poll<()>, RenderError> {
        Ok(Poll::Ready(()))
    }

    /// Called once after drain ends, including on update or drain failure.
    /// Invalidate any destinations for late replies before returning.
    fn shutdown(&mut self) -> Result<Self::Output, RenderError>;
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
    pub fn tick<T>(
        &mut self,
        update: impl FnOnce(&mut A, &mut IPlatformWindowWrapper) -> Result<Update<T>, RenderError>,
    ) -> Result<Step<T, A::Output>, RenderError> {
        let session = self.session.as_mut().ok_or(RENDER_E_STATE)?;
        if matches!(session.phase, Phase::Running) {
            let error = match update(&mut session.app, &mut session.window) {
                Ok(Update::Continue(value)) => return Ok(Step::Running(value)),
                Ok(Update::RequestClose) => match session.app.on_close_requested() {
                    CloseDecision::Cancel => return Ok(Step::Cancelled),
                    CloseDecision::Accept => None,
                },
                Ok(Update::Complete) => None,
                Err(error) => Some(error),
            };
            session.phase = Phase::Draining(error);
        }
        let Phase::Draining(first) = &mut session.phase else { unreachable!() };
        match session.app.drain(&mut session.window) {
            Ok(Poll::Pending) => return Ok(Step::Draining),
            Ok(Poll::Ready(())) => {}
            Err(error) => {
                first.get_or_insert(error);
            }
        }
        let error = first.take();
        let mut session = self.session.take().expect("active session");
        let result = session.app.shutdown();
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
