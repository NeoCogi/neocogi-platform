//! Native attachment for trusted, statically linked hosts.
//!
//! Read the requirements before creating the physical object. Supply either
//! a graphics source or a host window that owns input and clipboard services.
//! The ordinary Platform COM root never exposes this construction authority.
use super::*;
use crate::{
    gpu::attachment::OpenError,
    render::{backend::abi::*, platform::assembly::*},
};
use neocogi_com_sdk::{ComBox, SharedBorrow, ComInterface};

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

/// Obtain a one-shot renderer device result without registering input.
/// Failed COM calls have no report. Inspect a completed report before
/// taking its device. An untaken result releases its attachment on drop.
///
/// # Safety
/// Only pass a trusted, owner-thread source. A successful acquisition must
/// reserve the exact requested physical generation until the last drawable
/// reference drops. This includes every allocation that depends on that drawable.
/// Keep matched native handles live, stable and unmoved. For GLES, supply a
/// dedicated ES3 context with a complete dispatch using the native ABI and
/// a valid default framebuffer. Selection must bind its original read and
/// draw surfaces. Callbacks including resolution, outcome inspection and
/// release must leave the selected context current. Dropping the last owner
/// of a native allocation may synchronously select its context, including
/// inside a callback. Support nested selection and restore the required
/// binding before returning. Never reenter a borrowed device. Never destroy, migrate
/// or independently use these objects while attached. After terminal loss
/// use a fresh generation. Keep input and render authority out of the drawable.
/// A provider and its callbacks must never retain allocations belonging to
/// this same generation, which would prevent its final release.
pub unsafe fn attach_graphics(
    root: &PlatformObject,
    source: ComRef<'_, IDrawableSourceAbi>,
) -> Result<ComBox<IRenderDeviceResultAbi>, NcStatus> {
    factory(root)?.attach_graphics_result(source).into_result()
}

/// Attach graphics and register input once, returning a one-shot host
/// result. The window owns registration separately from the retained host.
///
/// # Safety
/// The host must satisfy all requirements of [`attach_graphics`] for its
/// source. Bind the input route exclusively to this same generation. Failed
/// registration must leave no active route. Its exclusive owner must revoke
/// only its own route on drop. Keep the clipboard independent of all host,
/// renderer and bootstrap capabilities. Never retain call-scoped input sinks
/// or extents. Use and release all projections on the owner thread.
pub unsafe fn attach_window(root: &PlatformObject, window: &ComArc<IHostWindowAbi>) -> Result<ComBox<IApplicationHostResultAbi>, NcStatus> {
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
    fn attach_graphics_result(&self, source: ComRef<'_, IDrawableSourceAbi>) -> ComResult<ComBox<IRenderDeviceResultAbi>, NcStatus> {
        ComResult::from_fn(|| {
            // SAFETY: only the unsafe linked entry point has this factory.
            let device = match unsafe { self.services.acquire(source) } {
                Ok(opened) => Ok(opened.device),
                Err(error) => Err(error.report()?),
            };
            render_device_result(device)
        })
    }
    fn attach_window_result(&self, host: SharedBorrow<'_, IHostWindowAbi>) -> ComResult<ComBox<IApplicationHostResultAbi>, NcStatus> {
        ComResult::from_fn(|| {
            let owner = host.try_retain()?;
            // SAFETY: the calling entry point vouches for this retained host.
            let result = match unsafe { assemble(&self.services, owner) } {
                Ok(window) => Ok(window),
                Err(error) => Err(error.report()?),
            };
            host_report(result)
        })
    }
}

/// Provision a full window. The SDL adapter and linked hosts use this
/// same order. The registration transfers directly into the first field.
///
/// # Safety
/// The host is dedicated, trusted and meets [`attach_window`]'s contract.
pub(super) unsafe fn assemble(services: &binding::Services, host: ComArc<IHostWindowAbi>) -> Result<Opened, OpenError> {
    let source = host.drawable_source().into_result()?;
    // SAFETY: the host owns the generation and implements exclusive acquisition.
    let opened = unsafe { services.acquire(source.as_com_ref()) }?;
    drop(source);
    let parts = register(host, opened.extent)?;
    Ok(Opened {
        parts,
        device: opened.device,
        native: None,
    })
}

/// Register only after native presentation setup has succeeded.
pub(super) fn register(host: ComArc<IHostWindowAbi>, observer: ComArc<IRenderExtentAbi>) -> Result<WindowParts, OpenError> {
    let extent = ComArc::try_new(Extent { observer })?;
    let registration = host.register_input().into_result()?;
    Ok(WindowParts {
        _registration: registration,
        _created: None,
        extent,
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
    observer: ComArc<IRenderExtentAbi>,
}
impl IWindowExtent for Extent {
    fn size(&self) -> ComResult<Size, NcStatus> {
        self.observer.size()
    }
}

impl IPlatformWindow for WindowObject {
    /// Surface handles do not prolong the window lifetime.
    fn surface(&self) -> ComResult<ComArc<IRenderSurfaceAbi>, NcStatus> {
        ComResult::Ok(self.binding.surface.clone())
    }
    /// Validate each returned object before exposing it to an application.
    fn clipboard(&self) -> ComResult<ComArc<ITextClipboardAbi>, NcStatus> {
        ComResult::from_fn(|| {
            let clipboard = self.parts.owner.clipboard().into_result()?;
            if identity(&clipboard) == identity(&self.parts.owner) {
                return Err(NC_E_INVALID_ARG);
            }
            forward::check_observer(&clipboard, &[&IRenderDriverBoundAbi::INTERFACE_ID, &IRenderExtentAbi::INTERFACE_ID])?;
            Ok(clipboard)
        })
    }
    /// Poll and IME use the same observer as the public size query.
    fn size(&self) -> ComResult<Size, NcStatus> {
        self.parts.extent.size()
    }
    /// Release the reentrancy guard on success, rejection or transport failure.
    fn poll(&self, destination: ComRef<'_, IInputSinkAbi>) -> ComResult<PollStatus, NcStatus> {
        if self.parts.polling.replace(true) {
            return ComResult::Err(PLATFORM_E_BUSY);
        }
        let _polling = Polling { active: &self.parts.polling };
        self.parts.owner.poll(destination, self.parts.extent.as_com_ref())
    }
    /// Invalid placement fails before any host side effect.
    fn text_input(&self, area: TextInputArea) -> ComResult<(), NcStatus> {
        if matches!(area, TextInputArea::Area(Rect { width, height, .. }) if width<0 || height<0) {
            return ComResult::Err(NC_E_INVALID_ARG);
        }
        self.parts.owner.text_input(area, self.parts.extent.as_com_ref())
    }
}

#[cfg(test)]
mod tests;
