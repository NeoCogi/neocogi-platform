//! Completion is observed through the exclusive device. A public submission
//! contains an immutable acceptance report and no native destruction authority.
use super::*;
use crate::gpu::native::Fence;
use neocogi_com_sdk::INcStringAbi;

/// A window operation consumes exactly one receipt and acquires at most once.
pub(super) enum Window<'a> {
    /// Host pass and its caller-provided block stream.
    Draw(GpuPassInfo, ComRef<'a, IRenderStreamAbi>),
    /// Independent transfer whose only block is constructed by this device.
    Blit(ComRef<'a, IRenderSurfaceAbi>, GpuBlit),
}

/// Bounds both unobserved GPU work and retained user results on one device.
const MAX_SUBMISSIONS: usize = 64;

#[com_object(persist = false, interfaces(IGpuSubmission), ownership = exclusive)]
/// The unique lifetime token prevents object address reuse from authenticating old work.
struct Receipt {
    /// Immutable even if a device is lost after issue.
    immediate: ComArc<IRenderOutcomeAbi>,
    /// Sole strong reference to this registration.
    _lifetime: Rc<Report>,
    /// Registration is independent of the immediate status code.
    accepted: bool,
}
/// A preallocated receipt cannot know about late issue failures until
/// native issue returns. The queue sets this once before returning it.
type Report = std::cell::OnceCell<ComArc<IRenderOutcomeAbi>>;
impl IRenderOutcome for Receipt {
    fn status(&self) -> ComResult<i32, NcStatus> {
        self._lifetime.get().unwrap_or(&self.immediate).status()
    }
    fn message(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        self._lifetime.get().unwrap_or(&self.immediate).message()
    }
}
impl IGpuSubmission for Receipt {
    fn accepted(&self) -> ComResult<bool, NcStatus> {
        ComResult::Ok(self.accepted)
    }
}

/// Only a pending submission may change its public completion result.
enum State<F> {
    /// No completion proof yet.
    Pending(F),
    /// The driver proved completion and released its fence.
    Complete,
    /// Preserve the original diagnostic. A failed wait alone need not prove
    /// that the driver has finished accessing the fence.
    Failed(ComArc<IRenderOutcomeAbi>, Option<F>),
}
impl<F: Fence> State<F> {
    /// Poll at most once. Never reissue the operation or overwrite its first failure.
    fn advance(
        &mut self,
        timeout_ns: u64,
        result: Option<&mut transfer::Readback>,
        queries: &mut query::Results,
        fallback: &ComArc<IRenderOutcomeAbi>,
    ) -> GpuCompletion {
        match self {
            Self::Complete => GpuCompletion::Complete,
            Self::Failed(..) => GpuCompletion::Failed,
            Self::Pending(fence) => match fence.wait(timeout_ns) {
                Ok(false) => GpuCompletion::Pending,
                Ok(true) => {
                    // Availability can trail the queue fence in a browser.
                    // Resolve the one-shot pixel map only after all queries.
                    match queries.resolve() {
                        Ok(false) => return GpuCompletion::Pending,
                        Ok(true) => {}
                        Err(error) => {
                            *queries = Default::default();
                            *self = Self::Failed(try_operation_error(failure(error)).unwrap_or_else(|_| fallback.clone()), None);
                            return GpuCompletion::Failed;
                        }
                    }
                    if let Some(bytes) = result.and_then(transfer::Readback::staging)
                        && let Err(error) = fence.resolve_pixels(bytes)
                    {
                        // The GPU has finished. No further wait can repair
                        // a failed map, so release its staging immediately.
                        *queries = Default::default();
                        *self = Self::Failed(try_operation_error(failure(error)).unwrap_or_else(|_| fallback.clone()), None);
                        return GpuCompletion::Failed;
                    }
                    *self = Self::Complete;
                    GpuCompletion::Complete
                }
                Err(error) => {
                    let report = try_operation_error(failure(error)).unwrap_or_else(|_| fallback.clone());
                    let Self::Pending(fence) = std::mem::replace(self, Self::Complete) else {
                        unreachable!()
                    };
                    *self = Self::Failed(report, Some(fence));
                    GpuCompletion::Failed
                }
            },
        }
    }
    /// Maintenance may retry proof after failure without changing the outcome.
    fn retired(&mut self, result: Option<&mut transfer::Readback>, queries: &mut query::Results, fallback: &ComArc<IRenderOutcomeAbi>) -> bool {
        match self {
            Self::Failed(_, held) => {
                if held.as_mut().is_some_and(|f| f.wait(0) == Ok(true)) {
                    *queries = Default::default();
                    *held = None;
                }
                held.is_none()
            }
            _ => {
                self.advance(0, result, queries, fallback);
                matches!(self, Self::Complete | Self::Failed(_, None))
            }
        }
    }
}

/// The device authenticates a live receipt by address and lifetime together.
struct Work<F> {
    /// Canonical COM identity, never dereferenced.
    address: usize,
    /// Expires on the last public release even if the address gets recycled.
    lifetime: Weak<Report>,
    /// Reserved before any native operation for asynchronous fault reporting.
    fallback: ComArc<IRenderOutcomeAbi>,
    /// Device-owned driver proof and terminal result.
    state: State<F>,
    /// An immutable result remains available until the caller drops its receipt.
    result: Option<transfer::Readback>,
    /// Independent of the optional capture on the same submission.
    queries: query::Results,
}

/// A reserved slot and unique public lifetime. While this is outstanding
/// the exclusive device may retire work but must not start another issue.
pub(super) struct Reservation {
    /// Prepared success object, still invisible to application code.
    receipt: ComBox<IGpuSubmissionAbi>,
    /// Authentication expires when the receipt is released.
    marker: Weak<Report>,
    /// Reserved query storage moves to the queue only on acceptance.
    pub(super) queries: query::Results,
}
/// Failed immediate outcomes never enter the completion table.
pub(super) fn rejected(error: RenderError) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
    ComBox::try_new(Receipt {
        immediate: operation_result(Err(error)),
        _lifetime: Rc::new(Report::new()),
        accepted: false,
    })
}

