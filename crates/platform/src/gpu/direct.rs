//! One exclusive Rust frame. Only trusted fixtures can append authenticated
//! recordings. Holding snapshots does not acquire a drawable or issue commands.
use crate::gpu::{
    abi::*,
    budget::PendingCharge,
    native::NativeResources,
    record::{Block, FrameCounters},
    resource::batch::ChargedList,
    target::{SubmissionTarget, SurfaceTarget},
};
use neocogi_com_sdk::{NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_RANGE};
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

/// Direct frames share the device's workload and pending-storage limits.
/// The first error cancels the entire list, including earlier good draws.
pub(crate) struct Replay<B: NativeResources> {
    /// Preserve sealed occurrences in painter order until lowering.
    blocks: ChargedList<Rc<Block<B>>>,
    /// Each occurrence consumes the ordinary frame limits.
    work: FrameCounters,
    /// Shared until every native occurrence has retired.
    charge: Option<PendingCharge>,
    /// Reject the whole frame if an application ignores an earlier error.
    error: Option<FrameError>,
}

impl<B: NativeResources> Default for Replay<B> {
    fn default() -> Self {
        Self {
            blocks: ChargedList::empty(),
            work: FrameCounters::default(),
            charge: None,
            error: None,
        }
    }
}

impl<B: NativeResources> Replay<B> {
    /// Native COM frames do not enqueue any direct snapshots.
    #[cfg(feature = "vulkan")]
    pub(crate) fn is_empty(&self) -> bool {
        self.blocks.items.is_empty()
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
        self.blocks.items.push(block.clone());
        Ok(())
    }

    /// Reserve workload and actual list capacity before retaining the block.
    fn admit(&mut self, core: &Rc<B::Core>, size: Size, target: Option<&Rc<SurfaceTarget<B>>>, block: &Rc<Block<B>>) -> Result<(), NcStatus> {
        block.admit_on(core)?;
        target.map_or(SubmissionTarget::Framebuffer, SubmissionTarget::Exact).check(block.target())?;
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
        let account = block.account();
        if self.blocks.items.first().is_some_and(|first| !Rc::ptr_eq(first.account(), account)) {
            return Err(RENDER_E_OWNER);
        }
        let len = self.blocks.items.len();
        if len >= MAX_RENDER_BLOCKS as usize {
            return Err(NC_E_OUT_OF_RANGE);
        }
        self.work.include(std::slice::from_ref(block), &account.limits)?;
        if let Some(charge) = &mut self.charge {
            charge.resize_unique(charge.bytes().checked_add(block.replay_bytes()).ok_or(NC_E_OUT_OF_RANGE)?)?;
        } else if block.replay_bytes() != 0 {
            self.charge = Some(account.pending(block.replay_bytes())?);
        }
        if len == self.blocks.items.capacity() {
            let next = (len * 2).clamp(1, MAX_RENDER_BLOCKS as usize);
            let mut list = match ChargedList::new(account, next) {
                Err(_) if next > len + 1 => ChargedList::new(account, len + 1)?,
                result => result?,
            };
            list.items.append(&mut self.blocks.items);
            self.blocks = list;
        }
        Ok(())
    }

    /// An empty direct frame can be created without a graphics device.
    #[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu"))]
    pub(crate) fn account(&self) -> Option<&Rc<crate::gpu::budget::Account>> {
        self.blocks.account()
    }

    /// Complete all CPU checks before native preparation. Share the logical
    /// replay reservation through the last submitted occurrence.
    pub(crate) fn lower<T>(&self, mut lower: impl FnMut(&Block<B>, Option<PendingCharge>) -> Result<T, FrameError>) -> Result<ChargedList<T>, FrameError> {
        self.check()?;
        let Some(first) = self.blocks.items.first() else {
            return Ok(ChargedList::empty());
        };
        let mut commands = ChargedList::new(first.account(), self.blocks.items.len()).map_err(RenderError::from)?;
        for block in &self.blocks.items {
            block.prepare_links(block.account())?;
        }
        #[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu", feature = "vulkan"))]
        first.account().begin_native(self.blocks.items.len());
        for block in &self.blocks.items {
            commands.items.push(lower(block, self.charge.clone())?);
        }
        Ok(commands)
    }
}
