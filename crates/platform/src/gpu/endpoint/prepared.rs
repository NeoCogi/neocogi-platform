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
    /// This check is deliberately separate from intake. Even the last size
    /// callback can revoke a group used by the first block. A closed group
    /// takes precedence over any target mismatch regardless of painter order.
    pub(super) fn validate(&self, core: &Rc<B::Core>, target: SubmissionTarget<'_, B>) -> Result<ValidatedBlocks<'_, B>, RenderError> {
        ValidatedBlocks::new(self.0, core, target)
    }
}

/// Only this module can construct a batch. Its lifetime prevents releasing
/// any snapshot before native execution has consumed the entire frame.
pub(crate) struct ValidatedBlocks<'a, B: NativeResources> {
    /// Accepted blocks in stream order.
    blocks: &'a [Rc<Block<B>>],
    /// Derived from the same target used for every compatibility check.
    offscreen: bool,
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
            offscreen: matches!(target, SubmissionTarget::Exact(_)),
        })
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

    /// Hand the accepted list and destination class to the selected renderer.
    pub(super) fn into_parts(self) -> (&'a [Rc<Block<B>>], bool) {
        (self.blocks, self.offscreen)
    }
}

#[cfg(test)]
mod tests;
