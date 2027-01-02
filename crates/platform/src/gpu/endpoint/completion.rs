//! Completion is observed through the exclusive device. A public submission
//! contains the acceptance report and can retain completed capture buffers.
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

use neocogi_com_sdk::{ComObject, IUnknownVTable, NcObjectUnknownVTable, __ComBoxedInner};
use std::{cell::OnceCell, ffi::c_void, ptr::NonNull};

/// A rejected receipt has no issuing queue. A live receipt owns its final
/// readback, scalar results, native captures and diagnostic independently of the device.
struct Receipt {
    /// Default acceptance or rejection report.
    immediate: ComArc<IRenderOutcomeAbi>,
    /// Only accepted work has completion state. The queue already holds
    /// a weak reference to this exact allocation while work is pending.
    report: Option<Rc<Report>>,
}

/// Reserved before issue. Neither cell can be overwritten during retirement.
#[derive(Default)]
struct Report {
    /// Failure between the first native call and returning the receipt.
    immediate: OnceCell<ComArc<IRenderOutcomeAbi>>,
    /// Only successful resolution can transfer query and capture data here.
    terminal: OnceCell<Result<Completed, ComArc<IRenderOutcomeAbi>>>,
}

/// Native query pools retire at resolution. Captures may outlive the receipt through exported handles.
struct Completed {
    /// Optional resolved bytes.
    result: Option<transfer::Readback>,
    /// Resolved scalars and native capture allocations.
    queries: query::Results,
}

/// A named, address-distinct table authenticates the concrete allocation.
/// As for resource handles, only its address is taken, with no writes.
static mut RECEIPT: <IGpuSubmissionAbi as ComInterface>::VTable = IGpuSubmissionVtblFor::<Receipt>::VTABLE;

// SAFETY: All projections borrow the same boxed Receipt. The private root
// table appears in the class catalog so interface round trips preserve it.
unsafe impl ComObject for Receipt {
    const UNKNOWN_VTABLE: &'static NcObjectUnknownVTable = &NcObjectUnknownVTable::ordinary("neocogi.renderer.Receipt");
    const VTABLES: &'static [*const IUnknownVTable] = &[
        Self::UNKNOWN_VTABLE.as_unknown_ptr(),
        (&raw const RECEIPT).cast(),
        &IRenderOutcomeVtblFor::<Self>::VTABLE as *const _ as *const IUnknownVTable,
    ];
    unsafe fn borrow_abi_ref<'a>(object: NonNull<c_void>) -> Result<&'a Self, NcStatus> {
        // SAFETY: the caller supplies a shared borrow of this exact boxed class.
        Ok(unsafe { __ComBoxedInner::<Self>::borrow_ref(object) })
    }
}
// SAFETY: the SDK boxed owner grants exclusive borrows of the same class.
unsafe impl neocogi_com_sdk::ComExclusiveObject for Receipt {
    unsafe fn borrow_abi_mut<'a>(object: NonNull<c_void>) -> Result<&'a mut Self, NcStatus> {
        // SAFETY: the caller has exclusive access to this live SDK box.
        Ok(unsafe { __ComBoxedInner::<Self>::borrow_mut(object) })
    }
}
impl Receipt {
    /// A failure after acceptance overrides the reserved success.
    fn immediate(&self) -> &ComArc<IRenderOutcomeAbi> {
        self.report.as_ref().and_then(|r| r.immediate.get()).unwrap_or(&self.immediate)
    }
    /// Select the private projection before issuing work.
    fn boxed(self) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        // SAFETY: the catalog contains the boxed class's IUnknown projection.
        let owner = unsafe { __ComBoxedInner::try_into_exclusive::<neocogi_com_sdk::IUnknown>(self) }?;
        owner.query().map_err(|(error, _)| error)
    }
}
impl IRenderOutcome for Receipt {
    fn status(&self) -> ComResult<i32, NcStatus> {
        self.immediate().status()
    }
    fn message(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        self.immediate().message()
    }
}
impl IGpuSubmission for Receipt {
    fn accepted(&self) -> ComResult<bool, NcStatus> {
        ComResult::Ok(self.report.is_some())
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
                    if let Some(transfer::Readback(bytes)) = result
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

/// Only unproven work lives in the queue. It survives early receipt release.
struct Work<F> {
    /// The public owner may already have abandoned its results.
    lifetime: Weak<Report>,
    /// Reserved before any native operation for asynchronous fault reporting.
    fallback: ComArc<IRenderOutcomeAbi>,
    /// Pending proof or unresolved retirement after a failure.
    state: State<F>,
    /// Staging moves to the receipt on successful completion.
    result: Option<transfer::Readback>,
    /// Independent of the optional capture on the same submission.
    queries: query::Results,
}

impl<F> Work<F> {
    /// Publish exactly once. A failure may still need a later proof of retirement.
    fn publish(&mut self) {
        let Some(report) = self.lifetime.upgrade() else { return };
        if report.terminal.get().is_some() {
            return;
        }
        let outcome = match &self.state {
            State::Pending(_) => return,
            State::Failed(error, _) => Err(error.clone()),
            State::Complete => Ok(Completed {
                result: self.result.take(),
                queries: std::mem::take(&mut self.queries),
            }),
        };
        let _ = report.terminal.set(outcome);
    }
}

/// Reserve the public owner and its result space before native issue.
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
    Receipt {
        immediate: operation_result(Err(error)),
        report: None,
    }
    .boxed()
}

/// The receipt and its private result share a completion boundary.
pub(super) type Payload<F> = (F, Option<transfer::Readback>);

/// Pending proofs and a fallback diagnostic reserved before issue.
pub(super) struct Queue<F>(Vec<Work<F>>, Option<ComArc<IRenderOutcomeAbi>>);
impl<F: Fence> Queue<F> {
    /// An empty queue owns no receipt or driver state.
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
        self.issue_result(success, |_| issue().map(|fence| (fence, None)))
    }

