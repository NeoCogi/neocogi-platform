//! Device-free accounting follows actual backing lifetime rather than public handles.
use crate::gpu::abi::RenderGroupLimits;
use neocogi_com_sdk::{NC_E_OUT_OF_RANGE, NcStatus};
use std::{cell::Cell, rc::Rc};

/// Mutable counters shared with destruction paths, without a renderer/device back-reference.
pub(crate) struct Account {
    /// Host-selected limits, immutable for this domain.
    pub(crate) limits: RenderGroupLimits,
    /// Public resource owners currently alive.
    resources: Cell<u32>,
    /// Admitted immutable versions, including retained old versions.
    bytes: Cell<u64>,
    /// Logical results, including each replay of the same block.
    #[cfg(feature = "extended-rendering")]
    queries: Cell<u32>,
    /// Reserved capture capacities, including all occurrences still in flight.
    #[cfg(feature = "extended-rendering")]
    feedback: Cell<u64>,
    /// Active copy intervals and retained readback payloads share this limit.
    #[cfg(feature = "extended-rendering")]
    transfers: Cell<u64>,
    /// Copied command/state storage retained by recording or sealed blocks.
    pending: Cell<u64>,
    /// Live view handles, including those whose sessions have expired.
    views: Cell<u32>,
}

impl Account {
    /// Validates finite host limits before allocating any public capability.
    pub(crate) fn new(limits: RenderGroupLimits) -> Result<Rc<Self>, NcStatus> {
        if limits.resources == 0
            || limits.resources > 65_536
            || limits.live_bytes == 0
            || limits.live_bytes > 1024 * 1024 * 1024
            || limits.pending_bytes == 0
            || limits.pending_bytes > 64 * 1024 * 1024
            || limits.frame_draws == 0
            || limits.frame_indices == 0
            || limits.live_views == 0
            || limits.stack_depth == 0
            || limits.stack_depth > 64
            || limits.query_count > 65_536
            || limits.feedback_bytes > limits.live_bytes
            || limits.transfer_bytes > limits.live_bytes
        {
            return Err(NC_E_OUT_OF_RANGE);
        }
        Ok(Rc::new(Self {
            limits,
            resources: Cell::new(0),
            bytes: Cell::new(0),
            #[cfg(feature = "extended-rendering")]
            transfers: Cell::new(0),
            #[cfg(feature = "extended-rendering")]
            queries: Cell::new(0),
            #[cfg(feature = "extended-rendering")]
            feedback: Cell::new(0),
            pending: Cell::new(0),
            views: Cell::new(0),
        }))
    }

    /// Reserves owner count before foreign bulk reads; rollback is automatic.
    pub(crate) fn resource(self: &Rc<Self>) -> Result<ResourceCharge, NcStatus> {
        let next = self
            .resources
            .get()
            .checked_add(1)
            .filter(|n| *n <= self.limits.resources)
            .ok_or(NC_E_OUT_OF_RANGE)?;
        self.resources.set(next);
        Ok(ResourceCharge(self.clone()))
    }

    /// One capacity debit shared by the native output and the completed result.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn feedback(self: &Rc<Self>, count: u64) -> Result<Rc<FeedbackCharge>, NcStatus> {
        let next = self
            .feedback
            .get()
            .checked_add(count)
            .filter(|n| *n <= self.limits.feedback_bytes)
            .ok_or(NC_E_OUT_OF_RANGE)?;
        self.feedback.set(next);
        Ok(Rc::new(FeedbackCharge { account: self.clone(), count }))
    }
    /// Pending submissions and retained receipts share the result limit.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn queries(self: &Rc<Self>, count: u32) -> Result<QueryCharge, NcStatus> {
        let total = self
            .queries
            .get()
            .checked_add(count)
            .filter(|n| *n <= self.limits.query_count)
            .ok_or(NC_E_OUT_OF_RANGE)?;
        self.queries.set(total);
        Ok(QueryCharge { account: self.clone(), count })
    }

    /// Reserve a bounded interval for a queued operation or retained result.
    /// Actual allocations also need a byte charge, so this cannot increase
    /// the group's overall storage limit.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn transfer(self: &Rc<Self>, count: usize) -> Result<TransferCharge, NcStatus> {
        let count = u64::try_from(count).map_err(|_| NC_E_OUT_OF_RANGE)?;
        let total = self
            .transfers
            .get()
            .checked_add(count)
            .filter(|n| *n <= self.limits.transfer_bytes)
            .ok_or(NC_E_OUT_OF_RANGE)?;
        self.transfers.set(total);
        Ok(TransferCharge { account: self.clone(), count })
    }

    /// Reserves a complete immutable allocation before copying source bytes.
    pub(crate) fn bytes(self: &Rc<Self>, count: usize) -> Result<ByteCharge, NcStatus> {
        let count = u64::try_from(count).map_err(|_| NC_E_OUT_OF_RANGE)?;
        let next = self
            .bytes
            .get()
            .checked_add(count)
            .filter(|n| *n <= self.limits.live_bytes)
            .ok_or(NC_E_OUT_OF_RANGE)?;
        self.bytes.set(next);
        Ok(ByteCharge { account: self.clone(), count })
    }

    /// Current version bytes, useful for host diagnostics and lifetime regressions.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn live_bytes(&self) -> u64 {
        self.bytes.get()
    }

    /// Cached/in-flight versions keep their charges; only actually unreserved bytes are available.
    pub(crate) fn remaining_bytes(&self) -> u64 {
        self.limits.live_bytes - self.bytes.get()
    }

    /// Reserves live command/uniform capacity before allocating it.
    pub(crate) fn pending(self: &Rc<Self>, count: usize) -> Result<PendingCharge, NcStatus> {
        let count = u64::try_from(count).map_err(|_| NC_E_OUT_OF_RANGE)?;
        let next = self
            .pending
            .get()
            .checked_add(count)
            .filter(|n| *n <= self.limits.pending_bytes)
            .ok_or(NC_E_OUT_OF_RANGE)?;
        self.pending.set(next);
        Ok(PendingCharge {
            _allocation: Rc::new(PendingAllocation { account: self.clone(), count }),
        })
    }

    /// Reserve one slot in the group's live view limit until the handle drops.
    pub(crate) fn view(self: &Rc<Self>) -> Result<ViewCharge, NcStatus> {
        let next = self
            .views
            .get()
            .checked_add(1)
            .filter(|n| *n <= self.limits.live_views)
            .ok_or(NC_E_OUT_OF_RANGE)?;
        self.views.set(next);
        Ok(ViewCharge(self.clone()))
    }

    /// Actual live command capacity, independent of frame counter resets.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn pending_bytes(&self) -> u64 {
        self.pending.get()
    }

    /// Count handles independently of the state of their sessions.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn live_views(&self) -> u32 {
        self.views.get()
    }
}

