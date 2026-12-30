//! Every submission belongs to the application until terminal observation.
//! Navigation can discard scene resources while its receipts remain here.
use super::*;
use neocogi_com_sdk::NC_E_OUT_OF_MEMORY;

/// At most two independent transfers and one final presentation.
const REPORTS: usize = 3;

/// Simulate delayed or failed observation without manipulating driver state.
#[cfg(feature = "test-support")]
#[derive(Clone, Copy, Default, PartialEq)]
pub enum Probe {
    /// Use the real queue.
    #[default]
    Normal,
    /// Hold all work at the front, including waits.
    Pending,
    /// Abort construction after a real successful first transfer.
    AbortPoster,
    /// Report a delayed failure when draining the next upload.
    FailUpload,
    /// Fail on the acceptance query. The real query must run on drain.
    FailClassification,
    /// Simulate a retry-shaped status after accepting a real submission.
    FailAccepted,
}

/// A result's role determines how to consume its successful completion.
#[derive(Clone, Copy)]
pub(super) enum Purpose {
    /// Print's initial pitched copy.
    PosterUpload,
    /// The remaining poster levels.
    PosterMips,
    /// One pixel on the most recently accepted Picking surface.
    PickRead,
    /// The batch's only presentation. Queries refer to its actual ordinal.
    Present { pass: u32, capture: Option<Size> },
}
impl Purpose {
    /// Name the operation even after the corresponding scene has gone.
    fn name(self) -> &'static str {
        match self {
            Self::PosterUpload => "unpack poster",
            Self::PosterMips => "generate poster mipmaps",
            Self::PickRead => "read picked ID",
            Self::Present { .. } => "present gallery",
        }
    }
}

/// Rejected work is immediately removed. Failed accepted work still
/// needs completion and may never turn into a recoverable busy status.
#[derive(Clone, Copy, PartialEq)]
enum State {
    /// Acceptance could not yet be read.
    Unknown,
    /// Accepted with an immediate failure.
    Failed,
    /// Accepted and ready for completion polling.
    Pending,
}

/// Store the box before inspecting its status, including transport failures.
struct Tracked {
    /// Selects the completion consumer.
    purpose: Purpose,
    /// Never dropped early for an accepted operation.
    work: Work,
    /// Unclassified reports stay live until drain can query acceptance.
    state: State,
}
/// One tick can submit setup or a read even without a presentation.
pub(super) struct Attempt {
    /// Results affect scene state only within this generation.
    generation: u64,
    /// Only applies to new submissions of this attempt.
    #[cfg(feature = "test-support")]
    probe: Probe,
    /// Reserved before inserting the attempt into the application queue.
    pending: VecDeque<Tracked>,
}
impl Attempt {
    /// A failed constructor can safely restart only before it issues work.
    pub(super) fn empty(&self) -> bool {
        self.pending.is_empty()
    }
    /// Check capacity before invoking the only code allowed to issue work.
    pub(super) fn submit(&mut self, purpose: Purpose, issue: impl FnOnce() -> Result<Work>) -> Result<()> {
        if self.pending.len() >= REPORTS {
            return Err(RENDER_E_STATE.into());
        }
        let work = issue()?;
        self.pending.push_back(Tracked { purpose, work, state: State::Unknown });
        let entry = self.pending.back_mut().unwrap();
        #[cfg(feature = "test-support")]
        if self.probe == Probe::FailClassification {
            return Err(RenderError::new(RENDER_E_BUSY, "classification"));
        }
        let accepted = entry
            .work
            .accepted()
            .into_result()
            .map_err(|e| RenderError::from(e).context("inspect gallery submission"))?;

        let result = check_outcome(&entry.work, purpose.name());
        if !accepted {
            self.pending.pop_back();
            return result.and(Err(RENDER_E_STATE.into()));
        }
        entry.state = State::Failed;
        result?;
        #[cfg(feature = "test-support")]
        if self.probe == Probe::FailAccepted {
            return Err(RenderError::new(RENDER_E_BUSY, "accepted"));
        }
        entry.state = State::Pending;
        #[cfg(feature = "test-support")]
        if self.probe == Probe::AbortPoster && matches!(purpose, Purpose::PosterUpload) {
            return Err(RenderError::new(RENDER_E_BUSY, "constructor"));
        }
        Ok(())
    }
    /// Once the device accepts a presentation, even a failed export is terminal.
    pub(super) fn can_retry(&self) -> bool {
        self.pending
            .iter()
            .all(|entry| entry.state == State::Pending && matches!(entry.purpose, Purpose::PosterUpload | Purpose::PosterMips))
    }
}
/// Terminal delivery still validates results but must not prepare more work.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Delivery {
    /// Ordinary updates and intermediate tour or screenshot waits.
    Running,
    /// No future recording is permitted, including after a fatal diagnostic.
    Terminal,
}

