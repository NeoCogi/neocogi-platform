//! Native attachment for trusted, statically linked hosts.
//!
//! Read the requirements before creating the physical object. Supply either
//! a graphics source or a host window that owns input and clipboard services.
//! The ordinary Platform COM root never exposes this construction authority.
use super::*;
use crate::{
    gpu::attachment::OpenError,
    render::{backend::abi::*, platform::assembly::*, shader::ir::IShaderWriterV1Abi},
};
use neocogi_com_sdk::{ComBox, SharedBorrow, NC_E_NOINTERFACE};

#[cfg(feature = "glow")]
pub mod egl;
#[cfg(not(feature = "glow"))]
pub mod native;
pub(super) mod sdl;
mod supplied;

/// Both GLES adapters accept one complete ASCII symbol without a terminator.
#[cfg(feature = "glow")]
fn gl_symbol(name: NcCopyFromBufferOffset<'_, u8>) -> Result<&str, NcStatus> {
    let bytes = name.as_slice();
    if name.offset() != 0 || bytes.is_empty() || !bytes.is_ascii() || bytes.contains(&0) {
        return Err(NC_E_INVALID_ARG);
    }
    std::str::from_utf8(bytes).map_err(|_| NC_E_INVALID_ARG)
}

/// Return the compiled backend's immutable requirements without initializing
/// SDL or touching the display. Use this same root for attachment.
pub fn requirements(root: &PlatformObject) -> Result<DrawableRequest, NcStatus> {
    factory(root)?.requirements().into_result()
}

/// Obtain a one-shot renderer endpoint result without registering input.
/// Failed COM calls have no report. Inspect a completed report before
/// taking its endpoint. An untaken result releases its attachment on drop.
///
/// # Safety
/// Only pass a trusted, owner-thread source. A successful acquisition must
/// reserve the exact requested physical generation until the last drawable
/// reference drops. This includes every allocation that depends on that drawable.
/// Keep matched native handles live, stable and unmoved. For GLES, supply a
/// dedicated ES3 context with a complete dispatch using the native ABI and
/// a valid default framebuffer. Selection must bind its original read and
/// draw surfaces. Callbacks including resolution, outcome inspection and
/// release must leave the selected context current. Never destroy, migrate
/// or independently use these objects while attached. After terminal loss
/// use a fresh generation. Keep input and render authority out of the drawable.
pub unsafe fn attach_graphics(root: &PlatformObject, source: ComRef<'_, IDrawableSourceAbi>) -> Result<ComBox<IRenderEndpointResultAbi>, NcStatus> {
    factory(root)?.attach_graphics_result(source).into_result()
}

/// Attach graphics and register input once, returning a one-shot window
/// result. The window owns registration separately from the retained host.
///
/// # Safety
/// The host must satisfy all requirements of [`attach_graphics`] for its
/// source. Bind the input route exclusively to this same generation. Failed
/// registration must leave no active route. Its exclusive owner must revoke
/// only its own route on drop. Keep the clipboard independent of all host,
/// renderer and bootstrap capabilities. Never retain call-scoped input sinks
/// or extents. Use and release all projections on the owner thread.
pub unsafe fn attach_window(root: &PlatformObject, window: &ComArc<IHostWindowAbi>) -> Result<ComBox<IWindowCreationResultAbi>, NcStatus> {
    factory(root)?.attach_window_result(SharedBorrow::from_arc(window)).into_result()
}

/// Confine the generated authority to these three entry points. Nothing
/// outside this module can acquire the projection or call it with other
/// arguments. Neither host callbacks nor reports ever receive this object.
fn factory(root: &PlatformObject) -> Result<ComArc<IWindowAttachmentFactoryAbi>, NcStatus> {
    ComArc::try_new(Factory { services: root.selection.services()? })
}

/// Private implementation paired with a prebound compiler and backend.
#[com_object(persist = false, interfaces(IWindowAttachmentFactory))]
struct Factory {
    /// Fixed before asking any host for its presentation generation.
    services: binding::Services,
}
impl IWindowAttachmentFactory for Factory {
    fn requirements(&self) -> ComResult<DrawableRequest, NcStatus> {
        ComResult::Ok(binding::profile().drawable)
    }
    fn attach_graphics_result(&self, source: ComRef<'_, IDrawableSourceAbi>) -> ComResult<ComBox<IRenderEndpointResultAbi>, NcStatus> {
        ComResult::from_fn(|| {
            // SAFETY: only the unsafe linked entry point has this factory.
            let endpoint = match unsafe { self.services.acquire(source) } {
                Ok(opened) => Ok(opened.attached.endpoint),
                Err(error) => Err(error.report()?),
            };
            render_endpoint_result(endpoint)
        })
    }
    fn attach_window_result(&self, host: SharedBorrow<'_, IHostWindowAbi>) -> ComResult<ComBox<IWindowCreationResultAbi>, NcStatus> {
        ComResult::from_fn(|| {
            let owner = host.try_retain()?;
            // SAFETY: the calling entry point vouches for this retained host.
            let result = match unsafe { assemble(&self.services, owner) } {
                Ok(window) => Ok(ComArc::try_new(window)?),
                Err(error) => Err(error.report()?),
            };
            try_window_creation_result(result)
        })
    }
}