/// Capture capacity remains reserved until both native and result owners retire.
#[cfg(feature = "extended-rendering")]
pub(crate) struct FeedbackCharge {
    /// Independent quota authority, without any device ownership.
    account: Rc<Account>,
    /// Reserved bytes including unused tails.
    count: u64,
}
#[cfg(feature = "extended-rendering")]
impl Drop for FeedbackCharge {
    fn drop(&mut self) {
        self.account.feedback.set(self.account.feedback.get() - self.count);
    }
}

/// Logical results survive their originating block until receipt retirement.
#[cfg(feature = "extended-rendering")]
pub(crate) struct QueryCharge {
    /// Group accounting has no authority over device state.
    account: Rc<Account>,
    /// Operations in one execution of one block.
    count: u32,
}
#[cfg(feature = "extended-rendering")]
impl Drop for QueryCharge {
    fn drop(&mut self) {
        self.account.queries.set(self.account.queries.get() - self.count);
    }
}

/// One live public owner; weak observations do not retain its resource count.
pub(crate) struct ResourceCharge(Rc<Account>);
impl Drop for ResourceCharge {
    /// Owner destruction happens after checked COM calls finish.
    fn drop(&mut self) {
        self.0.resources.set(self.0.resources.get() - 1);
    }
}

/// Bytes retained by an immutable version, independent of public resource ownership.
pub(crate) struct ByteCharge {
    /// The counters keep neither the device nor the UI tree alive.
    account: Rc<Account>,
    /// Exact logical version charge.
    count: u64,
}
impl ByteCharge {
    /// Charge an independent derived allocation to the original account.
    #[cfg(any(feature = "glow", feature = "webgl"))]
    pub(crate) fn additional(&self, size: usize) -> Result<Self, NcStatus> {
        self.account.bytes(size)
    }
    /// Release unused capacity without transferring ownership or allocating.
    pub(crate) fn shrink(&mut self, count: usize) -> Result<(), NcStatus> {
        let count = u64::try_from(count).map_err(|_| NC_E_OUT_OF_RANGE)?;
        if count > self.count {
            return Err(NC_E_OUT_OF_RANGE);
        }
        self.account.bytes.set(self.account.bytes.get() - (self.count - count));
        self.count = count;
        Ok(())
    }
}
impl Drop for ByteCharge {
    /// Release these bytes when the last owner drops the version.
    fn drop(&mut self) {
        self.account.bytes.set(self.account.bytes.get() - self.count);
    }
}

/// Copied command/state capacity; contains no renderer/domain owner.
#[derive(Clone)]
pub(crate) struct PendingCharge {
    /// CPU and native commands share the same reservation until the last copy drops.
    _allocation: Rc<PendingAllocation>,
}

/// One accounting reservation, shared across lowering without charging twice.
struct PendingAllocation {
    /// Device-free accounting owner.
    account: Rc<Account>,
    /// Admitted command storage bytes.
    count: u64,
}
impl Drop for PendingAllocation {
    /// Release the reservation when the last CPU or native copy drops.
    fn drop(&mut self) {
        self.account.pending.set(self.account.pending.get() - self.count);
    }
}

/// Reserves one slot in `live_views` for the lifetime of a view handle.
pub(crate) struct ViewCharge(Rc<Account>);
impl Drop for ViewCharge {
    /// Dropping the handle frees its slot even if the host still owns the session.
    fn drop(&mut self) {
        self.0.views.set(self.0.views.get() - 1);
    }
}

#[cfg(feature = "extended-rendering")]
/// Retained through completion for a copy or until release for readback.
pub(crate) struct TransferCharge {
    /// Detached resource budget, never an authority to issue further commands.
    account: Rc<Account>,
    /// Requested transfer length.
    count: u64,
}
#[cfg(feature = "extended-rendering")]
impl Drop for TransferCharge {
    fn drop(&mut self) {
        self.account.transfers.set(self.account.transfers.get() - self.count);
    }
}
