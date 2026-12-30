//! Ordered snapshots belong to a single submission. No caller holds the driver.
use super::*;

/// A malformed envelope must not trigger provider calls or allocation.
pub(super) fn validate_info(info: RenderInfo) -> Result<(), NcStatus> {
    if info.invocation == 0 || info.size.width <= 0 || info.size.height <= 0 || info.block_count > MAX_RENDER_BLOCKS {
        return Err(NC_E_INVALID_ARG);
    }
    Ok(())
}

/// The sole synchronous scratch vector is empty whenever it is parked.
pub(crate) type Inspection<B> = std::cell::Cell<Vec<Rc<Block<B>>>>;

/// No account borrow survives a stream callback. The active charge
/// covers the complete vector on errors and normal returns alike.
pub(crate) struct Submission<'a, B: NativeResources> {
    /// The authenticated prefix and the exact capacity reserved for it.
    blocks: batch::ChargedList<Rc<Block<B>>>,
    /// Optional native cache, empty throughout this call.
    cache: Option<(&'a Account, &'a Inspection<B>)>,
}
impl<B: NativeResources> Drop for Submission<'_, B> {
    fn drop(&mut self) {
        self.blocks.items.clear();
        if let Some((account, cache)) = self.cache {
            account.park_inspection(cache, std::mem::take(&mut self.blocks.items));
        }
    }
}

impl<'a, B: NativeResources> Submission<'a, B> {
    /// Reserve an exact capacity before any stream callback, whether
    /// starting cold or checking out a previous inspection's vector.
    pub(super) fn new(account: &'a Rc<Account>, cache: Option<&'a Inspection<B>>, count: usize) -> Result<Self, NcStatus> {
        let items = cache.map(|slot| account.take_inspection(slot)).unwrap_or_default();
        let blocks = batch::ChargedList::with_storage(account, count, items)?;
        Ok(Self {
            blocks,
            cache: cache.map(|slot| (account.as_ref(), slot)),
        })
    }
    /// Only immutable snapshots survive the next provider call.
    pub(super) fn read(&mut self, info: RenderInfo, stream: ComRef<'_, IRenderStreamAbi>, resources: &mut ResourceManager<B>) -> Result<(), RenderError> {
        Self::read_into(&mut self.blocks.items, info, stream, resources)
    }

    /// Read into an already reserved list. Its owner handles cleanup on every exit.
    pub(super) fn read_into(
        destination: &mut Vec<Rc<Block<B>>>,
        info: RenderInfo,
        stream: ComRef<'_, IRenderStreamAbi>,
        resources: &mut ResourceManager<B>,
    ) -> Result<(), RenderError> {
        debug_assert!(destination.is_empty() && destination.capacity() >= info.block_count as usize);
        let bounds = Rect {
            x: 0,
            y: 0,
            width: info.size.width,
            height: info.size.height,
        };
        for index in 0..info.block_count {
            let token = stream.view(info.invocation, index).into_result().map_err(|status| {
                // A resize retry can be authorized only by our own drawable check.
                preparation_error(if status == RENDER_E_WINDOW_RETRY { RENDER_E_STATE } else { status })
            })?;
            let block = resources.block_snapshot(token).map_err(preparation_error)?;
            if !crate::gpu::scope::contains(bounds, block.root().target) {
                return Err(preparation_error(NC_E_INVALID_ARG));
            }
            resources.seal_block(&block);
            destination.push(block);
        }
        Ok(())
    }
    /// Validate authenticated snapshots after all stream callbacks return.
    pub(super) fn validate(&self, core: &Rc<B::Core>, target: SubmissionTarget<'_, B>, account: &Rc<Account>) -> Result<ValidatedBlocks<B>, RenderError> {
        let mut validated = ValidatedBlocks::new(&self.blocks.items, core, target, account)?;
        validated.replay = crate::gpu::resource::batch::reserve_replay(&self.blocks.items, account)?;
        Ok(validated)
    }
}

/// Distinguish an application window pass from the final private draw
/// that presents an already rendered image on a render-only surface.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Destination {
    /// An application frame for the active surface generation.
    Window,
    /// An image or explicit set of attachments.
    Offscreen,
    /// The physical swapchain itself, bypassing intermediate selection.
    #[cfg(any(feature = "vulkan", feature = "wgpu"))]
    Present,
}

/// Own each authenticated snapshot until native lowering. Ordered passes
/// move the builder's allocation here, leaving no logical query ranges in
/// the completion proof. No borrowed stream survives inspection.
pub(crate) struct ValidatedBlocks<B: NativeResources> {
    /// Accepted blocks in stream order.
    blocks: batch::ChargedList<Rc<Block<B>>>,
    /// Derived from the same target used for every compatibility check.
    destination: Destination,
    /// The device selects the allocation budget for links and per-execution results.
    account: Rc<Account>,
    /// Batch entries and direct frames have their own replay owners.
    replay: Option<PendingCharge>,
}
/// Admission charges accompany the snapshots into compilation.
type ValidatedParts<B> = (batch::ChargedList<Rc<Block<B>>>, Destination, Rc<Account>, Option<PendingCharge>);

impl<B: NativeResources> ValidatedBlocks<B> {
    /// Synchronous inspection has an independent, reusable array. Only the
    /// duration of lowering needs a separate copy of those references.
    pub(super) fn new(blocks: &[Rc<Block<B>>], core: &Rc<B::Core>, target: SubmissionTarget<'_, B>, account: &Rc<Account>) -> Result<Self, RenderError> {
        let mut pending = batch::ChargedList::new(account, blocks.len())?;
        pending.items.extend_from_slice(blocks);
        Self::ordered(pending, core, target, account, &[])
    }
    /// A pass binding must have an earlier producer. The builder already
    /// authenticated the precise target and its stored aspect.
    pub(super) fn ordered(
        blocks: batch::ChargedList<Rc<Block<B>>>,
        core: &Rc<B::Core>,
        target: SubmissionTarget<'_, B>,
        account: &Rc<Account>,
        outputs: &[PassImages<B::Image>],
    ) -> Result<Self, RenderError> {
        for block in &blocks.items {
            block.admit_on(core)?;
            if block.inputs().any(|input| input.producer as usize >= outputs.len()) {
                return Err(RENDER_E_STATE.into());
            }
            target.check(block.target())?;
        }
        {
            crate::gpu::record::FrameCounters::validate_stream(&blocks.items, &account.limits)?;
            for block in &blocks.items {
                block.prepare_links(account)?;
            }
        }
        Ok(ValidatedBlocks {
            blocks,
            account: account.clone(),
            replay: None,
            destination: if matches!(target, SubmissionTarget::Exact(_)) {
                Destination::Offscreen
            } else {
                Destination::Window
            },
        })
    }
    /// Only trusted window blocks can draw to the physical presentation image.
    #[cfg(any(feature = "vulkan", feature = "wgpu"))]
    pub(super) fn present(blocks: &[Rc<Block<B>>], core: &Rc<B::Core>, account: &Rc<Account>) -> Result<Self, RenderError> {
        let mut validated = Self::new(blocks, core, SubmissionTarget::Framebuffer, account)?;
        validated.destination = Destination::Present;
        Ok(validated)
    }

    /// Hand the accepted list and destination class to the selected renderer.
    pub(super) fn into_parts(self) -> ValidatedParts<B> {
        (self.blocks, self.destination, self.account, self.replay)
    }
}

#[cfg(test)]
mod tests;
