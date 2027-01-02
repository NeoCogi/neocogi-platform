//! Exercise the standalone runner over the real generated host projections.
use super::*;
use neocogi_platform_contracts::render::app::*;
use std::{cell::RefCell, rc::Weak, task::Poll};

/// Records lifecycle events without retaining the host or device.
struct Trace {
    /// The host must still be alive at application destruction.
    host: Weak<()>,
    /// An external witness can inspect the trace even after shutdown.
    log: Rc<RefCell<Vec<&'static str>>>,
    /// User decisions and completion results are consumed once.
    decisions: std::vec::IntoIter<QuitDecision>,
    /// Return pending once before the final result.
    pending: bool,
    /// Inject a terminal error in one of the cleanup hooks.
    failure: Option<&'static str>,
}

impl Application for Trace {
    type Output = usize;
    fn on_quit_requested(&mut self) -> Result<QuitDecision, RenderError> {
        self.log.borrow_mut().push("decide");
        Ok(self.decisions.next().expect("unexpected close decision"))
    }
    fn drain(&mut self, mut host: HostBorrow<'_>) -> Result<Poll<()>, RenderError> {
        assert!(host.device().into_result().is_ok());
        self.log.borrow_mut().push("drain");
        if std::mem::take(&mut self.pending) {
            return Ok(Poll::Pending);
        }
        if self.failure == Some("drain") {
            return Err(RenderError::new(RENDER_E_BACKEND, "drain"));
        }
        Ok(Poll::Ready(()))
    }
    fn shutdown(&mut self, _: HostBorrow<'_>) -> Result<usize, RenderError> {
        self.log.borrow_mut().push("shutdown");
        if let Some(message) = self.failure {
            return Err(RenderError::new(RENDER_E_STATE, format!("shutdown after {message}")));
        }
        Ok(17)
    }
}

impl Drop for Trace {
    fn drop(&mut self) {
        // One sentinel belongs to the fixture and the other to the live host.
        assert_eq!(self.host.strong_count(), 2);
        self.log.borrow_mut().push("drop app");
    }
}

