//! A dedicated SDL GLES context is one physical presentation generation.
//! Its clone of the window pins video independently of the input host.
use super::*;
use crate::render::{abi::*, backend::abi::*};
use neocogi_com_sdk::{ComArc, ComResult, NcCopyFromBufferOffset, NcStatus, com_object};
#[cfg(test)]
use crate::gpu::backends::glow::Core;
use std::rc::Rc;

#[cfg(test)]
thread_local! {
    /// Observe only actual host swaps on this test thread.
    pub(crate) static SWAPS:std::cell::Cell<usize>=const{std::cell::Cell::new(0)};
}

/// One independently retained presentation and deletion authority.
#[com_object(persist = false, interfaces(IDrawable, IGlesContext))]
struct Target {
    /// Compatible SDL windows select the same GL object namespace.
    context: Rc<sdl2::video::GLContext>,
    /// Release presentation after context deletion and before window drop.
    _presentation: Presentation,
    /// The window selected by this particular binding.
    window: Window,
    /// Selection and presentation are frequent and share an immutable success.
    success: ComArc<IRenderOutcomeAbi>,
}
impl IDrawable for Target {
    /// Physical dimensions remain queryable during stream callbacks.
    fn pixel_size(&self) -> ComResult<Size, NcStatus> {
        ComResult::Ok(pixel_size(&self.window))
    }
}
impl IGlesContext for Target {
    /// Always restore the owning context, including during late deletion.
    fn make_current_result(&self) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        ComResult::Ok(match self.window.gl_make_current(&self.context) {
            Ok(()) => self.success.clone(),
            Err(e) => operation_result(Err(RenderError::new(RENDER_E_BACKEND, e))),
        })
    }
    /// SDL handles the terminating NUL after we check the wire name.
    fn resolve(&self, name: NcCopyFromBufferOffset<'_, u8>) -> ComResult<GlProcAddress, NcStatus> {
        ComResult::from_fn(|| {
            let name = super::super::gl_symbol(name)?;
            let pointer = self.window.subsystem().gl_get_proc_address(name) as *const std::ffi::c_void;
            #[cfg(any(test, feature = "test-support"))]
            let pointer = crate::platform::testing::calls::load(name, pointer);
            Ok(GlProcAddress {
                address: pointer.expose_provenance() as u64,
            })
        })
    }
    /// SDL2 swap has no status channel. Only called for a completed window frame.
    fn swap_result(&self) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        self.window.gl_swap_window();
        #[cfg(test)]
        SWAPS.set(SWAPS.get() + 1);
        ComResult::Ok(self.success.clone())
    }
}

/// Construct the physical owner without capturing the SDL event pump.
fn target(window: Window, context: Rc<sdl2::video::GLContext>, presentation: Presentation) -> Target {
    Target {
        context,
        _presentation: presentation,
        window,
        success: operation_result(Ok(())),
    }
}

/// Bind a distinct drawable to the application context. Each window has
/// an independent reservation, and dropping one cannot delete a peer's context.
#[cfg(test)]
pub(in crate::platform) fn shared(window: &Window, context: &Rc<sdl2::video::GLContext>) -> Result<ComArc<IDrawableAbi>, NcStatus> {
    ComArc::try_new(target(window.clone(), context.clone(), Presentation::reserve(window)?))
}

/// Build a new dedicated context on the host's preconfigured window.
#[cfg(test)]
pub(crate) fn drawable(window: &Window) -> Result<ComArc<IDrawableAbi>, String> {
    reserved(window, Presentation::reserve(window).map_err(|s| s.to_string())?, None).map_err(|error| RenderError::from(error).message)
}
/// Drop the reservation if the native context or its projection fails.
pub(super) fn reserved(
    window: &Window,
    presentation: Presentation,
    context: Option<Rc<sdl2::video::GLContext>>,
) -> Result<ComArc<IDrawableAbi>, crate::gpu::open_error::OpenError> {
    let context = match context {
        Some(context) => context,
        None => Rc::new(window.gl_create_context()?),
    };
    Ok(ComArc::try_new(target(window.clone(), context, presentation))?)
}
#[cfg(test)]
impl Core {
    /// Transfer the SDL lifetime beside dispatch resolved for that context.
    ///
    /// # Safety
    /// `gl` must have been loaded for this live context. Transfer the
    /// unique context owner and never destroy or migrate it through raw
    /// handles. Keep resource namespaces exclusive and stay on the owner thread.
    pub(crate) unsafe fn from_sdl(gl: Rc<glow::Context>, window: Window, context: sdl2::video::GLContext) -> Result<Rc<Self>, String> {
        let presentation = Presentation::reserve(&window).map_err(|s| s.to_string())?;
        let context = ComArc::try_new(target(window, Rc::new(context), presentation)).map_err(|s| s.to_string())?;
        // SAFETY: the caller guarantees dispatch and context correspondence.
        unsafe { Self::from_context(gl, context) }
    }
}

/// Exercise real generated method slots, including the no-terminator and
/// complete-name requirements, before admitting an address to dispatch.
#[test]
#[ignore = "requires SDL GLES"]
fn resolve_rejects_malformed_symbol_storage() {
    use crate::platform::{tests::native_session, binding};
    use neocogi_com_sdk::NC_E_INVALID_ARG;
    let _session = native_session();
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    let window = create(&video, "GLES lookup", Size { width: 16, height: 16 }, binding::profile().drawable).unwrap();
    let owner = drawable(&window).unwrap();
    let gl = owner.query::<IGlesContextAbi>().unwrap();
    drop((owner, window));
    let current = gl.make_current_result().into_result().unwrap();
    check_outcome(&current, "select").unwrap();
    for (offset, name) in [(1, b"glGetString".as_slice()), (0, b""), (0, b"glGetString\0"), (0, b"gl\xff")] {
        assert_eq!(
            gl.resolve(NcCopyFromBufferOffset::new(offset, name)).into_result().err(),
            Some(NC_E_INVALID_ARG)
        );
    }
    assert_ne!(gl.resolve(NcCopyFromBufferOffset::new(0, b"glGetString")).into_result().unwrap().address, 0);
}

#[cfg(test)]
mod failures;
