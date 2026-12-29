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
    Pass(Destination<B>, GpuPassInfo, Vec<Rc<Block<B>>>),
    /// Source and destination are fixed selections, resolved in list order.
    Blit(Rc<SurfaceTarget<B>>, Rc<SurfaceTarget<B>>, GpuBlit),
}
/// Capacity remains charged until the operation is consumed or cancelled.
pub(crate) struct Entry<B: NativeResources> {
    /// Unissued work.
    pub(crate) op: Op<B>,
    /// Includes references and each repeated block's command storage.
    _charge: PendingCharge,
}
/// The registered handle cannot be reused after taking its contents.
pub(crate) struct Builder<B: NativeResources> {
    /// None after any authenticated submit attempt.
    pub(crate) list: Option<Vec<Entry<B>>>,
    /// Combined block ceiling across all passes.
    count: u32,
    /// Count even empty or consumed builders against device limits.
    _owner: ResourceCharge,
}
impl<B: NativeResources> Builder<B> {
    /// Reserve space before reading a stream. Failed additions are atomic.
    pub(crate) fn reserve(&mut self, count: u32) -> Result<(), NcStatus> {
        let entries = self.list.as_mut().ok_or(RENDER_E_STATE)?;
        if matches!(entries.last().map(|e| &e.op), Some(Op::Pass(Destination::Window(_), ..))) {
            return Err(RENDER_E_STATE);
        }
        if entries.len() >= MAX_OPS || count > MAX_RENDER_BLOCKS - self.count {
            return Err(NC_E_OUT_OF_RANGE);
        }
        entries.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)
    }
    /// Seal ordering and account for each occurrence before installing it.
    pub(crate) fn push(&mut self, op: Op<B>, account: &Rc<Account>) -> Result<u32, NcStatus> {
        let list = self.list.as_mut().ok_or(RENDER_E_STATE)?;
        let index = list.len() as u32;
        let count = if let Op::Pass(_, _, blocks) = &op { blocks.len() as u32 } else { 0 };
        list.push(Entry::new(op, account)?);
        self.count += count;
        Ok(index)
    }
}
impl<B: NativeResources> Entry<B> {
    /// The one-pass adapters charge the same replay cost as a builder.
    pub(crate) fn new(op: Op<B>, account: &Rc<Account>) -> Result<Self, NcStatus> {
        let mut bytes = std::mem::size_of::<Entry<B>>();

        if let Op::Pass(_, _, blocks) = &op {
            bytes = bytes.checked_add(size_of_val(blocks.as_slice())).ok_or(NC_E_OUT_OF_RANGE)?;
            for block in blocks {
                bytes = bytes.checked_add(block.replay_bytes()?).ok_or(NC_E_OUT_OF_RANGE)?;
            }
        }
        let charge = account.pending(bytes)?;
        Ok(Entry { op, _charge: charge })
    }
}
impl<B: NativeResources> ResourceManager<B> {
    /// Never expose an unauthenticated registration even if allocation fails.
    pub(crate) fn new_batch(&mut self, identity: DriverIdentity, account: &Rc<Account>) -> Result<ComBox<IRenderBatchAbi>, NcStatus> {
        let batch = Builder {
            list: Some(Vec::new()),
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
