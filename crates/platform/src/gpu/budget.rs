//! Device-free accounting follows actual backing lifetime rather than public handles.
use crate::gpu::abi::RenderBudget;
use neocogi_com_sdk::{NC_E_OUT_OF_RANGE, NcStatus};
use std::{cell::Cell, rc::Rc};
#[cfg(any(feature = "glow", feature = "webgl"))]
use crate::gpu::backends::glow::{Backend, NativeRows};
#[cfg(feature = "wgpu")]
use crate::gpu::backends::wgpu::{Backend, NativeRows};
#[cfg(feature = "vulkan")]
use crate::gpu::backends::vulkan::{Backend, NativeRows};

/// Only cleared CPU arrays can live here. There is no callback into a renderer.
#[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan"))]
struct IdleRows {
    /// Physical capacity is reclaimable independently of live command bytes.
    bytes: u64,
    /// The active backend owns the typed vectors but no entries.
    rows: NativeRows,
}

/// Two completed sets of columns per position. The single-block case
/// needs no separate allocation. More live submissions can always use
/// independently charged storage without displacing a live owner.
#[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan"))]
type Columns = [Option<IdleRows>; 2];

/// Only the empty directory and cleared columns are reclaimable. The
/// count is reset by each exclusive submission, independent of completion.
#[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan"))]
#[derive(Default)]
struct RowCache {
    /// First pair, inline in the account.
    first: Columns,
    /// Further pairs, paid by the idle allowance even while empty.
    other: Vec<Columns>,
    /// Assign positions from the end, saturating at zero for standalone work.
    remaining: usize,
    /// Directory and payload bytes above the inline pair.
    extra_bytes: u64,
}

#[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan"))]
impl RowCache {
    /// Late returns cannot recreate a directory evicted by another admission.
    fn columns(&mut self, ordinal: usize) -> Option<&mut Columns> {
        if ordinal == 0 {
            Some(&mut self.first)
        } else {
            self.other.get_mut(ordinal - 1)
        }
    }
}

/// Mutable counters shared with destruction paths, without a renderer/device back-reference.
pub(crate) struct Account {
    /// Host-selected limits, immutable for the device.
    pub(crate) limits: RenderBudget,
    /// Public resource owners currently alive.
    resources: Cell<u32>,
    /// Admitted immutable versions, including retained old versions.
    bytes: Cell<u64>,
    /// CPU, native and staging linear backing, independent of logical capacity.
    linear: Cell<u64>,
    /// Logical results, including each replay of the same block.
    queries: Cell<u32>,
    /// Reserved capture capacities, including all occurrences still in flight.
    feedback: Cell<u64>,
    /// Active copy intervals and retained readback payloads share this limit.
    transfers: Cell<u64>,
    /// Copied command/state storage retained by recording or sealed blocks.
    pending: Cell<u64>,
    /// Only the public account caches arrays. Private blits have independent limits.
    #[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan"))]
    idle: Option<std::cell::RefCell<RowCache>>,
    /// One empty inspection vector. Pending growth through a different
    /// owner must be able to discard it without borrowing the renderer.
    #[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan"))]
    pub(crate) inspection: Cell<Vec<Rc<crate::gpu::record::Block<Backend>>>>,
    /// Fast path when ordinary pending growth needs no eviction.
    #[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan"))]
    idle_bytes: Cell<u64>,
    /// Cold or evicted native occurrences, observed independently of allocator address reuse.
    #[cfg(all(test, any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan")))]
    pub(crate) native_misses: Cell<usize>,
    /// Live view handles, including those whose sessions have expired.
    views: Cell<u32>,
}

impl Account {
    /// Reject configuration errors before acquiring the drawable or calling a host.
    pub(crate) fn validate(limits: RenderBudget) -> Result<(), NcStatus> {
        if limits.resources == 0
            || limits.resources > 65_536
            || limits.linear_backing_bytes == 0
            || limits.live_bytes == 0
            || limits.live_bytes > 1024 * 1024 * 1024
            || limits.pending_bytes == 0
            || limits.pending_bytes > 64 * 1024 * 1024
            || limits.frame_draws == 0
            || limits.frame_elements == 0
            || limits.live_views == 0
            || limits.stack_depth == 0
            || limits.stack_depth > 64
            || limits.query_count > 65_536
            || limits.feedback_bytes > limits.live_bytes
            || limits.transfer_bytes > limits.live_bytes
        {
            return Err(NC_E_OUT_OF_RANGE);
        }
        Ok(())
    }

