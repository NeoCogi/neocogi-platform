//! Exercise the standalone runner over the real generated window projections.
use super::*;
use neocogi_platform_contracts::render::app::*;
use std::{cell::RefCell, rc::Weak, task::Poll};

/// Records lifecycle events without retaining the window or device.
struct Trace {
    /// The window must still be alive at application destruction.
    window: Weak<()>,
    /// An external witness can inspect the trace even after shutdown.
    log: Rc<RefCell<Vec<&'static str>>>,
    /// User decisions and completion results are consumed once.
    decisions: std::vec::IntoIter<CloseDecision>,
    /// Return pending once before the final result.
    pending: bool,
    /// Inject a terminal error in one of the cleanup hooks.
    failure: Option<&'static str>,
}

impl Application for Trace {
    type Output = usize;
    fn on_close_requested(&mut self) -> CloseDecision {
        self.log.borrow_mut().push("decide");
        self.decisions.next().expect("unexpected close decision")
    }
    fn drain(&mut self, window: &mut IPlatformWindowWrapper) -> Result<Poll<()>, RenderError> {
        assert!(window.device().into_result().is_ok());
        self.log.borrow_mut().push("drain");
        if std::mem::take(&mut self.pending) {
            return Ok(Poll::Pending);
        }
        if self.failure == Some("drain") {
            return Err(RenderError::new(RENDER_E_BACKEND, "drain"));
        }
        Ok(Poll::Ready(()))
    }
    fn shutdown(&mut self) -> Result<usize, RenderError> {
        self.log.borrow_mut().push("shutdown");
        if let Some(message) = self.failure {
            return Err(RenderError::new(RENDER_E_STATE, format!("shutdown after {message}")));
        }
        Ok(17)
    }
}

impl Drop for Trace {
    fn drop(&mut self) {
        // One sentinel belongs to the fixture and the other to the live window.
        assert_eq!(self.window.strong_count(), 2);
        self.log.borrow_mut().push("drop app");
    }
}

/// Each case owns a new pair of COM sentinels and a fresh trace.
#[derive(Default)]
struct Fixture {
    window: Rc<()>,
    device: Rc<()>,
    log: Rc<RefCell<Vec<&'static str>>>,
}
impl Fixture {
    fn open(&self, decisions: Vec<CloseDecision>, failure: Option<&'static str>) -> SingleWindow<Trace> {
        SingleWindow::new(owner(&self.window, &self.device), |window| {
            assert!(window.device().into_result().is_ok());
            Ok(Trace {
                window: Rc::downgrade(&self.window),
                log: self.log.clone(),
                decisions: decisions.into_iter(),
                pending: true,
                failure,
            })
        })
        .unwrap()
    }
    fn check(&self, expected: &[&str]) {
        assert_eq!(self.log.borrow().as_slice(), expected);
        assert_eq!(Rc::strong_count(&self.window), 1);
        assert_eq!(Rc::strong_count(&self.device), 1);
    }
}

fn unexpected(_: &mut Trace, _: &mut IPlatformWindowWrapper) -> Result<Update<()>, RenderError> {
    panic!("update after acceptance")
}

#[test]
fn veto_preserves_the_window_and_order_until_a_fresh_request() {
    let fixture = Fixture::default();
    let mut run = fixture.open(vec![CloseDecision::Cancel, CloseDecision::Accept], None);
    let mut input = ["A", "close", "B", "present", "close"].into_iter();
    let mut address = None;
    let mut update = |app: &mut Trace, window: &mut IPlatformWindowWrapper| {
        let current = window.device().into_result()?.as_raw().object;
        assert_eq!(*address.get_or_insert(current), current);
        for e in input.by_ref() {
            app.log.borrow_mut().push(e);
            match e {
                "close" => return Ok(Update::RequestClose),
                "present" => return Ok(Update::Continue(())),
                _ => {}
            }
        }
        panic!("missing close")
    };
    assert_eq!(run.tick(&mut update).unwrap(), Step::Cancelled);
    assert_eq!(fixture.log.borrow().as_slice(), ["A", "close", "decide"]);
    assert_eq!(run.tick(&mut update).unwrap(), Step::Running(()));
    assert_eq!(run.tick(update).unwrap(), Step::Draining);
    assert_eq!(run.tick(unexpected).unwrap(), Step::Closed(17));
    assert_eq!(run.tick(unexpected).unwrap_err().status, RENDER_E_STATE);
    fixture.check(&[
        "A", "close", "decide", "B", "present", "close", "decide", "drain", "drain", "shutdown", "drop app",
    ]);
}

#[test]
fn completion_and_failures_bypass_veto_and_preserve_first_error() {
    for (update, failure, expected) in [
        (false, None, None),
        (false, Some("shutdown"), Some("shutdown after shutdown")),
        (false, Some("drain"), Some("drain")),
        (true, Some("drain"), Some("update")),
    ] {
        let fixture = Fixture::default();
        let mut run = fixture.open(Vec::new(), failure);
        let result = run.tick::<()>(|_, _| {
            if update {
                Err(RenderError::new(RENDER_E_BACKEND, "update"))
            } else {
                Ok(Update::Complete)
            }
        });
        assert_eq!(result.unwrap(), Step::Draining);
        let result = run.tick(unexpected);
        match expected {
            Some(text) => assert_eq!(result.unwrap_err().message, text),
            None => assert_eq!(result.unwrap(), Step::Closed(17)),
        }
        assert_eq!(run.tick(unexpected).unwrap_err().status, RENDER_E_STATE);
        fixture.check(&["drain", "drain", "shutdown", "drop app"]);
    }
}

#[test]
fn failed_initialization_and_forced_release_invoke_no_hooks() {
    let fixture = Fixture::default();
    let result = SingleWindow::<Trace>::new(owner(&fixture.window, &fixture.device), |_| Err(RENDER_E_BACKEND.into()));
    assert_eq!(result.err().unwrap().status, RENDER_E_BACKEND);
    fixture.check(&[]);
    drop(fixture.open(Vec::new(), None));
    fixture.check(&["drop app"]);
    let fixture = Fixture::default();
    let mut run = fixture.open(Vec::new(), None);
    assert_eq!(run.tick::<()>(|_, _| Ok(Update::Complete)).unwrap(), Step::Draining);
    drop(run);
    fixture.check(&["drain", "drop app"]);
}
