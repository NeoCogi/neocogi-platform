//! Single-use batches own their passes, including the exact selected destinations.
use super::*;
use crate::gpu::device::Pass;
/// Reserve a list before the first callback or native operation that writes it.
pub(crate) fn reserve<T>(count: usize) -> Result<Vec<T>, NcStatus> {
    let mut list = Vec::new();
    #[cfg(test)]
    if count != 0 {
        crate::gpu::testing::reservation()?;
    }
    list.try_reserve_exact(count).map_err(|_| NC_E_OUT_OF_MEMORY)?;
    Ok(list)
}

/// An explicit render target or the final drawable, never an implicit image.
pub(crate) enum Destination<B: NativeResources> {
    /// Retain selection and attachment identities across handle drop.
    Target(Rc<SurfaceTarget<B>>),
    /// Exact drawable, even for a pass with no draws, and optional pixel read.
    Window(Rc<SurfaceTarget<B>>, Option<Rect>),
}
/// One operation in program order, including blits in the index space.
pub(crate) enum Op<B: NativeResources> {
    /// Validated attachment operations and captured draw inputs.
    Pass(Destination<B>, Pass, Option<PassCommands<B>>),
    /// Source and destination are fixed selections, resolved in list order.
    Blit(Rc<SurfaceTarget<B>>, Rc<SurfaceTarget<B>>, GpuBlit),
}
/// A builder owns its snapshots until the first authenticated submit attempt.
pub(crate) struct Builder<B: NativeResources> {
    /// None after submission, including a rejected submission.
    pub(crate) list: Option<Vec<Op<B>>>,
}
impl<B: NativeResources> Builder<B> {
    /// Check ordering and the ABI index before adding a new entry.
    pub(crate) fn check(&self) -> Result<(), NcStatus> {
        let entries = self.list.as_ref().ok_or(RENDER_E_STATE)?;
        if matches!(entries.last(), Some(Op::Pass(Destination::Window(..), ..))) {
            return Err(RENDER_E_STATE);
        }
        u32::try_from(entries.len()).map_err(|_| NC_E_OUT_OF_RANGE)?;
        Ok(())
    }

    /// Grow only after successful inspection. Failure leaves the recorded prefix intact.
    pub(crate) fn push(&mut self, op: Op<B>) -> Result<PassIndex, NcStatus> {
        let list = self.list.as_mut().ok_or(RENDER_E_STATE)?;
        let index = u32::try_from(list.len()).map_err(|_| NC_E_OUT_OF_RANGE)?;
        #[cfg(test)]
        crate::gpu::testing::reservation()?;
        list.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        list.push(op);
        Ok(PassIndex { value: index })
    }
}

impl<B: NativeResources> ResourceManager<B> {
    /// Never expose an unauthenticated registration even if allocation fails.
    pub(crate) fn new_batch(&mut self) -> Result<ComBox<IRenderBatchAbi>, NcStatus> {
        self.issue::<IRenderBatchAbi>(Rc::downgrade(&self.framebuffer.core), RefCell::new(Builder { list: Some(Vec::new()) }))
    }
}