/// Bounded application-side admission, independent of native retirement.
#[derive(Default)]
pub(super) struct GalleryWork {
    /// Controlled observation points in the native integration harness.
    #[cfg(feature = "test-support")]
    pub(super) probe: Probe,
    /// The oldest pending operation determines when the next can be observed.
    attempts: VecDeque<Attempt>,
    /// Keep the first substantive diagnostic through all later cleanup.
    error: Option<RenderError>,
    /// A native screenshot blocks another draw until finish consumes it.
    image: Option<(Size, Vec<u8>)>,
}
impl GalleryWork {
    /// No setup or presentation still needs to be observed.
    pub(super) fn empty(&self) -> bool {
        self.attempts.is_empty()
    }
    /// A pending Picking attempt holds the version used for the next click.
    pub(super) fn blocked(&self, generation: u64, picking: bool) -> bool {
        self.error.is_some()
            || self.attempts.len() >= 2
            || self.image.is_some()
            || self.attempts.iter().any(|attempt| {
                (picking && attempt.generation == generation)
                    || attempt
                        .pending
                        .iter()
                        .any(|entry| matches!(entry.purpose, Purpose::Present { capture: Some(_), .. }))
            })
    }
    /// No outstanding attempt ever lives only in a fallible constructor.
    pub(super) fn reserve(&mut self, generation: u64) -> Result<&mut Attempt> {
        if self.blocked(generation, false) {
            return Err(RENDER_E_BUSY.into());
        }
        self.attempts.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        let mut pending = VecDeque::new();
        pending.try_reserve_exact(REPORTS).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.attempts.push_back(Attempt {
            generation,
            pending,
            #[cfg(feature = "test-support")]
            probe: self.probe,
        });
        Ok(self.attempts.back_mut().unwrap())
    }
    /// Also used after early exits, including stale window preparation.
    pub(super) fn discard_empty(&mut self) {
        if self.attempts.back().is_some_and(|a| a.pending.is_empty()) {
            self.attempts.pop_back();
        }
    }
    /// Stop issuing immediately. Subsequent observations still drain the queue.
    pub(super) fn fail(&mut self, error: RenderError) -> RenderError {
        self.error.get_or_insert(error).clone()
    }
    /// Drain in issue order. A poll or classification transport failure
    /// leaves the front intact for the next drain or device teardown.
    fn drain(&mut self, d: &mut Window, active: &mut Option<(u64, Exhibit)>, timeout: u64, mode: Delivery) -> Result<()> {
        while let Some(attempt) = self.attempts.front_mut() {
            let Some(entry) = attempt.pending.front_mut() else {
                self.attempts.pop_front();
                continue;
            };
            if entry.state == State::Unknown {
                if !entry.work.accepted().into_result()? {
                    attempt.pending.pop_front();
                    continue;
                }
                entry.state = State::Pending;
            }
            let mut queue = d.completion().into_result()?;
            let work = entry.work.as_com_ref();
            let state = if timeout == 0 { queue.poll(work) } else { queue.wait(work, timeout) }.into_result()?;
            #[cfg(feature = "test-support")]
            let state = if self.probe == Probe::Pending { GpuCompletion::Pending } else { state };
            match state {
                GpuCompletion::Pending if timeout == 0 => break,
                GpuCompletion::Pending => return Err(RenderError::new(RENDER_E_BUSY, "Gallery completion timed out")),
                GpuCompletion::Failed | GpuCompletion::Complete => {}
                _ => return Err(RENDER_E_STATE.into()),
            }
            let report = queue.completion_result(work).into_result()?;
            let delivery = if self.error.is_some() { Delivery::Terminal } else { mode };
            let result = check_outcome(&report, entry.purpose.name()).and_then(|()| {
                if state != GpuCompletion::Complete {
                    return Err(RENDER_E_BACKEND.into());
                }
                #[cfg(feature = "test-support")]
                if self.probe == Probe::FailUpload && matches!(entry.purpose, Purpose::PosterUpload) {
                    return Err(RenderError::new(RENDER_E_BACKEND, "delayed upload"));
                }
                let scene = active.as_mut().filter(|(g, _)| *g == attempt.generation).map(|(_, s)| s);
                match entry.purpose {
                    Purpose::Present { pass, capture } => {
                        if let Some(size) = capture {
                            self.image = Some((size, gpu::readback(d, &entry.work, rgba_bytes(size)?)?));
                        }
                        if let Some(scene) = scene {
                            scene.completed(d, &entry.work, pass, delivery)?;
                        }
                    }
                    Purpose::PickRead => {
                        if let Some(Exhibit::Picking(scene)) = scene {
                            scene.picked(d, &entry.work, delivery)?;
                        }
                    }
                    Purpose::PosterUpload | Purpose::PosterMips => {}
                }
                Ok(())
            });
            if let Err(e) = result {
                self.error.get_or_insert(e);
            }
            attempt.pending.pop_front();
        }
        Ok(())
    }
    /// An observed failure transfers control to terminal drain immediately.
    pub(super) fn progress(&mut self, d: &mut Window, active: &mut Option<(u64, Exhibit)>) -> Result<()> {
        if let Err(e) = self.drain(d, active, 0, Delivery::Running) {
            return Err(self.fail(e));
        }
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        Ok(())
    }
    /// Wait at most five seconds per item. Keep all unproven owners on timeout.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn finish(&mut self, d: &mut Window, active: &mut Option<(u64, Exhibit)>) -> Result<Option<(Size, Vec<u8>)>> {
        if let Err(e) = self.drain(d, active, 5_000_000_000, Delivery::Running) {
            return Err(self.fail(e));
        }
        if let Some(e) = &self.error {
            return Err(e.clone());
        }
        Ok(self.image.take())
    }
    /// Native teardown has a bounded wait per receipt. A browser must get
    /// back to the event loop before its fence or query can make progress.
    pub(super) fn retire(&mut self, d: &mut Window, active: &mut Option<(u64, Exhibit)>) -> Result<Poll<()>> {
        let timeout = if cfg!(target_arch = "wasm32") { 0 } else { 5_000_000_000 };
        if let Err(error) = self.drain(d, active, timeout, Delivery::Terminal) {
            return Err(self.fail(error));
        }
        if !self.empty() {
            return Ok(Poll::Pending);
        }
        if let Some(error) = self.error.take() {
            return Err(error);
        }
        Ok(Poll::Ready(()))
    }
    /// Only the detached bytes can escape the running session.
    pub(super) fn take_capture(&mut self) -> Option<(Size, Vec<u8>)> {
        self.image.take()
    }
    /// Include setup-only and read-only attempts in the test count.
    #[cfg(feature = "test-support")]
    pub(super) fn reports(&self) -> usize {
        self.attempts.iter().map(|a| a.pending.len()).sum()
    }
    /// Test the admission rule without forcing GPU progress.
    #[cfg(feature = "test-support")]
    pub(super) fn outstanding(&self) -> usize {
        self.attempts.len()
    }
}