    /// All registration capacity and the success receipt exist before
    /// issue. After acceptance only infallible moves remain.
    pub(super) fn issue_result(
        &mut self,
        success: &ComArc<IRenderOutcomeAbi>,
        issue: impl FnOnce(&mut Option<Payload<F>>) -> Result<(F, Option<transfer::Readback>), RenderError>,
    ) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        let reservation = self.reserve(success)?;
        let mut failed = None;
        match issue(&mut failed) {
            Err(error) if failed.is_some() => Ok(self.failed(reservation, error, failed.unwrap())),
            result => self.register(reservation, result),
        }
    }
    /// Reserve both public ownership and device bookkeeping before any
    /// acquisition, swap, or other externally visible operation.
    pub(super) fn reserve(&mut self, success: &ComArc<IRenderOutcomeAbi>) -> Result<Reservation, NcStatus> {
        self.maintain();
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
        let report = Rc::new(Report::default());
        let marker = Rc::downgrade(&report);
        let receipt = Receipt {
            immediate: success.clone(),
            report: Some(report),
        }
        .boxed()?;
        Ok(Reservation {
            receipt,
            marker,
            queries: Default::default(),
        })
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
        let target = marker.upgrade().expect("unreleased receipt");
        let _ = target.immediate.set(report.clone());
        let _ = target.terminal.set(Err(report.clone()));
        self.0.push(Work {
            lifetime: marker,
            state: State::Failed(report, Some(fence)),
            fallback: self.1.as_ref().unwrap().clone(),
            queries,
            result,
        });
        receipt
    }
    /// Authenticate the borrowed object locally. Never call a foreign getter
    /// or trust an address that could have been recycled after release.
    fn report<'a>(&self, work: ComRef<'a, IGpuSubmissionAbi>) -> Result<&'a Rc<Report>, NcStatus> {
        let raw = work.as_raw();
        if raw.vtable != &raw const RECEIPT {
            return Err(RENDER_E_OWNER);
        }
        // SAFETY: the original live object/table pair is required by the trusted
        // ABI. Only a boxed Receipt has this exact private dispatch table.
        let receipt: &'a Receipt = unsafe { Receipt::borrow_abi_ref(NonNull::new(raw.object).ok_or(RENDER_E_OWNER)?)? };
        receipt.report.as_ref().ok_or(RENDER_E_OWNER)
    }
    /// A pending report must still point into this queue. A detached
    /// result can be inspected without looking up or driving a fence.
    fn resolved<'a>(&self, work: ComRef<'a, IGpuSubmissionAbi>) -> Result<&'a Result<Completed, ComArc<IRenderOutcomeAbi>>, NcStatus> {
        let report = self.report(work)?;
        if let Some(result) = report.terminal.get() {
            return Ok(result);
        }
        self.pending(report)?;
        Err(RENDER_E_BUSY)
    }
    /// A successful proof publishes immutable results for repeated reads.
    fn completed<'a>(&self, work: ComRef<'a, IGpuSubmissionAbi>) -> Result<&'a Completed, NcStatus> {
        self.resolved(work)?.as_ref().map_err(|_| RENDER_E_BACKEND)
    }
    /// Completed receipts never require a search.
    fn pending(&self, report: &Rc<Report>) -> Result<usize, NcStatus> {
        self.0
            .iter()
            .position(|entry| entry.lifetime.as_ptr() == Rc::as_ptr(report))
            .ok_or(RENDER_E_OWNER)
    }
    /// Poll once, detaching terminal data before removing the proven work.
    pub(super) fn wait(&mut self, work: ComRef<'_, IGpuSubmissionAbi>, timeout_ns: u64) -> Result<GpuCompletion, NcStatus> {
        let report = self.report(work)?;
        #[cfg(target_arch = "wasm32")]
        if timeout_ns != 0 {
            return Err(RENDER_E_UNSUPPORTED);
        }
        if let Some(outcome) = report.terminal.get() {
            return Ok(if outcome.is_ok() { GpuCompletion::Complete } else { GpuCompletion::Failed });
        }
        let index = self.pending(report)?;
        let entry = &mut self.0[index];
        let status = entry.state.advance(timeout_ns, entry.result.as_mut(), &mut entry.queries, &entry.fallback);
        entry.publish();
        if matches!(entry.state, State::Complete | State::Failed(_, None)) {
            self.0.swap_remove(index);
        }
        Ok(status)
    }
    /// Enqueue a dependency without a CPU wait or a change in observed status.
    pub(super) fn wait_gpu(&mut self, work: ComRef<'_, IGpuSubmissionAbi>) -> Result<(), NcStatus> {
        let report = self.report(work)?;
        if let Some(outcome) = report.terminal.get() {
            return outcome.as_ref().map(|_| ()).map_err(|_| RENDER_E_BACKEND);
        }
        let State::Pending(fence) = &self.0[self.pending(report)?].state else {
            return Err(RENDER_E_BACKEND);
        };
        fence.wait_gpu().map_err(|_| RENDER_E_BACKEND)
    }
    /// Retrieve the first terminal diagnostic, even during uncertain retirement.
    pub(super) fn outcome(&mut self, work: ComRef<'_, IGpuSubmissionAbi>, success: &ComArc<IRenderOutcomeAbi>) -> Result<ComArc<IRenderOutcomeAbi>, NcStatus> {
        Ok(match self.resolved(work)? {
            Ok(_) => success.clone(),
            Err(error) => error.clone(),
        })
    }
    /// Only a successful terminal proof makes individual results observable.
    pub(super) fn query_result(&mut self, work: ComRef<'_, IGpuSubmissionAbi>, index: GpuResultIndex) -> Result<u64, NcStatus> {
        self.completed(work)?.queries.at(index)?.get(index)
    }
    /// Only completed occurrences may lend their immutable output storage.
    pub(super) fn feedback<'a>(
        &self,
        work: ComRef<'a, IGpuSubmissionAbi>,
        index: GpuResultIndex,
        slot: u32,
    ) -> Result<&'a crate::gpu::feedback::Output, NcStatus> {
        self.completed(work)?.queries.at(index)?.output(index, slot)
    }
    /// Inspect a completed result without driving the native queue or revisiting the source.
    pub(super) fn readback(&mut self, work: ComRef<'_, IGpuSubmissionAbi>, output: neocogi_com_sdk::NcOutputWriter<'_, u8>) -> Result<(), NcStatus> {
        self.completed(work)?.result.as_ref().ok_or(RENDER_E_STATE)?.read(output)
    }
    /// Keep unresolved proofs even if the public receipt has gone away.
    pub(super) fn maintain(&mut self) {
        self.0.retain_mut(|entry| {
            let retired = entry.state.retired(entry.result.as_mut(), &mut entry.queries, &entry.fallback);
            entry.publish();
            !retired
        });
    }
}

