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
    _lifetime: Rc<()>,
}
impl IRenderOutcome for Receipt {
    fn status(&self) -> ComResult<i32, NcStatus> {
        self.immediate.status()
    }
    fn message(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        self.immediate.message()
    }
}
impl IGpuSubmission for Receipt {}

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
    fn advance(&mut self, timeout_ns: u64, result: Option<&mut transfer::Readback>, queries: &mut query::Results) -> GpuCompletion {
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
                            *self = Self::Failed(operation_result(Err(failure(error))), None);
                            return GpuCompletion::Failed;
                        }
                    }
                    if let Some(bytes) = result.and_then(transfer::Readback::staging)
                        && let Err(error) = fence.resolve_pixels(bytes)
                    {
                        // The GPU has finished. No further wait can repair
                        // a failed map, so release its staging immediately.
                        *self = Self::Failed(operation_result(Err(failure(error))), None);
                        return GpuCompletion::Failed;
                    }
                    *self = Self::Complete;
                    GpuCompletion::Complete
                }
                Err(error) => {
                    let report = operation_result(Err(failure(error)));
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
    fn retired(&mut self, result: Option<&mut transfer::Readback>, queries: &mut query::Results) -> bool {
        match self {
            Self::Failed(_, held) => {
                if held.as_mut().is_some_and(|f| f.wait(0) == Ok(true)) {
                    *held = None;
                }
                held.is_none()
            }
            _ => {
                self.advance(0, result, queries);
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
    lifetime: Weak<()>,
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
    marker: Weak<()>,
    /// Reserved query storage moves to the queue only on acceptance.
    queries: query::Results,
}
/// Failed immediate outcomes never enter the completion table.
pub(super) fn rejected(error: RenderError) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
    ComBox::try_new(Receipt {
        immediate: operation_result(Err(error)),
        _lifetime: Rc::new(()),
    })
}

/// Small bounded table. Entries remain here after early release until retirement.
pub(super) struct Queue<F>(Vec<Work<F>>);
impl<F: Fence> Queue<F> {
    /// A device with no submissions needs no allocation.
    pub(super) fn new() -> Self {
        Self(Vec::new())
    }

    /// Allocate the return object and table space before issuing any work.
    pub(super) fn issue(
        &mut self,
        success: &ComArc<IRenderOutcomeAbi>,
        issue: impl FnOnce() -> Result<F, RenderError>,
    ) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.issue_result(success, |_| issue().map(|fence| (fence, None)))
    }

    /// The pass constructs its result table after the final stream callback.
    pub(super) fn issue_pass(
        &mut self,
        success: &ComArc<IRenderOutcomeAbi>,
        issue: impl FnOnce(&mut Self, &mut query::Results) -> Result<F, RenderError>,
    ) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        let Some(mut reservation) = self.reserve(success)? else {
            return rejected(RENDER_E_BUSY.into());
        };
        let result = issue(self, &mut reservation.queries).map(|fence| (fence, None));
        self.register(reservation, result)
    }

    /// All registration capacity and the success receipt exist before
    /// issue. After acceptance only infallible moves remain.
    pub(super) fn issue_result(
        &mut self,
        success: &ComArc<IRenderOutcomeAbi>,
        issue: impl FnOnce(usize) -> Result<(F, Option<transfer::Readback>), RenderError>,
    ) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        let Some(reservation) = self.reserve(success)? else {
            return rejected(RENDER_E_BUSY.into());
        };
        let result = issue(self.pixel_bytes());
        self.register(reservation, result)
    }
    /// The trusted host has no delegated resource account. Bound all
    /// retained pixel results together, including abandoned pending copies.
    fn pixel_bytes(&self) -> usize {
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
        self.0.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        let lifetime = Rc::new(());
        let marker = Rc::downgrade(&lifetime);
        let receipt = ComBox::try_new(Receipt {
            immediate: success.clone(),
            _lifetime: lifetime,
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
                    queries,
                    result,
                });
                Ok(receipt)
            }
            Err(error) => rejected(error),
        }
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
        Ok(entry.state.advance(timeout_ns, entry.result.as_mut(), &mut entry.queries))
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
            State::Complete => entry.queries.get(index),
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
            State::Complete => entry.queries.output(index, slot),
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
        self.0
            .retain_mut(|entry| !entry.state.retired(entry.result.as_mut(), &mut entry.queries) || entry.lifetime.strong_count() != 0);
    }
}

impl<B: NativeResources, D: Driver<B>> Device<B, D> {
    /// Reserve a receipt before the first stream callback or acquisition.
    /// The ordinary window path handles late resize, target checks and cleanup.
    /// Its cleanup may retire work but never consumes the reserved slot.
    pub(super) fn submit_window(&mut self, request: Window<'_>, capture: neocogi_com_sdk::ComOption<Rect>) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        let Some(mut reservation) = self.work.reserve(&self.success)? else {
            return rejected(RENDER_E_BUSY.into());
        };
        let result = (|| {
            let internal;
            let (pass, stream, account) = match request {
                Window::Draw(pass, stream) => (pass, stream, self.account.clone()),
                Window::Blit(src, blit) => {
                    let (pass, blocks) = self.prepare_window_blit(src, blit)?;
                    internal = blocks;
                    (pass, internal.as_com_ref(), self.blit_account.clone())
                }
            };
            let (info, frame) = targets::window_pass(pass)?;
            let (fence, result) = match capture {
                neocogi_com_sdk::ComOption::None => {
                    self.submit(
                        SubmissionTarget::Framebuffer,
                        account,
                        info,
                        stream,
                        Some(WindowPass { frame, queries: &mut reservation.queries }),
                        None,
                    )?;
                    (transfer::SubmissionFence::standalone(self.driver.fence().map_err(failure)?), None)
                }
                neocogi_com_sdk::ComOption::Some(rect) => {
                    let read = crate::gpu::readback::PixelRead::window(info.size, rect)?;
                    if read.len > MAX_IMAGE_BYTES.saturating_sub(self.work.pixel_bytes()) {
                        return Err(RENDER_E_BUSY.into());
                    }
                    let mut capture = WindowCapture { read, fence: None };
                    let bytes = crate::gpu::resource::zeroed(capture.read.len)?;
                    let source = self.submit(
                        SubmissionTarget::Framebuffer,
                        account,
                        info,
                        stream,
                        Some(WindowPass { frame, queries: &mut reservation.queries }),
                        Some(&mut capture),
                    )?;
                    let copy = capture.fence.ok_or(RENDER_E_BACKEND)?;
                    let proof = match source {
                        Some(image) => transfer::SubmissionFence::presented(copy, self.driver.fence().map_err(failure)?, image),
                        None => transfer::SubmissionFence::standalone(copy),
                    };
                    (proof, Some(transfer::Readback::Pixels(bytes)))
                }
            };
            Ok((fence, result))
        })();
        self.work.register(reservation, result)
    }

    /// Insert a fence after all earlier work, outside a recording scope.
    pub(super) fn insert_fence(&mut self) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.work.issue(&self.success, || {
            self.render.require_idle()?;
            self.driver.fence().map(transfer::SubmissionFence::standalone).map_err(failure)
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
        let index = GpuResultIndex { block_index: 0, operation: 0 };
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
            .issue_result(&success, |retained| {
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