/// The receipt and its private result share a completion boundary.
pub(super) type Payload<F> = (F, Option<transfer::Readback>);

/// Small bounded table. Entries remain here after early release until retirement.
pub(super) struct Queue<F>(Vec<Work<F>>, Option<ComArc<IRenderOutcomeAbi>>);
impl<F: Fence> Queue<F> {
    /// A device with no submissions needs no allocation.
    pub(super) fn new() -> Self {
        Self(Vec::new(), None)
    }

    /// Allocate the return object and table space before issuing any work.
    #[cfg(test)]
    pub(super) fn issue(
        &mut self,
        success: &ComArc<IRenderOutcomeAbi>,
        issue: impl FnOnce() -> Result<F, RenderError>,
    ) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.issue_result(success, |_, _| issue().map(|fence| (fence, None)))
    }

    /// All registration capacity and the success receipt exist before
    /// issue. After acceptance only infallible moves remain.
    pub(super) fn issue_result(
        &mut self,
        success: &ComArc<IRenderOutcomeAbi>,
        issue: impl FnOnce(usize, &mut Option<Payload<F>>) -> Result<(F, Option<transfer::Readback>), RenderError>,
    ) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        let Some(reservation) = self.reserve(success)? else {
            return rejected(RENDER_E_BUSY.into());
        };
        let mut failed = None;
        match issue(self.pixel_bytes(), &mut failed) {
            Err(error) if failed.is_some() => Ok(self.failed(reservation, error, failed.unwrap())),
            result => self.register(reservation, result),
        }
    }
    /// The trusted host has no delegated resource account. Bound all
    /// retained pixel results together, including abandoned pending copies.
    pub(super) fn pixel_bytes(&self) -> usize {
        self.0
            .iter()
            .filter_map(|entry| match &entry.result {
                Some(transfer::Readback::Pixels(bytes)) => Some(bytes.len()),
                _ => None,
            })
            .sum()
    }
    /// Reserve both public ownership and device bookkeeping before any
    /// acquisition, swap, or other externally visible operation.
    pub(super) fn reserve(&mut self, success: &ComArc<IRenderOutcomeAbi>) -> Result<Option<Reservation>, NcStatus> {
        self.maintain();
        if self.0.len() == MAX_SUBMISSIONS {
            return Ok(None);
        }
        // The first reservation builds one immutable fallback per device.
        // All subsequent terminal errors can be reported without allocating
        // another COM object if the detailed report cannot be constructed.
        if self.1.is_none() {
            self.1 = Some(try_operation_error(RenderError::new(
                RENDER_E_BACKEND,
                "GPU operation failed and diagnostic storage is unavailable",
            ))?);
        }
        #[cfg(test)]
        crate::gpu::testing::reservation()?;
        self.0.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        let lifetime = Rc::new(Report::new());
        let marker = Rc::downgrade(&lifetime);
        let receipt = ComBox::try_new(Receipt {
            immediate: success.clone(),
            _lifetime: lifetime,
            accepted: true,
        })?;
        Ok(Some(Reservation {
            receipt,
            marker,
            queries: Default::default(),
        }))
    }
    /// On acceptance the reserved slot needs no further allocation.
    pub(super) fn register(
        &mut self,
        reservation: Reservation,
        result: Result<(F, Option<transfer::Readback>), RenderError>,
    ) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        let Reservation { receipt, marker, queries } = reservation;
        match result {
            Ok((fence, result)) => {
                self.0.push(Work {
                    address: receipt.as_raw().object as usize,
                    lifetime: marker,
                    state: State::Pending(fence),
                    fallback: self.1.as_ref().unwrap().clone(),
                    queries,
                    result,
                });
                Ok(receipt)
            }
            Err(error) => rejected(error),
        }
    }
    /// Once issue has started, the receipt remains registered even on
    /// terminal failure. A late extent change cannot authorize replay.
    pub(super) fn failed(&mut self, reservation: Reservation, mut error: RenderError, (fence, result): Payload<F>) -> ComBox<IGpuSubmissionAbi> {
        if matches!(error.status, RENDER_E_WINDOW_RETRY | RENDER_E_BUSY) {
            error.status = RENDER_E_BACKEND;
        }
        let Reservation { receipt, marker, queries } = reservation;
        let report = try_operation_error(error).unwrap_or_else(|_| self.1.as_ref().unwrap().clone());
        let _ = marker.upgrade().expect("unreleased receipt").set(report.clone());
        self.0.push(Work {
            address: receipt.as_raw().object as usize,
            lifetime: marker,
            state: State::Failed(report, Some(fence)),
            fallback: self.1.as_ref().unwrap().clone(),
            queries,
            result,
        });
        receipt
    }
    /// A foreign implementation cannot authorize itself via callback data.
    fn lookup(&mut self, work: ComRef<'_, IGpuSubmissionAbi>) -> Result<&mut Work<F>, NcStatus> {
        let address = work.as_raw().object as usize;
        self.0
            .iter_mut()
            .find(|entry| entry.address == address && entry.lifetime.strong_count() != 0)
            .ok_or(RENDER_E_OWNER)
    }
    /// A zero timeout is valid on all targets, including a browser's main thread.
    pub(super) fn wait(&mut self, work: ComRef<'_, IGpuSubmissionAbi>, timeout_ns: u64) -> Result<GpuCompletion, NcStatus> {
        let entry = self.lookup(work)?;
        #[cfg(target_arch = "wasm32")]
        if timeout_ns != 0 {
            return Err(RENDER_E_UNSUPPORTED);
        }
        Ok(entry.state.advance(timeout_ns, entry.result.as_mut(), &mut entry.queries, &entry.fallback))
    }
    /// Enqueue a dependency without a CPU wait or a change in observed status.
    pub(super) fn wait_gpu(&mut self, work: ComRef<'_, IGpuSubmissionAbi>) -> Result<(), NcStatus> {
        match &self.lookup(work)?.state {
            State::Pending(fence) => fence.wait_gpu().map_err(|_| RENDER_E_BACKEND),
            State::Complete => Ok(()),
            State::Failed(..) => Err(RENDER_E_BACKEND),
        }
    }
    /// Read a previously observed result without polling the driver.
    pub(super) fn outcome(&mut self, work: ComRef<'_, IGpuSubmissionAbi>, success: &ComArc<IRenderOutcomeAbi>) -> Result<ComArc<IRenderOutcomeAbi>, NcStatus> {
        match &self.lookup(work)?.state {
            State::Pending(_) => Err(RENDER_E_BUSY),
            State::Complete => Ok(success.clone()),
            State::Failed(result, _) => Ok(result.clone()),
        }
    }
    /// Only a successful terminal proof makes individual results observable.
    pub(super) fn query_result(&mut self, work: ComRef<'_, IGpuSubmissionAbi>, index: GpuResultIndex) -> Result<u64, NcStatus> {
        let entry = self.lookup(work)?;
        match &entry.state {
            State::Pending(_) => Err(RENDER_E_BUSY),
            State::Failed(..) => Err(RENDER_E_BACKEND),
            State::Complete => entry.queries.at(index)?.get(index),
        }
    }
    /// Only completed occurrences may lend their immutable output storage.
    pub(super) fn feedback(
        &mut self,
        work: ComRef<'_, IGpuSubmissionAbi>,
        index: GpuResultIndex,
        slot: u32,
    ) -> Result<&crate::gpu::feedback::Output, NcStatus> {
        let entry = self.lookup(work)?;
        match &entry.state {
            State::Pending(_) => Err(RENDER_E_BUSY),
            State::Failed(..) => Err(RENDER_E_BACKEND),
            State::Complete => entry.queries.at(index)?.output(index, slot),
        }
    }
    /// Inspect a completed result without driving the native queue or revisiting the source.
    pub(super) fn readback(&mut self, work: ComRef<'_, IGpuSubmissionAbi>, output: neocogi_com_sdk::NcOutputWriter<'_, u8>) -> Result<(), NcStatus> {
        let entry = self.lookup(work)?;
        match &entry.state {
            State::Pending(_) => Err(RENDER_E_BUSY),
            State::Failed(..) => Err(RENDER_E_BACKEND),
            State::Complete => entry.result.as_ref().ok_or(RENDER_E_STATE)?.read(output),
        }
    }
    /// A live handle pins its outcome. An unfinished operation pins its proof.
    pub(super) fn maintain(&mut self) {
        self.0.retain_mut(|entry| {
            let retired = entry.state.retired(entry.result.as_mut(), &mut entry.queries, &entry.fallback);
            if retired && matches!(entry.state, State::Failed(..)) {
                // Unreadable staging still counts toward the shared byte
                // ceiling until the private proof actually retires.
                entry.result = None;
            }
            !retired || entry.lifetime.strong_count() != 0
        });
    }
}

