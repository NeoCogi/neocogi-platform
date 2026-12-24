//! Native surface creation accepts a retained window/display pair only.
//! Handle conversion checks representation and platform. The trusted host
//! remains responsible for the validity and lifetime of the objects.
use crate::render::backend::abi::{IDrawableAbi, INativeWindowTargetAbi, NativeHandlePair as Pair};
use neocogi_com_sdk::{ComArc, NcStatus, NC_E_INVALID_ARG};
use raw_window_handle::*;
use std::{ffi::c_void, ptr::NonNull, num::NonZeroIsize};

/// The pair may be copied only for surface creation under this owner.
/// Keep the owner live until every surface from this pair is destroyed.
pub(crate) struct NativeWindow {
    /// The original drawable's physical generation, independent of input.
    _owner: ComArc<IDrawableAbi>,
    /// The display used to create the supplied window.
    display: RawDisplayHandle,
    /// The corresponding native window for this generation.
    window: RawWindowHandle,
}

impl NativeWindow {
    /// Obtain the native projection of one dedicated owner.
    ///
    /// # Safety
    /// The trusted provider keeps the matched native objects live and
    /// unmoved until final release, including on setup failure. Attachment,
    /// use and destruction must all occur on their owning thread.
    pub(crate) unsafe fn acquire(owner: ComArc<IDrawableAbi>) -> Result<Self, NcStatus> {
        let target = owner.query::<INativeWindowTargetAbi>()?;
        if owner.as_raw().object != target.as_raw().object {
            return Err(NC_E_INVALID_ARG);
        }
        let (display, window) = decode(target.handles().into_result()?)?;
        Ok(Self { _owner: owner, display, window })
    }
    /// These values borrow the generation and must never be retained alone.
    pub(super) fn handles(&self) -> (RawDisplayHandle, RawWindowHandle) {
        (self.display, self.window)
    }
    /// Ask for current physical pixels. Zero means suspension, while a
    /// negative extent is never representable by a native surface.
    #[cfg(feature = "vulkan")]
    pub(crate) fn size(&self) -> Result<crate::render::abi::Size, crate::gpu::attachment::OpenError> {
        let size = self._owner.pixel_size().into_result()?;
        if size.width < 0 || size.height < 0 {
            return Err("negative native window extent".into());
        }
        Ok(size)
    }
}

/// Preserve all address bits and reject narrowing before forming a pointer.
fn address(value: u64) -> Result<usize, NcStatus> {
    usize::try_from(value).map_err(|_| NC_E_INVALID_ARG)
}
/// A present object requires a nonzero, pointer-width value.
fn pointer(value: u64) -> Result<NonNull<c_void>, NcStatus> {
    NonNull::new(std::ptr::with_exposed_provenance_mut(address(value)?)).ok_or(NC_E_INVALID_ARG)
}

/// Convert only native pairs supported by the build target. No address is
/// dereferenced here. Integer window IDs stay distinct from pointer fields.
#[allow(clippy::useless_conversion)] // Xlib IDs use c_ulong, 32 or 64 bits depending on the target.
fn decode(pair: Pair) -> Result<(RawDisplayHandle, RawWindowHandle), NcStatus> {
    Ok(match pair {
        Pair::Xlib { display, screen, window, visual_id }
            if cfg!(all(unix, not(any(target_vendor = "apple", target_os = "android")))) && window != 0 && screen >= 0 =>
        {
            let mut w = XlibWindowHandle::new(window.try_into().map_err(|_| NC_E_INVALID_ARG)?);
            w.visual_id = visual_id.try_into().map_err(|_| NC_E_INVALID_ARG)?;
            (XlibDisplayHandle::new(Some(pointer(display)?), screen).into(), w.into())
        }
        Pair::Wayland { display, surface } if cfg!(all(unix, not(any(target_vendor = "apple", target_os = "android")))) => (
            WaylandDisplayHandle::new(pointer(display)?).into(),
            WaylandWindowHandle::new(pointer(surface)?).into(),
        ),
        Pair::Win32 { hwnd, instance } if cfg!(windows) => {
            let mut w = Win32WindowHandle::new(NonZeroIsize::new(address(hwnd)? as isize).ok_or(NC_E_INVALID_ARG)?);
            w.hinstance = NonZeroIsize::new(address(instance)? as isize);
            (WindowsDisplayHandle::new().into(), w.into())
        }
        Pair::AppKit { view } if cfg!(target_os = "macos") => (AppKitDisplayHandle::new().into(), AppKitWindowHandle::new(pointer(view)?).into()),
        Pair::UiKit { view, controller } if cfg!(all(target_vendor = "apple", not(target_os = "macos"))) => {
            let mut w = UiKitWindowHandle::new(pointer(view)?);
            w.ui_view_controller = NonNull::new(std::ptr::with_exposed_provenance_mut(address(controller)?));
            (UiKitDisplayHandle::new().into(), w.into())
        }
        Pair::Android { window } if cfg!(target_os = "android") => (AndroidDisplayHandle::new().into(), AndroidNdkWindowHandle::new(pointer(window)?).into()),
        Pair::WinRt { window } if cfg!(windows) => (WindowsDisplayHandle::new().into(), WinRtWindowHandle::new(pointer(window)?).into()),
        _ => return Err(NC_E_INVALID_ARG),
    })
}

/// Exercise wire shapes without ever passing synthetic values to a driver.
#[cfg(test)]
mod tests {
    use super::*;
    /// Reject omitted mandatory fields before native setup on every platform.
    #[test]
    fn malformed_handles_do_not_reach_surface_creation() {
        for pair in [
            Pair::Xlib {
                display: 0,
                screen: 0,
                window: 1,
                visual_id: 0,
            },
            Pair::Xlib {
                display: 1,
                screen: 0,
                window: 0,
                visual_id: 1,
            },
            Pair::Xlib {
                display: 1,
                screen: -1,
                window: 2,
                visual_id: 1,
            },
            Pair::Wayland { display: 1, surface: 0 },
            Pair::Wayland { display: 0, surface: 2 },
            Pair::Win32 { hwnd: 0, instance: 1 },
            Pair::Android { window: 0 },
            Pair::UiKit { view: 0, controller: 1 },
            Pair::WinRt { window: 0 },
            Pair::AppKit { view: 0 },
        ] {
            assert_eq!(decode(pair).unwrap_err(), NC_E_INVALID_ARG);
        }
    }

    /// A window ID is not a screen index. Preserve both and the visual.
    #[test]
    #[cfg(target_os = "linux")]
    fn linux_pairs_preserve_ids_and_reject_foreign_kinds() {
        let (RawDisplayHandle::Xlib(d), RawWindowHandle::Xlib(w)) = decode(Pair::Xlib {
            display: 1,
            screen: 2,
            window: 333,
            visual_id: 45,
        })
        .unwrap() else {
            panic!()
        };
        assert_eq!((d.screen, w.window, w.visual_id), (2, 333, 45));
        assert_eq!(d.display.unwrap().as_ptr() as usize, 1);
        let (RawDisplayHandle::Wayland(d), RawWindowHandle::Wayland(w)) = decode(Pair::Wayland { display: 1, surface: 2 }).unwrap() else {
            panic!()
        };
        assert_eq!((d.display.as_ptr() as usize, w.surface.as_ptr() as usize), (1, 2));
        assert_eq!(decode(Pair::Win32 { hwnd: 1, instance: 0 }).unwrap_err(), NC_E_INVALID_ARG);
    }
}
