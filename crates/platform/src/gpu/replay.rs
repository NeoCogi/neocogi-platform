//! Direct Rust frames clear their destination. Only linked test fixtures
//! can supply one recorded pass to exercise the native lowering path.
use crate::gpu::{abi::Size, device::backend_driver::Backend, record::PassCommands};
use neocogi_platform::render::{FrameError, FrameInfo};
#[cfg(any(test, feature = "test-support"))]
use crate::gpu::{native::NativeResources, target::SurfaceTarget};
#[cfg(any(test, feature = "test-support"))]
use std::rc::Rc;

/// A fresh physical output gets an equally fresh logical identity.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn identity<B: NativeResources>(core: &Rc<B::Core>, image: &B::Image) -> Rc<SurfaceTarget<B>> {
    SurfaceTarget::blit(core.clone(), B::image_format(image))
}

/// Read the checked extent shared by recording and native realization.
pub(crate) fn size(info: FrameInfo) -> Size {
    let dim = info.dimensions();
    Size { width: dim.width, height: dim.height }
}

/// Production frames carry only the empty variant. Tests can attach one
/// command array and a rejected frame cannot issue even its clear.
#[derive(Default)]
pub(crate) enum DirectPass {
    /// A native framework frame has no application drawing entry point.
    #[default]
    Empty,
    /// Issuance borrows the fixture's immutable commands through lowering.
    #[cfg(any(test, feature = "test-support"))]
    Recorded(Rc<PassCommands<Backend>>),
    /// Remember the first validation failure until finish.
    #[cfg(any(test, feature = "test-support"))]
    Rejected(FrameError),
}

impl DirectPass {
    /// Check before selection, preparation or acquisition.
    pub(crate) fn commands(&self) -> Result<Option<&PassCommands<Backend>>, FrameError> {
        match self {
            Self::Empty => Ok(None),
            #[cfg(any(test, feature = "test-support"))]
            Self::Recorded(pass) => Ok(Some(pass)),
            #[cfg(any(test, feature = "test-support"))]
            Self::Rejected(error) => Err(error.clone()),
        }
    }
    /// Authenticate even an empty draw sequence. Direct fixture frames have
    /// no receipt, prior pass inputs or second destination.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn attach(
        &mut self,
        core: &Rc<<Backend as NativeResources>::Core>,
        size: Size,
        target: Option<&Rc<SurfaceTarget<Backend>>>,
        pass: &Rc<PassCommands<Backend>>,
    ) -> Result<(), FrameError> {
        use crate::gpu::abi::*;
        let validate = || -> Result<(), FrameError> {
            if self.commands()?.is_some() {
                return Err(RenderError::from(RENDER_E_STATE).into());
            }
            pass.admit_on(core).map_err(RenderError::from)?;
            match target {
                Some(target) => target.check(pass.target()).map_err(RenderError::from)?,
                None if pass.target().kind() == RenderSurfaceKind::Framebuffer => {}
                None => return Err(RenderError::from(RENDER_E_OWNER).into()),
            }
            if pass.size.width > size.width || pass.size.height > size.height {
                return Err(RenderError::from(neocogi_com_sdk::NC_E_INVALID_ARG).into());
            }
            if !pass.operations.is_empty() || pass.inputs().next().is_some() {
                return Err(RenderError::from(RENDER_E_UNSUPPORTED).into());
            }
            Ok(())
        };
        match validate() {
            Ok(()) => {
                *self = Self::Recorded(pass.clone());
                Ok(())
            }
            Err(error) => {
                *self = Self::Rejected(error.clone());
                Err(error)
            }
        }
    }
}