/// Each case owns a new pair of COM sentinels and a fresh trace.
#[derive(Default)]
struct Fixture {
    host: Rc<()>,
    device: Rc<()>,
    log: Rc<RefCell<Vec<&'static str>>>,
}
impl Fixture {
    fn open(&self, decisions: Vec<QuitDecision>, failure: Option<&'static str>) -> ApplicationRunner<Trace> {
        ApplicationRunner::new(owner(&self.host, &self.device), |host| {
            assert!(host.device().into_result().is_ok());
            Ok(Trace {
                host: Rc::downgrade(&self.host),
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
        assert_eq!(Rc::strong_count(&self.host), 1);
        assert_eq!(Rc::strong_count(&self.device), 1);
    }
}

fn unexpected(_: &mut Trace, _: &mut HostBorrow<'_>) -> Result<Update, RenderError> {
    panic!("update after acceptance")
}

#[test]
fn veto_preserves_the_host_and_order_until_a_fresh_request() {
    let fixture = Fixture::default();
    let mut run = fixture.open(vec![QuitDecision::Cancel, QuitDecision::Accept], None);
    let mut input = ["A", "close", "B", "present", "close"].into_iter();
    let mut address = None;
    let mut update = |app: &mut Trace, host: &mut HostBorrow<'_>| {
        let current = host.device().into_result()?.as_raw().object;
        assert_eq!(*address.get_or_insert(current), current);
        for e in input.by_ref() {
            app.log.borrow_mut().push(e);
            match e {
                "close" => return Ok(Update::RequestQuit),
                "present" => return Ok(Update::Continue),
                _ => {}
            }
        }
        panic!("missing close")
    };
    assert_eq!(run.tick(&mut update).unwrap(), Step::Cancelled);
    assert_eq!(fixture.log.borrow().as_slice(), ["A", "close", "decide"]);
    assert_eq!(run.tick(&mut update).unwrap(), Step::Running);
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
        let result = run.tick(|_, _| {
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
    let result = ApplicationRunner::<Trace>::new(owner(&fixture.host, &fixture.device), |_| Err(RENDER_E_BACKEND.into()));
    assert_eq!(result.err().unwrap().status, RENDER_E_BACKEND);
    fixture.check(&[]);
    drop(fixture.open(Vec::new(), None));
    fixture.check(&["drop app"]);
    let fixture = Fixture::default();
    let mut run = fixture.open(Vec::new(), None);
    assert_eq!(run.tick(|_, _| Ok(Update::Complete)).unwrap(), Step::Draining);
    drop(run);
    fixture.check(&["drain", "drop app"]);
}

/// Exercise the generated exclusive projection. Each callback gets a fresh
/// borrow of the same host and can reach the original device.
#[com_object(persist = false, interfaces(IApplication), ownership = exclusive)]
struct Client {
    trace: Trace,
    actions: std::vec::IntoIter<Update>,
}

impl IApplication for Client {
    fn init(&mut self, mut host: HostBorrow<'_>) -> ComResult<(), NcStatus> {
        assert!(host.device().into_result().is_ok());
        self.trace.log.borrow_mut().push("init");
        if self.trace.failure == Some("init") {
            return ComResult::Err(RENDER_E_BACKEND);
        }
        ComResult::Ok(())
    }

    fn tick(&mut self, mut host: HostBorrow<'_>, elapsed_seconds: f64) -> ComResult<Update, NcStatus> {
        assert!(host.device().into_result().is_ok());
        assert_eq!(elapsed_seconds, 0.125);
        self.trace.log.borrow_mut().push("tick");
        ComResult::Ok(self.actions.next().expect("tick during drain"))
    }

    fn on_quit_requested(&mut self) -> ComResult<QuitDecision, NcStatus> {
        if self.trace.failure == Some("close") {
            self.trace.log.borrow_mut().push("decide");
            return ComResult::Err(RENDER_E_OWNER);
        }
        self.trace.on_quit_requested().map_err(|e| e.status).into()
    }

    fn drain(&mut self, host: HostBorrow<'_>) -> ComResult<bool, NcStatus> {
        self.trace.drain(host).map(|state| state.is_ready()).map_err(|e| e.status).into()
    }

    fn shutdown(&mut self, mut host: HostBorrow<'_>) -> ComResult<(), NcStatus> {
        assert!(host.device().into_result().is_ok());
        self.trace.shutdown(host).map(|_| ()).map_err(|e| e.status).into()
    }
}

impl Fixture {
    fn plugin(&self, actions: Vec<Update>, failure: Option<&'static str>) -> Result<ApplicationSession, RenderError> {
        let client = Client {
            trace: Trace {
                host: Rc::downgrade(&self.host),
                log: self.log.clone(),
                decisions: vec![QuitDecision::Cancel, QuitDecision::Accept].into_iter(),
                pending: true,
                failure,
            },
            actions: actions.into_iter(),
        };
        ApplicationSession::new(owner(&self.host, &self.device), ComBox::new(client))
    }
}

#[test]
fn exclusive_application_uses_the_same_ordered_shutdown_as_a_linked_client() {
    let fixture = Fixture::default();
    let mut session = fixture
        .plugin(vec![Update::RequestQuit, Update::Idle, Update::Continue, Update::RequestQuit], None)
        .unwrap();
    for expected in [Step::Cancelled, Step::Idle, Step::Running, Step::Draining, Step::Closed(())] {
        assert_eq!(session.tick(0.125).unwrap(), expected);
    }
    assert_eq!(session.tick(0.125).unwrap_err().status, RENDER_E_STATE);
    fixture.check(&[
        "init", "tick", "decide", "tick", "tick", "tick", "decide", "drain", "drain", "shutdown", "drop app",
    ]);
}

#[test]
fn exclusive_application_failure_and_forced_release_preserve_order() {
    let fixture = Fixture::default();
    assert_eq!(fixture.plugin(vec![], Some("init")).err().unwrap().status, RENDER_E_BACKEND);
    fixture.check(&["init", "drop app"]);

    let fixture = Fixture::default();
    let mut session = fixture.plugin(vec![Update::RequestQuit], Some("close")).unwrap();
    assert_eq!(session.tick(0.125).unwrap(), Step::Draining);
    assert_eq!(session.tick(0.125).unwrap_err().status, RENDER_E_OWNER);
    fixture.check(&["init", "tick", "decide", "drain", "drain", "shutdown", "drop app"]);

    let fixture = Fixture::default();
    let mut session = fixture.plugin(vec![Update::Complete], None).unwrap();
    assert_eq!(session.tick(0.125).unwrap(), Step::Draining);
    drop(session);
    fixture.check(&["init", "tick", "drain", "drop app"]);
}

#[test]
fn unknown_actions_and_close_decisions_end_the_session() {
    for action in [Update::from_raw(255), Update::RequestQuit] {
        let fixture = Fixture::default();
        let mut run = fixture.open(vec![QuitDecision::from_raw(255)], None);
        assert_eq!(run.tick(|_, _| Ok(action)).unwrap(), Step::Draining);
        assert_eq!(run.tick(unexpected).unwrap_err().status, NC_E_INVALID_ARG);
    }
}
