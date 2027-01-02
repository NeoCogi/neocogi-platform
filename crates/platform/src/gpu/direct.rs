//! One exclusive Rust frame. Only trusted fixtures can append authenticated
//! recordings. Holding snapshots does not acquire a drawable or issue commands.
use crate::gpu::{
    abi::*,
    native::NativeResources,
    record::{Block},
    target::SurfaceTarget,
};
use neocogi_com_sdk::{NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_MEMORY};
use neocogi_platform::render::{FrameError, FrameInfo};
use std::rc::Rc;

/// A fresh physical output gets an equally fresh logical identity.
pub(crate) fn identity<B: NativeResources>(core: &Rc<B::Core>, image: &B::Image) -> Rc<SurfaceTarget<B>> {
    SurfaceTarget::blit(core.clone(), B::image_format(image))
}

/// Read the checked extent shared by recording and native realization.
pub(crate) fn size(info: FrameInfo) -> Size {
    let dim = info.dimensions();
    Size { width: dim.width, height: dim.height }
}

/// The first error cancels the entire list, including earlier good draws.
pub(crate) struct Replay<B: NativeResources> {
    /// Preserve sealed occurrences in painter order until lowering.
    blocks: Vec<Rc<Block<B>>>,
    /// Reject the whole frame if an application ignores an earlier error.
    error: Option<FrameError>,
}

impl<B: NativeResources> Default for Replay<B> {
    fn default() -> Self {
        Self { blocks: Vec::new(), error: None }
    }
}

impl<B: NativeResources> Replay<B> {
    /// Native COM frames do not enqueue any direct snapshots.
    #[cfg(feature = "vulkan")]
    pub(crate) fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// A rejected list must fail before even selecting the target.
    pub(crate) fn check(&self) -> Result<(), FrameError> {
        self.error.as_ref().map_or(Ok(()), |error| Err(error.clone()))
    }

    /// Authenticate the actual window or exact independent output, even for
    /// empty blocks. No direct path exists for pass inputs or result slots.
    pub(crate) fn push(&mut self, core: &Rc<B::Core>, size: Size, target: Option<&Rc<SurfaceTarget<B>>>, block: &Rc<Block<B>>) -> Result<(), FrameError> {
        self.check()?;
        if let Err(status) = self.admit(core, size, target, block) {
            let error = FrameError::from(RenderError::from(status));
            *self = Self {
                error: Some(error.clone()),
                ..Self::default()
            };
            return Err(error);
        }
        self.blocks.push(block.clone());
        Ok(())
    }

    /// Reserve list capacity before retaining the block.
    fn admit(&mut self, core: &Rc<B::Core>, size: Size, target: Option<&Rc<SurfaceTarget<B>>>, block: &Rc<Block<B>>) -> Result<(), NcStatus> {
        block.admit_on(core)?;
        // Direct backend fixtures own a single native drawable. Public
        // device submissions always carry the exact window target.
        match target {
            Some(target) => target.check(block.target())?,
            None if block.target().kind() == RenderSurfaceKind::Framebuffer => {}
            None => return Err(RENDER_E_OWNER),
        }
        if !crate::gpu::scope::contains(
            Rect {
                x: 0,
                y: 0,
                width: size.width,
                height: size.height,
            },
            block.root().target,
        ) {
            return Err(NC_E_INVALID_ARG);
        }
        if !block.operations.is_empty() || block.inputs().next().is_some() {
            return Err(RENDER_E_UNSUPPORTED);
        }
        self.blocks.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        Ok(())
    }

    /// Check every link before starting native preparation.
    pub(crate) fn lower<T>(&self, mut lower: impl FnMut(&Block<B>) -> Result<T, FrameError>) -> Result<Vec<T>, FrameError> {
        self.check()?;
        let mut commands = crate::gpu::resource::batch::reserve(self.blocks.len()).map_err(RenderError::from)?;
        for block in &self.blocks {
            block.prepare_links()?;
        }
        for block in &self.blocks {
            commands.push(lower(block)?);
        }
        Ok(commands)
    }
}
