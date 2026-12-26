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
    pub(super) fn read(&mut self, info: RenderInfo, stream: ComRef<'_, IRenderStreamAbi>, resources: &ResourceManager<B>) -> Result<(), RenderError> {
        self.0.try_reserve(info.block_count as usize).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        let bounds = Rect {
            x: 0,
            y: 0,
            width: info.size.width,
            height: info.size.height,
        };
        for index in 0..info.block_count {
            let token = stream.view(info.invocation, index).into_result().map_err(preparation_error)?;
            let block = resources.block_snapshot(token).map_err(preparation_error)?;
            if !crate::gpu::scope::contains(bounds, block.root().target) {
                return Err(preparation_error(NC_E_INVALID_ARG));
            }
            self.0.push(block);
        }
        Ok(())
    }
    /// Preparing a second internal draw can run the shader writer.
    /// Retain the original groups for a final revocation check afterwards.
    #[cfg(all(feature = "extended-rendering", any(feature = "vulkan", feature = "wgpu")))]
    pub(super) fn retain_blocks(&self) -> Result<Vec<Rc<Block<B>>>, NcStatus> {
        let mut blocks = Vec::new();
        blocks.try_reserve_exact(self.0.len()).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        blocks.extend_from_slice(self.0);
        Ok(blocks)
    }

    /// This check is deliberately separate from intake. Even the last size
    /// callback can revoke a group used by the first block. A closed group
    /// takes precedence over any target mismatch regardless of painter order.
    pub(super) fn validate(&self, core: &Rc<B::Core>, target: SubmissionTarget<'_, B>) -> Result<ValidatedBlocks<'_, B>, RenderError> {
        ValidatedBlocks::new(self.0, core, target)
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
    #[cfg(all(feature = "extended-rendering", any(feature = "vulkan", feature = "wgpu")))]
    Present,
}

/// Only this module can construct a batch. Its lifetime prevents releasing
/// any snapshot before native execution has consumed the entire frame.
pub(crate) struct ValidatedBlocks<'a, B: NativeResources> {
    /// Accepted blocks in stream order.
    blocks: &'a [Rc<Block<B>>],
    /// Derived from the same target used for every compatibility check.
    destination: Destination,
}
impl<'a, B: NativeResources> ValidatedBlocks<'a, B> {
    /// The test-only measurement path also receives immutable snapshots.
    /// Check the entire list before either caller selects a context.
    pub(super) fn new(blocks: &'a [Rc<Block<B>>], core: &Rc<B::Core>, target: SubmissionTarget<'_, B>) -> Result<Self, RenderError> {
        for block in blocks {
            block.admit().map_err(preparation_error)?;
        }
        for block in blocks {
            block.admit_on(core)?;
            target.check(block.target())?;
        }
        #[cfg(feature = "extended-rendering")]
        {
            crate::gpu::record::FrameCounters::validate_stream(blocks)?;
            for block in blocks {
                block.prepare_links()?;
            }
            // A late writer may close any controller, including one whose
            // blocks have already completed their own specialization.
            for block in blocks {
                block.admit().map_err(preparation_error)?;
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
    /// Only passes admitting new query results need to reclaim the last
    /// native query allocations before preparation.
    #[cfg(feature = "extended-rendering")]
    pub(super) fn has_queries(&self) -> bool {
        self.blocks.iter().any(|block| !block.operations.is_empty())
    }

    /// The final drawable callback follows the writer calls and can still
    /// revoke any earlier block before driver work begins.
    #[cfg(feature = "extended-rendering")]
    pub(super) fn recheck(&self) -> Result<(), RenderError> {
        for block in self.blocks {
            block.admit().map_err(preparation_error)?;
        }
        Ok(())
    }

    /// Only trusted window blocks can draw to the physical presentation image.
    #[cfg(all(feature = "extended-rendering", any(feature = "vulkan", feature = "wgpu")))]
    pub(super) fn present(blocks: &'a [Rc<Block<B>>], core: &Rc<B::Core>) -> Result<Self, RenderError> {
        let mut validated = Self::new(blocks, core, SubmissionTarget::Framebuffer)?;
        validated.destination = Destination::Present;
        Ok(validated)
    }

    /// Hand the accepted list and destination class to the selected renderer.
    pub(super) fn into_parts(self) -> (&'a [Rc<Block<B>>], Destination) {
        (self.blocks, self.destination)
    }
}

#[cfg(test)]
mod tests;