    /// A private ceiling shared across cached presentation shaders and transient blits.
    /// No user stream can select this account or consume its headroom.
    pub(crate) fn blits() -> Rc<Self> {
        Self::with_cache(
            RenderBudget {
                transfer_bytes: 0,
                feedback_bytes: 0,
                query_count: 0,
                ..Default::default()
            },
            false,
        )
        .expect("built-in blit budget")
    }

    /// Validate even in fixtures that construct a device directly.
    pub(crate) fn new(limits: RenderBudget) -> Result<Rc<Self>, NcStatus> {
        Self::with_cache(limits, true)
    }

    /// Private work never competes with retained public storage.
    fn with_cache(limits: RenderBudget, _cache: bool) -> Result<Rc<Self>, NcStatus> {
        Self::validate(limits)?;
        Ok(Rc::new(Self {
            limits,
            resources: Cell::new(0),
            bytes: Cell::new(0),
            linear: Cell::new(0),
            transfers: Cell::new(0),
            queries: Cell::new(0),
            feedback: Cell::new(0),
            pending: Cell::new(0),
            #[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan"))]
            idle: _cache.then(Default::default),
            #[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan"))]
            idle_bytes: Cell::new(0),
            #[cfg(all(test, any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan")))]
            native_misses: Cell::new(0),
            #[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan"))]
            inspection: Cell::default(),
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
    /// the overall storage limit.
    pub(crate) fn transfer(self: &Rc<Self>, count: usize) -> Result<TransferCharge, NcStatus> {
        if self.limits.transfer_bytes == 0 {
            return Err(NC_E_OUT_OF_RANGE);
        }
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
        Ok(ByteCharge { account: self.clone(), count, linear: 0 })
    }

    /// Both caps must admit an allocation before any physical storage exists.
    pub(crate) fn backing(self: &Rc<Self>, logical: usize, physical: usize) -> Result<ByteCharge, NcStatus> {
        let linear = u64::try_from(physical).map_err(|_| NC_E_OUT_OF_RANGE)?;
        let total = self
            .linear
            .get()
            .checked_add(linear)
            .filter(|n| *n <= self.limits.linear_backing_bytes)
            .ok_or(NC_E_OUT_OF_RANGE)?;
        let mut charge = self.bytes(logical)?;
        self.linear.set(total);
        charge.linear = linear;
        Ok(charge)
    }

    /// Physical size per slot, including canonical CPU bytes and padded native storage.
    pub(crate) fn linear_size(len: usize, uniform: bool, readback: bool) -> Result<usize, NcStatus> {
        let align = if cfg!(feature = "vulkan") || (cfg!(any(feature = "glow", feature = "webgl")) && uniform) {
            16
        } else if cfg!(feature = "wgpu") {
            4
        } else {
            1
        };
        let native = len.checked_next_multiple_of(align).ok_or(NC_E_OUT_OF_RANGE)?;
        let copies = if cfg!(feature = "wgpu") { 2 + usize::from(readback) } else { 1 };
        native.checked_mul(copies).and_then(|n| n.checked_add(len)).ok_or(NC_E_OUT_OF_RANGE)
    }

    /// Reserve canonical CPU data, native storage and wgpu staging through retirement.
    pub(crate) fn linear(self: &Rc<Self>, len: usize, uniform: bool, readback: bool) -> Result<Rc<ByteCharge>, NcStatus> {
        Ok(Rc::new(self.backing(len, Self::linear_size(len, uniform, readback)?)?))
    }

    /// Capacity available without retiring further private initializations.
    #[cfg(feature = "wgpu")]
    pub(crate) fn remaining_linear(&self) -> u64 {
        self.limits.linear_backing_bytes - self.linear.get()
    }

    /// Physical charges remain live through native retirement.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn linear_bytes(&self) -> u64 {
        self.linear.get()
    }

    /// Count public resource charges without acquiring another registration.
    #[cfg(all(test, feature = "glow", target_os = "linux"))]
    pub(crate) fn live_resources(&self) -> u32 {
        self.resources.get()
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

    /// Discard optional CPU storage before any new pending admission.
    #[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan"))]
    fn trim_idle(&self, next: u64) {
        let free = self.limits.pending_bytes - next;
        if self.idle_bytes.get() <= free {
            return;
        }
        drop(self.take_inspection(&self.inspection));
        if self.idle_bytes.get() <= free {
            return;
        }
        let Some(cache) = &self.idle else { return };
        let mut cache = cache.borrow_mut();
        self.idle_bytes.set(self.idle_bytes.get() - std::mem::take(&mut cache.extra_bytes));
        cache.other = Vec::new();
        if self.idle_bytes.get() <= free {
            return;
        }
        for slot in cache.first.iter_mut().rev() {
            if let Some(old) = slot.take() {
                self.idle_bytes.set(self.idle_bytes.get() - old.bytes);
                if self.idle_bytes.get() <= free {
                    break;
                }
            }
        }
    }

    /// Prepare optional storage for the complete batch before any issue.
    /// The directory may disappear at any subsequent admission. In that
    /// case an otherwise valid request has exactly the cold allocation cost.
    #[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan"))]
    pub(crate) fn begin_native(&self, count: usize) {
        let Some(cache) = &self.idle else { return };
        let mut cache = cache.borrow_mut();
        cache.remaining = count;
        let n = count.saturating_sub(1);
        if n <= cache.other.len() {
            return;
        }
        let Some(bytes) = n.checked_mul(size_of::<Columns>()) else { return };
        let free = self.limits.pending_bytes - self.pending.get() - self.idle_bytes.get();
        if bytes as u64 > free {
            return;
        }
        let mut other = Vec::new();
        if other.try_reserve_exact(n).is_err() {
            return;
        }
        let bytes = (other.capacity() * size_of::<Columns>()) as u64;
        if bytes > free {
            return;
        }
        other.resize_with(n, Default::default);
        self.idle_bytes.set(self.idle_bytes.get() - cache.extra_bytes + bytes);
        cache.extra_bytes = bytes;
        cache.other = other;
    }

    /// Transfer an empty vector out of the reclaimable byte count.
    #[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan"))]
    pub(crate) fn take_inspection<T>(&self, cache: &Cell<Vec<T>>) -> Vec<T> {
        let storage = cache.take();
        debug_assert!(storage.is_empty());
        self.idle_bytes.set(self.idle_bytes.get() - (storage.capacity() * size_of::<T>()) as u64);
        storage
    }

    /// Only the exclusive submitter can return this storage. The live
    /// reservation still covers its exact capacity until transfer.
    #[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan"))]
    pub(crate) fn park_inspection<T>(&self, cache: &Cell<Vec<T>>, storage: Vec<T>) {
        debug_assert!(storage.is_empty());
        self.idle_bytes.set(self.idle_bytes.get() + (storage.capacity() * size_of::<T>()) as u64);
        cache.set(storage);
    }

    /// Reclaimable native CPU bytes are tracked separately from live commands.
    #[cfg(all(test, any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan")))]
    pub(crate) fn idle_bytes(&self) -> u64 {
        self.idle_bytes.get()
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
        #[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan"))]
        self.trim_idle(next);
        self.pending.set(next);
        Ok(PendingCharge {
            _allocation: Rc::new(PendingAllocation { account: self.clone(), count }),
        })
    }

    /// Reserve one slot in the device's live view limit until the handle drops.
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
pub(crate) struct FeedbackCharge {
    /// Independent quota authority, without any device ownership.
    account: Rc<Account>,
    /// Reserved bytes including unused tails.
    count: u64,
}
impl Drop for FeedbackCharge {
    fn drop(&mut self) {
        self.account.feedback.set(self.account.feedback.get() - self.count);
    }
}

/// Logical results survive their originating block until receipt retirement.
pub(crate) struct QueryCharge {
    /// The charge can outlive its device without retaining it.
    account: Rc<Account>,
    /// Operations in one execution of one block.
    count: u32,
}
impl Drop for QueryCharge {
    fn drop(&mut self) {
        self.account.queries.set(self.account.queries.get() - self.count);
    }
}

/// One live public owner; weak observations do not retain its resource count.
pub(crate) struct ResourceCharge(Rc<Account>);
impl ResourceCharge {
    /// Later replacements draw from the same budget as the live registration.
    /// This receipt proves only a reservation. Device tables authenticate ownership.
    pub(crate) fn account(&self) -> &Rc<Account> {
        &self.0
    }
}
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
    /// Physical bytes when this is a linear allocation.
    linear: u64,
    /// Exact logical version charge.
    count: u64,
}
impl ByteCharge {
    /// Charge padded texture staging alongside all pending linear transfers.
    #[cfg(feature = "wgpu")]
    pub(crate) fn staging(&self, physical: usize) -> Result<Self, NcStatus> {
        self.account.backing(0, physical)
    }
    /// Logical and physical bytes held in the selected account. A private native owner may
    /// use this to decide whether waiting for it can free enough space.
    #[cfg(feature = "wgpu")]
    pub(crate) fn bytes_for(&self, account: &Rc<Account>) -> Option<(u64, u64)> {
        Rc::ptr_eq(account, &self.account).then_some((self.count, self.linear))
    }
    /// Charge an independent derived allocation to the original account.
    #[cfg(any(feature = "glow", feature = "webgl"))]
    pub(crate) fn additional(&self, size: usize) -> Result<Self, NcStatus> {
        self.account.backing(size, size)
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
        self.account.linear.set(self.account.linear.get() - self.linear);
    }
}

/// Copied command/state capacity; contains no renderer owner.
#[derive(Clone)]
pub(crate) struct PendingCharge {
    /// CPU and native commands share the same reservation until the last copy drops.
    _allocation: Rc<PendingAllocation>,
}

impl PendingCharge {
    /// Replay admission must use the same limits as the original recording.
    pub(crate) fn account(&self) -> &Rc<Account> {
        &self._allocation.account
    }

    /// Temporary staging for a private regional-clear uniform.
    #[cfg(feature = "wgpu")]
    pub(crate) fn staging(&self, physical: usize) -> Result<ByteCharge, NcStatus> {
        self._allocation.account.backing(0, physical)
    }
    /// Check out only an exact physical capacity. A larger cached trace must
    /// never make a smaller request more expensive than cold allocation.
    #[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan"))]
    pub(crate) fn native_rows(&self, bytes: usize, fits: impl Fn(&NativeRows) -> bool) -> Result<(NativeRows, Self), NcStatus> {
        let account = &self._allocation.account;
        let mut ordinal = 0;
        let cached = account.idle.as_ref().and_then(|cache| {
            let mut cache = cache.borrow_mut();
            cache.remaining = cache.remaining.saturating_sub(1);
            ordinal = cache.remaining;
            let entry = cache
                .columns(ordinal)?
                .iter_mut()
                .find(|slot| slot.as_ref().is_some_and(|entry| entry.bytes == bytes as u64 && fits(&entry.rows)))?
                .take()?;
            // The directory retains the header even while the array is live.
            let mut released = entry.bytes;
            if ordinal != 0 {
                released -= size_of::<NativeRows>() as u64;
                cache.extra_bytes -= released;
            }
            account.idle_bytes.set(account.idle_bytes.get() - released);
            Some(entry.rows)
        });
        #[cfg(test)]
        if cached.is_none() {
            account.native_misses.set(account.native_misses.get() + 1);
        }
        let mut rows = cached.unwrap_or_default();
        rows.ordinal = ordinal;
        Ok((rows, account.pending(bytes)?))
    }

    /// Only a proven completed, unique and empty allocation may become idle.
    /// Returning it removes the live charge, including its array headers.
    #[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan"))]
    pub(crate) fn park_native(self, rows: NativeRows) {
        if !rows.is_empty() || Rc::strong_count(&self._allocation) != 1 {
            return;
        }
        let account = self._allocation.account.clone();
        let Some(cache) = &account.idle else { return };
        let bytes = self._allocation.count;
        drop(self);
        let mut cache = cache.borrow_mut();
        let ordinal = rows.ordinal;
        let Some(slots) = cache.columns(ordinal) else { return };
        if slots[0].is_some() {
            slots.swap(0, 1);
        }
        let old = slots[0].replace(IdleRows { bytes, rows });
        let previous = old.as_ref().map_or(0, |old| old.bytes);
        let mut idle = account.idle_bytes.get() - previous + bytes;
        if ordinal != 0 {
            let header = if old.is_none() { size_of::<NativeRows>() as u64 } else { 0 };
            cache.extra_bytes = cache.extra_bytes - previous + bytes - header;
            idle -= header;
        }
        account.idle_bytes.set(idle);
    }

    /// Budget headroom before the next pending allocation. The limit is at most 64 MiB.
    pub(crate) fn available(&self) -> usize {
        let account = &self._allocation.account;
        (account.limits.pending_bytes - account.pending.get()) as usize
    }

    /// Change the byte count only while the recording is the sole owner. The
    /// first native clone permanently ends the recording phase.
    pub(crate) fn resize_unique(&mut self, bytes: usize) -> Result<(), NcStatus> {
        let allocation = Rc::get_mut(&mut self._allocation).ok_or(crate::gpu::abi::RENDER_E_STATE)?;
        let account = &allocation.account;
        let next = (account.pending.get() - allocation.count)
            .checked_add(bytes as u64)
            .filter(|n| *n <= account.limits.pending_bytes)
            .ok_or(NC_E_OUT_OF_RANGE)?;
        #[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan"))]
        account.trim_idle(next);
        account.pending.set(next);
        allocation.count = bytes as u64;
        Ok(())
    }

    /// Current reservation, including any charged spare capacity.
    pub(crate) fn bytes(&self) -> usize {
        self._allocation.count as usize
    }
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

/// Retained through completion for a copy or until release for readback.
pub(crate) struct TransferCharge {
    /// Detached resource budget, never an authority to issue further commands.
    account: Rc<Account>,
    /// Requested transfer length.
    count: u64,
}
impl Drop for TransferCharge {
    fn drop(&mut self) {
        self.account.transfers.set(self.account.transfers.get() - self.count);
    }
}

/// Active and idle command-array storage use one ceiling. A cold admission
/// must still fit after unrelated warm traces, even while another use is live.
#[cfg(all(test, any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan")))]
#[test]
fn idle_rows_yield_to_fresh_and_growing_pending_work() {
    let bytes = size_of::<NativeRows>();
    let account = Account::new(RenderBudget {
        pending_bytes: (4 * bytes) as u64,
        ..Default::default()
    })
    .unwrap();
    let weak = Rc::downgrade(&account);
    let mut active = account.pending(bytes).unwrap();
    for _ in 0..3 {
        let (rows, charge) = active.native_rows(bytes, |_| false).unwrap();
        charge.park_native(rows);
    }
    assert_eq!(account.idle_bytes(), (2 * bytes) as u64);
    assert_eq!(account.pending_bytes(), bytes as u64);
    let (rows, charge) = active.native_rows(bytes, |_| true).unwrap();
    assert_eq!(account.idle_bytes(), bytes as u64);
    assert_eq!(account.pending_bytes(), (2 * bytes) as u64);
    charge.park_native(rows);
    let pressure = account.pending(2 * bytes).unwrap();
    assert_eq!(account.idle_bytes(), bytes as u64);
    active.resize_unique(2 * bytes).unwrap();
    assert_eq!(account.idle_bytes(), 0);
    drop(pressure);
    let (rows, charge) = active.native_rows(bytes, |_| false).unwrap();
    charge.park_native(rows);
    drop(active);
    assert_eq!(account.pending_bytes(), 0);
    drop(account);
    assert!(weak.upgrade().is_none());
    let private = Account::blits();
    private.pending(bytes).unwrap().park_native(NativeRows::default());
    assert_eq!(private.idle_bytes(), 0);
}

/// The optional directory can disappear with every slot outstanding.
/// A late return may keep only inline capacity until the next preparation.
#[cfg(all(test, any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan")))]
#[test]
fn late_native_returns_cannot_reallocate_evicted_columns() {
    let bytes = size_of::<NativeRows>();
    let account = Account::new(Default::default()).unwrap();
    let active = account.pending(1).unwrap();
    let checkout = || {
        account.begin_native(4);
        [(); 4].map(|_| active.native_rows(bytes, |_| true).unwrap())
    };
    let park = |set: [(NativeRows, PendingCharge); 4]| {
        for (rows, charge) in set {
            charge.park_native(rows);
        }
    };
    let sets = [checkout(), checkout(), checkout()];
    let directory = account.idle_bytes();
    assert!(directory >= (3 * size_of::<Columns>()) as u64);
    for set in sets {
        park(set);
    }
    assert_eq!(account.idle_bytes(), directory + 2 * bytes as u64);
    assert_eq!(account.native_misses.get(), 12);
    let live = [checkout(), checkout()];
    assert_eq!(account.native_misses.get(), 12);
    assert_eq!(account.idle_bytes(), directory);
    let pressure = account.pending((account.limits.pending_bytes - account.pending_bytes()) as usize).unwrap();
    assert_eq!(account.idle_bytes(), 0);
    for set in live {
        park(set);
    }
    assert_eq!(account.idle_bytes(), 2 * bytes as u64);
    drop((pressure, active));
    assert_eq!(account.pending_bytes(), 0);
    drop(account.pending(account.limits.pending_bytes as usize).unwrap());
    assert_eq!(account.idle_bytes(), 0);
}