impl<B: NativeResources, D: Driver<B>> Device<B, D> {
    /// Insert a fence after all earlier work, outside a recording scope.
    pub(super) fn insert_fence(&mut self) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.work.issue_result(&self.success, |_, issued| {
            self.render.require_idle()?;
            let fence = transfer::issue(issued, &mut self.driver, |driver, state| driver.fence(state).map_err(failure))?;
            Ok((transfer::SubmissionFence::standalone(fence), None))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::{endpoint::fixture::TestDevice, testing};
    use neocogi_com_sdk::NC_OK;

    /// Exercise the optional projection and all ownership checks across generated COM dispatch.
    #[test]
    fn submission_is_device_local_and_repeatable() {
        let mut device = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();
        let mut other = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();
        let handle = device.completion().fence_result().into_result().unwrap();
        assert_eq!(handle.status().into_result(), Ok(NC_OK.code()));
        let work = handle.as_com_ref();
        let index = GpuResultIndex {
            pass_index: 0,
            block_index: 0,
            operation: 0,
        };
        assert_eq!(other.completion().query_result(work, index).into_result(), Err(RENDER_E_OWNER));
        assert_eq!(device.completion().query_result(work, index).into_result(), Err(RENDER_E_BUSY));
        assert_eq!(other.completion().poll(work).into_result(), Err(RENDER_E_OWNER));
        assert_eq!(other.completion().wait_gpu(work).into_result(), Err(RENDER_E_OWNER));
        assert_eq!(other.completion().completion_result(work).into_result().err(), Some(RENDER_E_OWNER));
        device.completion().wait_gpu(work).into_result().unwrap();
        assert_eq!(device.completion().wait(work, 0).into_result(), Ok(GpuCompletion::Pending));
        assert_eq!(device.completion().completion_result(work).into_result().err(), Some(RENDER_E_BUSY));
        assert_eq!(device.completion().poll(work).into_result(), Ok(GpuCompletion::Complete));
        assert_eq!(
            device.completion().query_result(work, index).into_result(),
            Err(neocogi_com_sdk::NC_E_OUT_OF_RANGE)
        );
        let result = device.completion().completion_result(work).into_result().unwrap();
        assert_eq!(result.status().into_result(), Ok(NC_OK.code()));
        device.maintain_result().into_result().unwrap();
        assert_eq!(device.completion().poll(work).into_result(), Ok(GpuCompletion::Complete));
        assert_eq!(
            device.completion().query_result(work, index).into_result(),
            Err(neocogi_com_sdk::NC_E_OUT_OF_RANGE)
        );
        assert_eq!(identity(&device.completion().completion_result(work).into_result().unwrap()), identity(&result));
        device.completion().wait_gpu(work).into_result().unwrap();
        drop(device);
        assert_eq!(handle.status().into_result(), Ok(NC_OK.code()));
    }

    /// Only a failed operation has no table entry. An accepted submission that
    /// later fails retains its diagnostic and driver ownership independently.
    #[test]
    fn rejected_and_failed_submissions_have_distinct_lifetimes() {
        struct Fault(Rc<()>);
        impl Fence for Fault {
            fn wait(&mut self, _: u64) -> Result<bool, String> {
                if Rc::strong_count(&self.0) > 1 {
                    Err("post-issue failure".into())
                } else {
                    Ok(true)
                }
            }
            fn wait_gpu(&self) -> Result<(), String> {
                Ok(())
            }
        }
        let success = operation_result(Ok(()));
        let mut queue = Queue::<Fault>::new();
        let rejected = queue.issue(&success, || Err(RENDER_E_STATE.into())).unwrap();
        assert_eq!(rejected.status().into_result(), Ok(RENDER_E_STATE.code()));
        assert_eq!(queue.wait(rejected.as_com_ref(), 0), Err(RENDER_E_OWNER));
        assert!(queue.0.is_empty());
        let held = Rc::new(());
        let handle = queue.issue(&success, || Ok(Fault(held.clone()))).unwrap();
        let work = handle.as_com_ref();
        assert_eq!(queue.wait(work, 0), Ok(GpuCompletion::Failed));
        let failure = queue.outcome(work, &success).unwrap();
        assert_eq!(failure.status().into_result(), Ok(RENDER_E_BACKEND.code()));
        assert_eq!(queue.wait_gpu(work), Err(RENDER_E_BACKEND));
        queue.maintain();
        assert_eq!(queue.wait(work, 0), Ok(GpuCompletion::Failed));
        assert_eq!(handle.status().into_result(), Ok(NC_OK.code()));
        assert_eq!(identity(&queue.outcome(work, &success).unwrap()), identity(&failure));
        drop(handle);
        queue.maintain();
        assert_eq!(Rc::strong_count(&held), 2);
        drop(held);
        queue.maintain();
        assert!(queue.0.is_empty());
    }

    /// A signalled copy can still fail to map. Never expose a copied prefix,
    /// re-run the map or retain a fence that is already safe to destroy.
    #[test]
    fn failed_pixel_resolution_is_terminal() {
        struct InvalidMap(Rc<()>);
        impl Fence for InvalidMap {
            fn resolve_pixels(&mut self, bytes: &mut [u8]) -> Result<(), String> {
                assert_eq!(Rc::strong_count(&self.0), 2);
                bytes[0] = 1;
                Err("discarded mapping".into())
            }
            fn wait(&mut self, _: u64) -> Result<bool, String> {
                Ok(true)
            }
            fn wait_gpu(&self) -> Result<(), String> {
                Ok(())
            }
        }
        let success = operation_result(Ok(()));
        let mut queue = Queue::new();
        let token = Rc::new(());
        let receipt = queue
            .issue_result(&success, |retained, _| {
                assert_eq!(retained, 0);
                Ok((InvalidMap(token.clone()), Some(transfer::Readback::Pixels(vec![0; 4]))))
            })
            .unwrap();
        let work = receipt.as_com_ref();
        assert_eq!(queue.wait(work, 0), Ok(GpuCompletion::Failed));
        assert_eq!(Rc::strong_count(&token), 1);
        let failure = queue.outcome(work, &success).unwrap();
        assert_eq!(failure.status().into_result(), Ok(RENDER_E_BACKEND.code()));
        queue.maintain();
        assert_eq!(queue.wait(work, 1), Ok(GpuCompletion::Failed));
        assert_eq!(identity(&failure), identity(&queue.outcome(work, &success).unwrap()));
        let mut out = [0u8; 4];
        let mut written = 0;
        // SAFETY: four writable u8 slots and a distinct count live past this call.
        let writer = unsafe { neocogi_com_sdk::NcOutputWriter::<u8>::from_raw(0, out.as_mut_ptr(), 4, &mut written) }.unwrap();
        assert_eq!(queue.readback(work, writer), Err(RENDER_E_BACKEND));
        assert_eq!((written, out), (0, [0; 4]));
        drop(receipt);
        queue.maintain();
        assert!(queue.0.is_empty());
    }

    /// Releasing a receipt does not grant space for new work while its proof is pending.
    #[test]
    fn abandoned_fences_stay_charged_until_retirement() {
        struct Delayed(Rc<()>);
        impl Fence for Delayed {
            fn wait(&mut self, _: u64) -> Result<bool, String> {
                Ok(Rc::strong_count(&self.0) == 1)
            }
            fn wait_gpu(&self) -> Result<(), String> {
                Ok(())
            }
        }
        let mut queue = Queue::new();
        let success = operation_result(Ok(()));
        let held = Rc::new(());
        let reservation = queue.reserve(&success).unwrap().unwrap();
        let failed = queue.failed(
            reservation,
            RENDER_E_WINDOW_RETRY.into(),
            (Delayed(held.clone()), Some(transfer::Readback::Pixels(vec![0; 32]))),
        );
        assert_eq!(failed.accepted().into_result(), Ok(true));
        assert_eq!(failed.status().into_result(), Ok(RENDER_E_BACKEND.code()));
        assert_eq!(queue.wait(failed.as_com_ref(), 0), Ok(GpuCompletion::Failed));
        queue.maintain();
        assert_eq!(queue.pixel_bytes(), 32);
        drop(held);
        queue.maintain();
        assert_eq!(queue.pixel_bytes(), 0);
        assert_eq!(queue.wait(failed.as_com_ref(), 0), Ok(GpuCompletion::Failed));
        drop(failed);
        let blockers: Vec<_> = (0..MAX_SUBMISSIONS).map(|_| Rc::new(())).collect();
        for item in &blockers {
            drop(queue.issue(&success, || Ok(Delayed(item.clone()))).unwrap());
        }
        let denied = queue.issue(&success, || panic!("must reserve before issue")).unwrap();
        assert_eq!(denied.status().into_result(), Ok(RENDER_E_BUSY.code()));
        assert_eq!(queue.0.len(), MAX_SUBMISSIONS);
        // Model a stale address collision. No provider callbacks or stale authorization.
        queue.0[0].address = denied.as_raw().object as usize;
        assert_eq!(queue.wait(denied.as_com_ref(), 0), Err(RENDER_E_OWNER));
        drop(blockers);
        queue.maintain();
        assert!(queue.0.is_empty());
        let next = queue.issue(&success, || Ok(Delayed(Rc::new(())))).unwrap();
        assert_eq!(queue.wait(next.as_com_ref(), 0), Ok(GpuCompletion::Complete));
    }
}