impl<B: NativeResources, D: Driver<B>> Device<B, D> {
    /// Insert a fence after all earlier work, outside a recording scope.
    pub(super) fn insert_fence(&mut self) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.work.issue_result(&self.success, |issued| {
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
    fn pending_proofs_are_queue_local_and_terminal_results_are_repeatable() {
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
        // A detached status does not cause a fence call on the other queue.
        assert_eq!(other.completion().poll(work).into_result(), Ok(GpuCompletion::Complete));
        assert_eq!(
            other.completion().completion_result(work).into_result().unwrap().status().into_result(),
            Ok(NC_OK.code())
        );
        assert_eq!(handle.status().into_result(), Ok(NC_OK.code()));
    }

    /// Only a failed operation has no table entry. An accepted submission that
    /// later fails retains its diagnostic while the queue tracks retirement.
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
            .issue_result(&success, |_| Ok((InvalidMap(token.clone()), Some(transfer::Readback(vec![0; 4])))))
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

    /// Live completed receipts cost no reservation scans. Their private
    /// readback belongs to the receipt until its last release, with no maintenance.
    #[test]
    fn completed_bytes_are_owned_only_by_the_receipt() {
        struct Ready;
        impl Fence for Ready {
            fn resolve_pixels(&mut self, _: &mut [u8]) -> Result<(), String> {
                Ok(())
            }
            fn wait(&mut self, _: u64) -> Result<bool, String> {
                Ok(true)
            }
            fn wait_gpu(&self) -> Result<(), String> {
                Ok(())
            }
        }
        let mut queue = Queue::new();
        let success = operation_result(Ok(()));
        let mut held = Vec::new();
        for byte in 0..64u8 {
            let receipt = queue
                .issue_result(&success, |_| Ok((Ready, Some(transfer::Readback(vec![byte; 17])))))
                .unwrap();
            if byte % 2 == 0 {
                queue.maintain();
            }
            assert_eq!(queue.wait(receipt.as_com_ref(), 0), Ok(GpuCompletion::Complete));
            assert!(queue.0.is_empty());
            held.push(receipt);
        }
        for (byte, receipt) in held.into_iter().enumerate() {
            let report = queue.report(receipt.as_com_ref()).unwrap();
            let witness = Rc::downgrade(report);
            let Some(transfer::Readback(bytes)) = &queue.completed(receipt.as_com_ref()).unwrap().result else {
                panic!()
            };
            assert_eq!(bytes, &[byte as u8; 17]);
            drop(receipt);
            assert!(witness.upgrade().is_none());
        }
    }

    /// An abandoned receipt must keep its pending proof alive alongside newer submissions.
    #[test]
    fn abandoned_fences_survive_until_retirement() {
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
        let reservation = queue.reserve(&success).unwrap();
        let failed = queue.failed(
            reservation,
            RENDER_E_WINDOW_RETRY.into(),
            (Delayed(held.clone()), Some(transfer::Readback(vec![0; 32]))),
        );
        assert_eq!(failed.accepted().into_result(), Ok(true));
        assert_eq!(failed.status().into_result(), Ok(RENDER_E_BACKEND.code()));
        assert_eq!(queue.wait(failed.as_com_ref(), 0), Ok(GpuCompletion::Failed));
        queue.maintain();
        assert_eq!(Rc::strong_count(&held), 2);
        drop(held);
        queue.maintain();
        assert!(queue.0.is_empty());
        assert_eq!(queue.wait(failed.as_com_ref(), 0), Ok(GpuCompletion::Failed));
        drop(failed);
        let blockers: Vec<_> = (0..129).map(|_| Rc::new(())).collect();
        for item in &blockers {
            drop(queue.issue(&success, || Ok(Delayed(item.clone()))).unwrap());
        }
        assert_eq!(queue.0.len(), blockers.len());
        let denied = rejected(RENDER_E_OWNER.into()).unwrap();
        // None of the abandoned proofs can authenticate a new, rejected receipt.
        assert_eq!(queue.wait(denied.as_com_ref(), 0), Err(RENDER_E_OWNER));
        drop(blockers);
        queue.maintain();
        assert!(queue.0.is_empty());
        let next = queue.issue(&success, || Ok(Delayed(Rc::new(())))).unwrap();
        assert_eq!(queue.wait(next.as_com_ref(), 0), Ok(GpuCompletion::Complete));
    }
}
