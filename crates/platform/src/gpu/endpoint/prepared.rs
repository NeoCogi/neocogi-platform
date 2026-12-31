//! Ordered snapshots belong to a single submission. No caller holds the driver.
use super::*;

/// A malformed envelope must not trigger provider calls or allocation.
pub(super) fn validate_info(info: RenderInfo) -> Result<(), NcStatus> {
    if info.invocation == 0 || info.size.width <= 0 || info.size.height <= 0 {
        return Err(NC_E_INVALID_ARG);
    }
    Ok(())
}

/// Synchronous inspection owns the authenticated prefix across callbacks.
/// On success the same allocation moves into native preparation.
pub(crate) struct Submission<B: NativeResources> {
    /// The complete list fits before the first stream callback.
    blocks: Vec<Rc<Block<B>>>,
}

impl<B: NativeResources> Submission<B> {
    /// Reserve all references before asking the provider for any of them.
    pub(super) fn new(count: usize) -> Result<Self, NcStatus> {
        Ok(Self {
            blocks: crate::gpu::resource::batch::reserve(count)?,
        })
    }

    /// Only immutable snapshots survive the next provider call.
    pub(super) fn read(&mut self, info: RenderInfo, stream: ComRef<'_, IRenderStreamAbi>, resources: &mut ResourceManager<B>) -> Result<(), RenderError> {
        Self::read_into(&mut self.blocks, info, stream, resources)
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
            block.freeze_uploads();
            destination.push(block);
        }
        Ok(())
    }
    /// Validate authenticated snapshots after all stream callbacks return.
    pub(super) fn validate(self, core: &Rc<B::Core>, target: SubmissionTarget<'_, B>) -> Result<ValidatedBlocks<B>, RenderError> {
        ValidatedBlocks::ordered(self.blocks, core, target, &[])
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
    blocks: Vec<Rc<Block<B>>>,
    /// Derived from the same target used for every compatibility check.
    destination: Destination,
}
impl<B: NativeResources> ValidatedBlocks<B> {
    /// Copy borrowed snapshots for trusted internal passes.
    pub(super) fn new(blocks: &[Rc<Block<B>>], core: &Rc<B::Core>, target: SubmissionTarget<'_, B>) -> Result<Self, RenderError> {
        let mut pending = crate::gpu::resource::batch::reserve(blocks.len())?;
        // Internal blits bypass stream inspection but consume the same
        // transient uniforms. Publish their bytes before native validation.
        for block in blocks {
            block.freeze_uploads();
            pending.push(block.clone());
        }
        Self::ordered(pending, core, target, &[])
    }
    /// A pass binding must have an earlier producer. The builder already
    /// authenticated the precise target and its stored aspect.
    pub(super) fn ordered(
        blocks: Vec<Rc<Block<B>>>,
        core: &Rc<B::Core>,
        target: SubmissionTarget<'_, B>,

        outputs: &[PassImages<B::Image>],
    ) -> Result<Self, RenderError> {
        for block in &blocks {
            block.admit_on(core)?;
            if block.inputs().any(|input| input.producer as usize >= outputs.len()) {
                return Err(RENDER_E_STATE.into());
            }
            target.check(block.target())?;
        }
        {
            for block in &blocks {
                block.prepare_links()?;
            }
        }
        Ok(ValidatedBlocks {
            blocks,

            destination: if matches!(target, SubmissionTarget::Exact(_)) {
                Destination::Offscreen
            } else {
                Destination::Window
            },
        })
    }
    /// Only trusted window blocks can draw to the physical presentation image.
    #[cfg(any(feature = "vulkan", feature = "wgpu"))]
    pub(super) fn present(blocks: &[Rc<Block<B>>], core: &Rc<B::Core>) -> Result<Self, RenderError> {
        let mut validated = Self::new(blocks, core, SubmissionTarget::Framebuffer)?;
        validated.destination = Destination::Present;
        Ok(validated)
    }

    /// Hand the accepted list and destination class to the selected renderer.
    pub(super) fn into_parts(self) -> (Vec<Rc<Block<B>>>, Destination) {
        (self.blocks, self.destination)
    }
}

#[cfg(test)]
mod tests;
