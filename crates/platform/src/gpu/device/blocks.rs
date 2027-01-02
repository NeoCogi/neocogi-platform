//! Ordered snapshots belong to a single submission. No caller holds the driver.
use super::*;

/// A malformed envelope must not trigger provider calls or allocation.
pub(super) fn validate_info(info: RenderInfo) -> Result<(), NcStatus> {
    if info.invocation == 0 || info.size.width <= 0 || info.size.height <= 0 {
        return Err(NC_E_INVALID_ARG);
    }
    Ok(())
}

/// Reject an inconsistent direct input before observing a drawable,
/// reserving the occurrence list or invoking an application provider.
pub(super) fn validate_count(input: &RenderBlocks<'_>, count: u32) -> Result<(), NcStatus> {
    match (input, count) {
        (RenderBlocks::Empty, 0) | (RenderBlocks::One(_), 1) | (RenderBlocks::Stream(_), _) => Ok(()),
        _ => Err(NC_E_INVALID_ARG),
    }
}

/// The caller checked count and extent before querying live state. A failed
/// callback or invalid borrow drops the prefix before pass construction.
pub(super) fn snapshot_blocks<B: NativeResources>(
    resources: &ResourceManager<B>,
    info: RenderInfo,
    input: RenderBlocks<'_>,
) -> Result<Vec<Rc<PassCommands<B>>>, RenderError> {
    let mut blocks = crate::gpu::resource::batch::reserve(info.block_count as usize)?;
    let bounds = Rect {
        x: 0,
        y: 0,
        width: info.size.width,
        height: info.size.height,
    };
    let mut capture = |token: ComRef<'_, IRenderViewBlockAbi>| -> Result<(), RenderError> {
        let block = resources.block_snapshot(token).map_err(preparation_error)?;
        if !crate::gpu::scope::contains(bounds, block.root().target) {
            return Err(preparation_error(NC_E_INVALID_ARG));
        }
        blocks.push(block);
        Ok(())
    };
    match input {
        RenderBlocks::Empty => {}
        RenderBlocks::One(block) => capture(block)?,
        RenderBlocks::Stream(provider) => {
            for index in 0..info.block_count {
                let token = provider.view(info.invocation, index).into_result().map_err(|status| {
                    // Only the device can authorize a resize retry.
                    preparation_error(if status == RENDER_E_WINDOW_RETRY { RENDER_E_STATE } else { status })
                })?;
                capture(token)?;
            }
        }
    }
    Ok(blocks)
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
    blocks: Vec<Rc<PassCommands<B>>>,
    /// Derived from the same target used for every compatibility check.
    destination: Destination,
}
impl<B: NativeResources> ValidatedBlocks<B> {
    /// Copy borrowed snapshots for trusted internal passes.
    pub(super) fn new(blocks: &[Rc<PassCommands<B>>], target: &Rc<SurfaceTarget<B>>) -> Result<Self, RenderError> {
        let mut pending = crate::gpu::resource::batch::reserve(blocks.len())?;
        pending.extend_from_slice(blocks);
        Ok(Self::admit(pending, target, &[])?.take())
    }
    /// The device obtained the block and destination through local handles or
    /// its own private pass. Exact target identity includes its physical core.
    /// An accepted batch prefix is append-only. Check membership once
    /// against that prefix, before committing this operation to the list.
    pub(super) fn admit(
        blocks: Vec<Rc<PassCommands<B>>>,
        target: &Rc<SurfaceTarget<B>>,
        prior: &[crate::gpu::resource::batch::Op<B>],
    ) -> Result<Self, RenderError> {
        for block in &blocks {
            target.check(block.target())?;
            for input in block.inputs() {
                batch::check_input(prior, input)?;
            }
        }
        let destination = if target.kind() == RenderSurfaceKind::Framebuffer { Destination::Window } else { Destination::Offscreen };
        Ok(Self { blocks, destination })
    }

    /// Move the list into native preparation. Until this point later
    /// recordings may still append disjoint slices to the same upload.
    pub(super) fn take(&mut self) -> Self {
        for block in &self.blocks {
            block.freeze_uploads();
        }
        Self { blocks: std::mem::take(&mut self.blocks), destination: self.destination }
    }

    /// Only trusted window blocks can draw to the physical presentation image.
    #[cfg(any(feature = "vulkan", feature = "wgpu"))]
    pub(super) fn present(target: &Rc<SurfaceTarget<B>>, blocks: &[Rc<PassCommands<B>>]) -> Result<Self, RenderError> {
        let mut validated = Self::new(blocks, target)?;
        validated.destination = Destination::Present;
        Ok(validated)
    }

    /// Hand the accepted list and destination class to the selected renderer.
    pub(super) fn into_parts(self) -> (Vec<Rc<PassCommands<B>>>, Destination) {
        (self.blocks, self.destination)
    }
}

#[cfg(test)]
#[path = "blocks_tests.rs"]
mod tests;
