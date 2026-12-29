//! Ordered snapshots belong to a single submission. No caller holds the driver.
use super::*;

/// A malformed envelope must not trigger provider calls or allocation.
pub(super) fn validate_info(info: RenderInfo) -> Result<(), NcStatus> {
    if info.invocation == 0 || info.size.width <= 0 || info.size.height <= 0 || info.block_count > MAX_RENDER_BLOCKS {
        return Err(NC_E_INVALID_ARG);
    }
    Ok(())
}

/// Borrow only the recording scratch vector for the duration of one call.
/// No device field is moved out. Dropping this borrow releases snapshots
/// on success, partial reads, driver errors and Rust unwinding.
pub(super) struct Submission<'a, B: NativeResources>(&'a mut Vec<Rc<Block<B>>>);

impl<B: NativeResources> Drop for Submission<'_, B> {
    fn drop(&mut self) {
        self.0.clear()
    }
}
impl<'a, B: NativeResources> Submission<'a, B> {
    /// The previous call released its snapshots but kept vector capacity.
    pub(super) fn new(storage: &'a mut Vec<Rc<Block<B>>>) -> Self {
        debug_assert!(storage.is_empty());
        Self(storage)
    }
    /// Consume each interface while its stream borrow is live. Only immutable
    /// snapshots survive the next provider call.
    pub(super) fn read(&mut self, info: RenderInfo, stream: ComRef<'_, IRenderStreamAbi>, resources: &mut ResourceManager<B>) -> Result<(), RenderError> {
        self.0.try_reserve(info.block_count as usize).map_err(|_| NC_E_OUT_OF_MEMORY)?;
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
            self.0.push(block);
        }
        Ok(())
    }
    /// Transfer exactly the separately reserved, complete batch contribution.
    pub(super) fn take(self) -> Vec<Rc<Block<B>>> {
        std::mem::take(self.0)
    }
    /// Validate authenticated snapshots after all stream callbacks return.
    pub(super) fn validate(&self, core: &Rc<B::Core>, target: SubmissionTarget<'_, B>, account: &Rc<Account>) -> Result<ValidatedBlocks<'_, B>, RenderError> {
        ValidatedBlocks::new(self.0, core, target, account)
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

/// Only this module can construct a batch. Its lifetime prevents releasing
/// any snapshot before native execution has consumed the entire frame.
pub(crate) struct ValidatedBlocks<'a, B: NativeResources> {
    /// Accepted blocks in stream order.
    blocks: &'a [Rc<Block<B>>],
    /// Delay native uploads until the final drawable check.
    pub(super) deferred: bool,
    /// Native outputs of earlier operations, scoped to this one preparation.
    pub(super) outputs: &'a [PassImages<B::Image>],
    /// Derived from the same target used for every compatibility check.
    destination: Destination,
    /// The device selects the allocation budget for links and per-execution results.
    account: Rc<Account>,
}
impl<'a, B: NativeResources> ValidatedBlocks<'a, B> {
    /// The test-only measurement path also receives immutable snapshots.
    /// Check the entire list before either caller selects a context.
    pub(super) fn new(blocks: &'a [Rc<Block<B>>], core: &Rc<B::Core>, target: SubmissionTarget<'_, B>, account: &Rc<Account>) -> Result<Self, RenderError> {
        Self::ordered(blocks, core, target, account, &[])
    }
    /// A pass binding must have an earlier producer. The builder already
    /// authenticated the precise target and its stored aspect.
    pub(super) fn ordered(
        blocks: &'a [Rc<Block<B>>],
        core: &Rc<B::Core>,
        target: SubmissionTarget<'_, B>,
        account: &Rc<Account>,
        outputs: &'a [PassImages<B::Image>],
    ) -> Result<Self, RenderError> {
        for block in blocks {
            block.admit_on(core)?;
            if block.inputs().any(|input| input.producer as usize >= outputs.len()) {
                return Err(RENDER_E_STATE.into());
            }
            target.check(block.target())?;
        }
        {
            crate::gpu::record::FrameCounters::validate_stream(blocks, &account.limits)?;
            for block in blocks {
                block.prepare_links(account)?;
            }
        }
        Ok(ValidatedBlocks {
            blocks,
            outputs,
            deferred: false,
            account: account.clone(),
            destination: if matches!(target, SubmissionTarget::Exact(_)) {
                Destination::Offscreen
            } else {
                Destination::Window
            },
        })
    }
    /// Retain inputs for a single issue boundary shared by multiple passes.
    pub(super) fn defer(mut self) -> Self {
        self.deferred = true;
        self
    }
    /// Only trusted window blocks can draw to the physical presentation image.
    #[cfg(any(feature = "vulkan", feature = "wgpu"))]
    pub(super) fn present(blocks: &'a [Rc<Block<B>>], core: &Rc<B::Core>, account: &Rc<Account>) -> Result<Self, RenderError> {
        let mut validated = Self::new(blocks, core, SubmissionTarget::Framebuffer, account)?;
        validated.destination = Destination::Present;
        Ok(validated)
    }

    /// Hand the accepted list and destination class to the selected renderer.
    pub(super) fn into_parts(self) -> (&'a [Rc<Block<B>>], Destination, Rc<Account>) {
        (self.blocks, self.destination, self.account)
    }
}

#[cfg(test)]
mod tests;
