//! Retained owner common to the build-selected native embedding adapter.
use super::*;
#[cfg(feature = "glow")]
use super::egl::Binding as Provider;
#[cfg(not(feature = "glow"))]
use super::native::Window as Provider;

/// Each source describes one physical generation on one thread.
pub(super) fn source(provider: impl Provider) -> Result<ComArc<IDrawableSourceAbi>, NcStatus> {
    ComArc::try_new(Source {
        generation: Rc::new(Generation {
            provider: Box::new(provider),
            #[cfg(feature = "glow")]
            success: operation_result(Ok(())),
            thread: std::thread::current().id(),
            phase: Cell::new(Phase::Free),
        }),
    })
}

/// Acquisition is exclusive until final release, including an untaken
/// report. A terminal EGL binding failure prevents any further attachment.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Phase {
    /// No presentation owner remains.
    Free,
    /// One acquisition, possibly held only by a late resource.
    Presenting,
    /// A failed EGL operation retired this physical generation.
    #[cfg(feature = "glow")]
    Lost,
}

/// Physical state only. No callbacks reach a registration or renderer.
pub(super) struct Generation {
    /// Keeps every native dependency alive until the last use on this thread.
    pub(super) provider: Box<dyn Provider>,
    /// Reuse one immutable report for repeated selection and presentation.
    #[cfg(feature = "glow")]
    pub(super) success: ComArc<IRenderOutcomeAbi>,
    /// Captured at transfer and checked before any provider operation.
    thread: std::thread::ThreadId,
    /// Shared by acquisition and final release. No borrow spans a callback.
    phase: Cell<Phase>,
}
impl Generation {
    /// COM normally enforces thread confinement statically. Preserve that
    /// check at the provider boundary for native callers as well.
    fn on_thread(&self) -> Result<(), NcStatus> {
        if self.thread == std::thread::current().id() {
            Ok(())
        } else {
            Err(NC_E_INVALID_ARG)
        }
    }
    /// Only the live reservation may access the provider.
    pub(super) fn check(&self) -> Result<(), NcStatus> {
        self.on_thread()?;
        if self.phase.get() != Phase::Presenting {
            return Err(PLATFORM_E_BACKEND);
        }
        Ok(())
    }
    /// Selection and ambiguous swap errors are terminal for this binding.
    #[cfg(feature = "glow")]
    pub(super) fn retire(&self) {
        self.phase.set(Phase::Lost);
    }
}

/// Independent source identity. Its release cannot invalidate a target.
#[com_object(persist = false, interfaces(IDrawableSource))]
struct Source {
    /// Also retained by a successful acquisition.
    generation: Rc<Generation>,
}
impl IDrawableSource for Source {
    /// Reserve before allocating the result so all failure paths release
    /// ownership by dropping the very same provisional target.
    fn acquire_result(&self, request: DrawableRequest) -> ComResult<ComBox<IDrawableResultAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.generation.on_thread()?;
            if request != binding::profile().drawable {
                return drawable_result(Err(RenderError::new(NC_E_INVALID_ARG, "wrong drawable request")));
            }
            match self.generation.phase.get() {
                Phase::Free => self.generation.phase.set(Phase::Presenting),
                Phase::Presenting => return drawable_result(Err(RenderError::new(PLATFORM_E_BUSY, "presenter already active"))),
                #[cfg(feature = "glow")]
                Phase::Lost => return drawable_result(Err(RenderError::new(PLATFORM_E_BACKEND, "lost EGL binding"))),
            }
            let target = ComArc::try_new(Target { generation: self.generation.clone() })?;
            drawable_result(Ok(target))
        })
    }
}

/// Expose one projection family only. The last device, allocation or
/// untaken result releases the reservation without retaining the source.
#[cfg_attr(feature = "glow", com_object(persist = false, interfaces(IDrawable, IGlesContext)))]
#[cfg_attr(not(feature = "glow"), com_object(persist = false, interfaces(IDrawable, INativeWindowTarget)))]
pub(super) struct Target {
    /// Exact provider pinned through native cleanup.
    pub(super) generation: Rc<Generation>,
}
impl Drop for Target {
    fn drop(&mut self) {
        if self.generation.phase.get() == Phase::Presenting {
            self.generation.phase.set(Phase::Free);
        }
    }
}
impl IDrawable for Target {
    /// Zero denotes suspension after initial attachment. A negative extent
    /// cannot be represented by any of the native APIs.
    fn pixel_size(&self) -> ComResult<Size, NcStatus> {
        ComResult::from_fn(|| {
            self.generation.check()?;
            let size = self.generation.provider.pixel_size()?;
            if size.width < 0 || size.height < 0 {
                return Err(NC_E_INVALID_ARG);
            }
            Ok(size)
        })
    }
}
