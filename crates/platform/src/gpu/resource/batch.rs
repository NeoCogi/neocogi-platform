//! Batch handles authenticate a single-use list. Snapshots outlive all
//! stream callbacks and are independent of public block or target handles.
use super::*;
use crate::gpu::budget::{PendingCharge, ResourceCharge};

/// Limit aggregate work before any stream allocation or callback.
pub(crate) const MAX_OPS: usize = 256;

#[com_object(persist=false,interfaces(IRenderBatch),ownership=exclusive)]
/// Sole public owner. Releasing an unsubmitted list cancels it.
struct Handle {
    /// Same graphics device as every captured block.
    identity: DriverIdentity,
    /// Unique registration protects against address reuse.
    _lifetime: Rc<Registration>,
}
impl IRenderDriverBound for Handle {
    fn driver_identity(&self) -> ComResult<DriverIdentity, NcStatus> {
        ComResult::Ok(self.identity.clone())
    }
}
impl IRenderBatch for Handle {}

/// The capacity charge follows this allocation through planning and native use.
pub(crate) struct ChargedList<T> {
    /// Only append within the preflight capacity.
    pub(crate) items: Vec<T>,
    /// An empty vector has neither storage nor a pending header.
    _capacity: Option<PendingCharge>,
}

impl<T> ChargedList<T> {
    /// Empty builders consume a resource registration, no command bytes.
    pub(crate) fn empty() -> Self {
        Self { items: Vec::new(), _capacity: None }
    }

    /// Give up the allocation and its exact reservation together.
    pub(crate) fn take(&mut self) -> Self {
        std::mem::replace(self, Self::empty())
    }

    /// Direct Rust frames without any replay have no device account.
    /// Reserve those fixed target references before acquisition as well.
    #[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu"))]
    pub(crate) fn frame(account: Option<&Rc<Account>>, count: usize) -> Result<Self, NcStatus> {
        if let Some(account) = account {
            return Self::new(account, count);
        }
        let mut list = Self::empty();
        list.items.try_reserve_exact(count).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        Ok(list)
    }

    /// Private backend fixtures can inject pre-existing native lists
    /// outside a render device budget. Production callers always reserve.
    #[cfg(all(test, any(feature = "vulkan", feature = "wgpu")))]
    pub(crate) fn fixture(items: Vec<T>) -> Self {
        Self { items, _capacity: None }
    }

    /// The allocation, when present, identifies this list's storage budget.
    #[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan"))]
    pub(crate) fn account(&self) -> Option<&Rc<Account>> {
        self._capacity.as_ref().map(PendingCharge::account)
    }

    /// Charge before allocation. Reconcile spare bytes before publishing storage.
    pub(crate) fn new(account: &Rc<Account>, count: usize) -> Result<Self, NcStatus> {
        Self::with_storage(account, count, Vec::new())
    }

    /// Only empty storage matching the requested shape may be reused.
    pub(crate) fn with_storage(account: &Rc<Account>, count: usize, mut items: Vec<T>) -> Result<Self, NcStatus> {
        debug_assert!(items.is_empty());
        if items.capacity() > 0 && items.capacity() != count {
            drop(std::mem::take(&mut items));
        }
        if count == 0 {
            return Ok(Self::empty());
        }
        let bytes = |n: usize| n.checked_mul(size_of::<T>()).ok_or(NC_E_OUT_OF_RANGE);
        let mut capacity = account.pending(bytes(count)?)?;
        #[cfg(test)]
        crate::gpu::testing::reservation()?;
        items.try_reserve_exact(count).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        if items.capacity() != count {
            capacity.resize_unique(bytes(items.capacity())?)?;
        }
        Ok(Self { items, _capacity: Some(capacity) })
    }
}