/// Provision a full window. The SDL adapter and linked hosts use this
/// same order. The registration transfers directly into the first field.
///
/// # Safety
/// The host is dedicated, trusted and meets [`attach_window`]'s contract.
pub(super) unsafe fn assemble(services: &binding::Services, host: ComArc<IHostWindowAbi>) -> Result<WindowObject, OpenError> {
    let source = host.drawable_source().into_result()?;
    // SAFETY: the host owns the generation and implements exclusive acquisition.
    let opened = unsafe { services.acquire(source.as_com_ref()) }?;
    drop(source);
    let extent = ComArc::try_new(Extent {
        endpoint: opened.attached.endpoint.clone(),
    })?;
    let registration = host.register_input().into_result()?;
    Ok(WindowObject {
        _registration: registration,
        extent,
        attached: opened.attached,
        #[cfg(any(test, feature = "test-support"))]
        device: opened.device,
        owner: host,
        #[cfg(test)]
        observed: None,
        polling: Cell::new(false),
    })
}

/// A host's event callbacks borrow only this distinct read-only identity.
#[com_object(persist = false, interfaces(IWindowExtent))]
struct Extent {
    /// May observe physical dimensions during a rendering callback.
    endpoint: ComArc<IRenderEndpointAbi>,
}
impl IWindowExtent for Extent {
    fn size(&self) -> ComResult<Size, NcStatus> {
        self.endpoint.drawable_size()
    }
}

/// Trust only an independent delegable clipboard. A failed inspection
/// other than an absent interface cannot establish capability separation.
fn clipboard_only(clipboard: &ComArc<ITextClipboardAbi>) -> Result<(), NcStatus> {
    macro_rules! exclude {
        ($($interface:ty),+ $(,)?) => {
            $(
                match clipboard.query::<$interface>() {
                    Err(NC_E_NOINTERFACE) => {},
                    Err(status) => return Err(status),
                    Ok(_) => return Err(NC_E_INVALID_ARG),
                }
            )+
        };
    }
    exclude!(
        IHostWindowAbi,
        IInputSinkAbi,
        IRenderDriverBoundAbi,
        IDrawableAbi,
        IDrawableSourceAbi,
        INativeWindowTargetAbi,
        IGlesContextAbi,
        IWindowAttachmentFactoryAbi,
        IPlatformAssemblyAbi,
        IRenderBackendAbi,
        IShaderWriterV1Abi,
        PlatformAbi,
        IPlatformWindowAbi,
        IRenderEndpointAbi,
        IRenderHostAbi,
        IRendererAbi,
        IRenderViewBrokerAbi,
        IRenderResourcesAbi,
        IRenderResourceGroupFactoryAbi,
        ITextureFactoryAbi,
        IRenderSurfaceFactoryAbi,
        ShaderCompilerFactoryAbi,
        ShaderCompilerAbi,
        IWindowExtentAbi
    );
    Ok(())
}

impl IPlatformWindow for WindowObject {
    /// No input or host authority is reachable through this projection.
    fn graphics_host(&self) -> ComResult<ComArc<IRenderHostAbi>, NcStatus> {
        ComResult::Ok(self.attached.host.clone())
    }
    /// Validate each returned object before exposing it to an application.
    fn clipboard(&self) -> ComResult<ComArc<ITextClipboardAbi>, NcStatus> {
        ComResult::from_fn(|| {
            let clipboard = self.owner.clipboard().into_result()?;
            if identity(&clipboard) == identity(&self.owner) {
                return Err(NC_E_INVALID_ARG);
            }
            clipboard_only(&clipboard)?;
            Ok(clipboard)
        })
    }
    /// Poll and IME use the same endpoint as the public size query.
    fn size(&self) -> ComResult<Size, NcStatus> {
        self.attached.endpoint.drawable_size()
    }
    /// Release the reentrancy guard on success, rejection or transport failure.
    fn poll(&self, destination: ComRef<'_, IInputSinkAbi>) -> ComResult<PollStatus, NcStatus> {
        if self.polling.replace(true) {
            return ComResult::Err(PLATFORM_E_BUSY);
        }
        let _polling = Polling { active: &self.polling };
        self.owner.poll(destination, self.extent.as_com_ref())
    }
    /// Invalid placement fails before any host side effect.
    fn text_input(&self, area: TextInputArea) -> ComResult<(), NcStatus> {
        if matches!(area, TextInputArea::Area(Rect { width, height, .. }) if width<0 || height<0) {
            return ComResult::Err(NC_E_INVALID_ARG);
        }
        self.owner.text_input(area, self.extent.as_com_ref())
    }
}

#[cfg(test)]
mod tests;