/// An explicit render target or the final drawable, never an implicit image.
pub(crate) enum Destination<B: NativeResources> {
    /// Retain selection and attachment identities across handle drop.
    Target(Rc<SurfaceTarget<B>>),
    /// Optional pre-presentation pixel read.
    Window(Option<Rect>),
}
/// One operation in program order, including blits in the index space.
pub(crate) enum Op<B: NativeResources> {
    /// All contributions were authenticated while the stream lent them.
    Pass(Destination<B>, GpuPassInfo, ChargedList<Rc<Block<B>>>),
    /// Source and destination are fixed selections, resolved in list order.
    Blit(Rc<SurfaceTarget<B>>, Rc<SurfaceTarget<B>>, GpuBlit),
}
/// Capacity remains charged until the operation is consumed or cancelled.
pub(crate) struct Entry<B: NativeResources> {
    /// Unissued work.
    pub(crate) op: Op<B>,
    /// Each block occurrence has a logical cost independent of physical capacity.
    _replay: Option<PendingCharge>,
}
/// The registered handle cannot be reused after taking its contents.
pub(crate) struct Builder<B: NativeResources> {
    /// None after any authenticated submit attempt.
    pub(crate) list: Option<ChargedList<Entry<B>>>,
    /// Combined block ceiling across all passes.
    count: u32,
    /// Count even empty or consumed builders against device limits.
    _owner: ResourceCharge,
}
impl<B: NativeResources> Builder<B> {
    /// Authenticate the list and bound the entire prefix before any provider calls.
    pub(crate) fn check(&self, count: u32) -> Result<(), NcStatus> {
        let entries = &self.list.as_ref().ok_or(RENDER_E_STATE)?.items;
        if matches!(entries.last().map(|e| &e.op), Some(Op::Pass(Destination::Window(_), ..))) {
            return Err(RENDER_E_STATE);
        }
        if entries.len() >= MAX_OPS || count > MAX_RENDER_BLOCKS - self.count {
            return Err(NC_E_OUT_OF_RANGE);
        }
        Ok(())
    }

    /// Reserve a separate candidate. A failing callback cannot affect this builder,
    /// even when its current list is full. Both allocations are charged until commit.
    pub(crate) fn candidate(&self, account: &Rc<Account>) -> Result<Option<ChargedList<Entry<B>>>, NcStatus> {
        let entries = &self.list.as_ref().ok_or(RENDER_E_STATE)?.items;
        (entries.len() == entries.capacity())
            .then(|| ChargedList::new(account, entries.len() + 1))
            .transpose()
    }

    /// Commit the complete add only after all stream and replay charges succeed.
    pub(crate) fn push(&mut self, op: Op<B>, candidate: Option<ChargedList<Entry<B>>>, account: &Rc<Account>) -> Result<u32, NcStatus> {
        let count = if let Op::Pass(_, _, blocks) = &op { blocks.items.len() as u32 } else { 0 };
        let list = self.list.as_mut().ok_or(RENDER_E_STATE)?;
        let index = list.items.len() as u32;
        let entry = Entry::new(op, account)?;
        if let Some(mut next) = candidate {
            next.items.append(&mut list.items);
            *list = next;
        }
        debug_assert!(list.items.len() < list.items.capacity());
        list.items.push(entry);
        self.count += count;
        Ok(index)
    }
}

/// Admission is per occurrence, even for repeated references to one
/// immutable block. One guard covers the whole pass until its last use.
pub(crate) fn reserve_replay<B: NativeResources>(blocks: &[Rc<Block<B>>], account: &Rc<Account>) -> Result<Option<PendingCharge>, NcStatus> {
    let bytes = blocks
        .iter()
        .try_fold(0usize, |total, block| total.checked_add(block.replay_bytes()))
        .ok_or(NC_E_OUT_OF_RANGE)?;
    (bytes != 0).then(|| account.pending(bytes)).transpose()
}

impl<B: NativeResources> Entry<B> {
    /// The one-pass adapters charge the same replay cost as a builder.
    pub(crate) fn new(op: Op<B>, account: &Rc<Account>) -> Result<Self, NcStatus> {
        let replay = match &op {
            Op::Pass(_, _, blocks) => reserve_replay(&blocks.items, account)?,
            Op::Blit(..) => None,
        };
        Ok(Entry { op, _replay: replay })
    }
}
impl<B: NativeResources> ResourceManager<B> {
    /// Never expose an unauthenticated registration even if allocation fails.
    pub(crate) fn new_batch(&mut self, identity: DriverIdentity, account: &Rc<Account>) -> Result<ComBox<IRenderBatchAbi>, NcStatus> {
        let batch = Builder {
            list: Some(ChargedList::empty()),
            count: 0,
            _owner: account.resource()?,
        };
        let lifetime = self.batches.registration();
        let marker = Rc::downgrade(&lifetime);
        let handle = ComBox::<IRenderBatchAbi>::try_new(Handle { identity, _lifetime: lifetime })?;
        self.batches.insert(handle.as_com_ref(), marker, batch)?;
        Ok(handle)
    }
}
