//! Capture a matched native display/window pair without retaining the event pump.
use super::*;
use crate::{
    gpu::native_window::NativeWindow,
    render::{backend::abi::*, platform::PLATFORM_E_BACKEND},
};
use neocogi_com_sdk::{com_object, ComArc, ComResult, NcStatus};

/// Surface-only owner. The SDL clone also pins the underlying video subsystem.
#[com_object(persist = false, interfaces(IDrawable, INativeWindowTarget))]
struct Target {
    /// Pair from this exact generation, captured before device creation.
    pair: NativeHandlePair,
    /// Release the checked Metal view before its window, even on rollback.
    #[cfg(target_os = "macos")]
    _metal: MetalView,
    /// Release presentation after the dedicated view and before the window.
    _presentation: Presentation,
    /// Must outlive every use of the captured values.
    window: Window,
}
impl IDrawable for Target {
    /// Vulkan SDL windows report pixels through the WSI-aware SDL entry.
    fn pixel_size(&self) -> ComResult<Size, NcStatus> {
        #[cfg(all(feature = "vulkan", not(target_os = "macos")))]
        {
            let (w, h) = self.window.vulkan_drawable_size();
            ComResult::from_fn(|| {
                Ok(Size {
                    width: w.try_into().map_err(|_| PLATFORM_E_BACKEND)?,
                    height: h.try_into().map_err(|_| PLATFORM_E_BACKEND)?,
                })
            })
        }
        #[cfg(any(feature = "wgpu", target_os = "macos"))]
        {
            ComResult::Ok(super::pixel_size(&self.window))
        }
    }
}
impl INativeWindowTarget for Target {
    fn handles(&self) -> ComResult<NativeHandlePair, NcStatus> {
        ComResult::Ok(self.pair)
    }
}

/// Pin the SDL window and construct its backend-facing projections.
pub(crate) fn drawable(window: &Window) -> Result<ComArc<IDrawableAbi>, NcStatus> {
    reserved(window, Presentation::reserve(window)?)
}
/// Capture native objects only after reserving the matching generation.
pub(super) fn reserved(window: &Window, presentation: Presentation) -> Result<ComArc<IDrawableAbi>, NcStatus> {
    #[cfg(not(target_os = "macos"))]
    let pair = handles(window)?;
    #[cfg(target_os = "macos")]
    let metal = MetalView::new(window)?;
    #[cfg(target_os = "macos")]
    let pair = NativeHandlePair::AppKit {
        view: metal.0.as_ptr().expose_provenance() as u64,
    };
    ComArc::try_new(Target {
        pair,
        #[cfg(target_os = "macos")]
        _metal: metal,
        _presentation: presentation,
        window: window.clone(),
    })
}
/// The public renderer constructors and Platform share this checked conversion.
pub(super) fn capture(window: &Window) -> Result<NativeWindow, String> {
    let owner = drawable(window).map_err(|_| "a native SDL display and window are required")?;
    // SAFETY: SDL owns the matched objects. The target retains a window
    // clone through every use on this thread, independent of the caller.
    unsafe { NativeWindow::acquire(owner) }.map_err(|s| s.to_string())
}

/// The pinned SDL adapter uses an XID as the screen index. Obtain the
/// matched pair directly and derive the actual screen from the root XID.
/// This also rejects dummy and offscreen drivers without unwinding.
#[cfg(any(target_os = "linux", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd", target_os = "dragonfly"))]
#[allow(clippy::unnecessary_cast)] // Xlib IDs have platform-dependent width.
fn handles(window: &Window) -> Result<NativeHandlePair, NcStatus> {
    use sdl2::sys;
    // SAFETY: zero initializes the UNKNOWN discriminator, version and storage.
    let mut info: sys::SDL_SysWMinfo = unsafe { std::mem::zeroed() };
    // SAFETY: live window, writable versioned output, and union access
    // only for the precise window system returned by SDL.
    unsafe {
        sys::SDL_GetVersion(&mut info.version);
        if sys::SDL_GetWindowWMInfo(window.raw(), &mut info) != sys::SDL_bool::SDL_TRUE {
            return Err(PLATFORM_E_BACKEND);
        }
        match info.subsystem {
            sys::SDL_SYSWM_TYPE::SDL_SYSWM_X11 => {
                let x = info.info.x11;
                let screen = screen(x.display, x.window)?;
                Ok(NativeHandlePair::Xlib {
                    display: x.display.expose_provenance() as u64,
                    screen,
                    window: x.window as u64,
                    visual_id: 0,
                })
            }
            sys::SDL_SYSWM_TYPE::SDL_SYSWM_WAYLAND => {
                let w = info.info.wl;
                Ok(NativeHandlePair::Wayland {
                    display: w.display.expose_provenance() as u64,
                    surface: w.surface.expose_provenance() as u64,
                })
            }
            _ => Err(PLATFORM_E_BACKEND),
        }
    }
}

/// Query the root of this X11 window once. Monitor ordinals and the
/// display default are insufficient on a multiscreen X connection.
///
/// # Safety
/// The window must belong to this live SDL Xlib display on its owner thread.
#[cfg(any(target_os = "linux", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd", target_os = "dragonfly"))]
unsafe fn screen(display: *mut sdl2::sys::Display, window: sdl2::sys::Window) -> Result<i32, NcStatus> {
    use sdl2::sys::{self, Display, Window as Xid};
    use std::ptr::NonNull;
    if display.is_null() || window == 0 {
        return Err(PLATFORM_E_BACKEND);
    }
    // SAFETY: retain the same Xlib ABI already used by SDL. Each lookup
    // checks for absence before conversion to its Xlib.h signature.
    // All returned pointers expire before unloading this extra reference.
    unsafe {
        let library = NonNull::new(sys::SDL_LoadObject(c"libX11.so.6".as_ptr()))
            .or_else(|| NonNull::new(sys::SDL_LoadObject(c"libX11.so".as_ptr())))
            .ok_or(PLATFORM_E_BACKEND)?;
        let result = (|| {
            let symbol = |name: &std::ffi::CStr| {
                NonNull::new(sys::SDL_LoadFunction(library.as_ptr(), name.as_ptr()))
                    .map(NonNull::as_ptr)
                    .ok_or(PLATFORM_E_BACKEND)
            };
            let count: unsafe extern "C" fn(*mut Display) -> i32 = std::mem::transmute(symbol(c"XScreenCount")?);
            let n = count(display);
            if n == 1 {
                return Ok(0);
            }
            let root: unsafe extern "C" fn(*mut Display, i32) -> Xid = std::mem::transmute(symbol(c"XRootWindow")?);
            let geometry: unsafe extern "C" fn(*mut Display, Xid, *mut Xid, *mut i32, *mut i32, *mut u32, *mut u32, *mut u32, *mut u32) -> i32 =
                std::mem::transmute(symbol(c"XGetGeometry")?);
            let (mut parent, mut x, mut y, mut width, mut height, mut border, mut depth) = (0, 0, 0, 0, 0, 0, 0);
            if geometry(display, window, &mut parent, &mut x, &mut y, &mut width, &mut height, &mut border, &mut depth) == 0 {
                return Err(PLATFORM_E_BACKEND);
            }
            (0..n).find(|&i| root(display, i) == parent).ok_or(PLATFORM_E_BACKEND)
        })();
        sys::SDL_UnloadObject(library.as_ptr());
        result
    }
}

/// SDL's WindowBuilder cannot report failure to create its optional view.
/// Use a dedicated checked view instead. Never convert a caller's existing
/// GL or Vulkan window, which would unload the corresponding SDL library.
#[cfg(target_os = "macos")]
struct MetalView(std::ptr::NonNull<std::ffi::c_void>);
#[cfg(target_os = "macos")]
impl MetalView {
    /// Attach only to an explicitly Metal-capable window.
    fn new(window: &Window) -> Result<Self, NcStatus> {
        use sdl2::sys;
        if window.window_flags() & sys::SDL_WindowFlags::SDL_WINDOW_METAL as u32 == 0 {
            return Err(PLATFORM_E_BACKEND);
        }
        // SAFETY: window is live on the main thread and supports Metal.
        let view = unsafe { sys::SDL_Metal_CreateView(window.raw()) };
        std::ptr::NonNull::new(view).map(Self).ok_or(PLATFORM_E_BACKEND)
    }
}
#[cfg(target_os = "macos")]
impl Drop for MetalView {
    fn drop(&mut self) {
        // SAFETY: one successful creation, released on its owning thread
        // before dropping the SDL window to which it was attached.
        unsafe { sdl2::sys::SDL_Metal_DestroyView(self.0.as_ptr()) }
    }
}

/// SDL_syswm.h's Win32 member. The bundled sys bindings only give this
/// union's 64-byte storage on some targets, so use the concrete C layout.
#[cfg(windows)]
#[repr(C)]
struct WindowsInfo {
    /// HWND for this exact window.
    window: *mut std::ffi::c_void,
    /// HDC precedes the instance field in SDL2.
    _dc: *mut std::ffi::c_void,
    /// HINSTANCE of the window creator.
    instance: *mut std::ffi::c_void,
}

/// Capture the exact pair in one fallible call. SDL's raw-window-handle
/// helpers can panic on failed WM queries and unknown drivers.
#[cfg(not(any(
    target_os = "macos",
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
)))]
fn handles(window: &Window) -> Result<NativeHandlePair, NcStatus> {
    use sdl2::sys;
    // SAFETY: zero initializes UNKNOWN, the version and all union storage.
    let mut info: sys::SDL_SysWMinfo = unsafe { std::mem::zeroed() };
    // SAFETY: live window and writable versioned WM record. Check the
    // discriminator before reading the SDL_syswm.h member. The WinRT,
    // Android and UIKit members all start with the native window pointer.
    unsafe {
        sys::SDL_GetVersion(&mut info.version);
        if sys::SDL_GetWindowWMInfo(window.raw(), &mut info) != sys::SDL_bool::SDL_TRUE {
            return Err(PLATFORM_E_BACKEND);
        }
        #[cfg(any(windows, target_os = "ios", target_os = "android"))]
        let member = std::ptr::addr_of!(info.info);
        match info.subsystem {
            #[cfg(windows)]
            sys::SDL_SYSWM_TYPE::SDL_SYSWM_WINDOWS => {
                let win = &*member.cast::<WindowsInfo>();
                Ok(NativeHandlePair::Win32 {
                    hwnd: win.window.expose_provenance() as u64,
                    instance: win.instance.expose_provenance() as u64,
                })
            }
            #[cfg(windows)]
            sys::SDL_SYSWM_TYPE::SDL_SYSWM_WINRT => Ok(NativeHandlePair::WinRt {
                window: member.cast::<*mut std::ffi::c_void>().read().expose_provenance() as u64,
            }),
            #[cfg(target_os = "ios")]
            sys::SDL_SYSWM_TYPE::SDL_SYSWM_UIKIT => Ok(NativeHandlePair::UiKit {
                view: member.cast::<*mut std::ffi::c_void>().read().expose_provenance() as u64,
                controller: 0,
            }),
            #[cfg(target_os = "android")]
            sys::SDL_SYSWM_TYPE::SDL_SYSWM_ANDROID => Ok(NativeHandlePair::Android {
                window: member.cast::<*mut std::ffi::c_void>().read().expose_provenance() as u64,
            }),
            _ => Err(PLATFORM_E_BACKEND),
        }
    }
}

/// A standalone SDL constructor pins the matched objects through the
/// last projection. Exercise the actual driver outside the sandbox.
#[test]
#[ignore = "requires a native SDL window system"]
fn retained_native_pair_outlives_application_window() {
    use crate::{
        platform::{tests::native_session, binding},
        render::{platform::IPlatformWindowAbi, abi::IRenderDeviceAbi},
    };
    let _session = native_session();
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    let size = Size { width: 48, height: 48 };
    let window = create(&video, "native pair", size, binding::profile().drawable).unwrap();
    let id = window.id();
    let owner = drawable(&window).unwrap();
    let target = owner.query::<INativeWindowTargetAbi>().unwrap();
    assert!(owner.query::<IPlatformWindowAbi>().is_err());
    assert!(owner.query::<IRenderDeviceAbi>().is_err());
    let pair = target.handles().into_result().unwrap();
    if let NativeHandlePair::Xlib { screen, window, .. } = pair {
        assert!(screen >= 0);
        assert_ne!(screen as u64, window);
    }
    drop(window);
    assert!(owner.pixel_size().into_result().unwrap().width > 0);
    drop(owner);
    assert_eq!(target.handles().into_result().unwrap(), pair);
    // SAFETY: the video subsystem is live and the lookup result is never dereferenced.
    assert!(!unsafe { sdl2::sys::SDL_GetWindowFromID(id) }.is_null());
    drop(target);
    // SAFETY: the same lookup on an expired ID may return null.
    assert!(unsafe { sdl2::sys::SDL_GetWindowFromID(id) }.is_null());
}

/// A dummy driver can create an ordinary window without native handles.
/// Invalid extents must win before any attempt to query its target.
#[cfg(all(test, feature = "vulkan"))]
#[test]
#[ignore = "requires SDL_VIDEODRIVER=dummy"]
fn zero_extent_precedes_native_pair_lookup() {
    if std::env::var("SDL_VIDEODRIVER").as_deref() != Ok("dummy") {
        return;
    }
    let _session = crate::platform::tests::native_session();
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    let window = video.window("no native handles", 16, 16).build().unwrap();
    for (w, h) in [(0, 1), (1, 0), (0, 0)] {
        assert_eq!(
            crate::gpu::backends::vulkan::VulkanRenderer::new(&window, w, h).err().as_deref(),
            Some("initial Vulkan extent must be positive")
        );
    }
    assert!(drawable(&window).is_err());
}

/// Preserve the second extent getter's transport status after Vulkan
/// surface creation. Real WSI setup must roll back all native references.
#[cfg(all(test, feature = "vulkan"))]
mod delayed {
    use super::*;
    use crate::{
        gpu::attachment::OpenError,
        platform::{binding, tests::native_session},
    };
    use neocogi_com_sdk::NC_E_DROPPED;
    use std::{cell::Cell, rc::Rc};

    /// Retain a real drawable through bootstrap, then fail just its resize read.
    #[com_object(persist = false, interfaces(IDrawable, INativeWindowTarget))]
    struct Probe {
        /// Pins the genuine matched native pair.
        owner: ComArc<IDrawableAbi>,
        /// Shared observation of the preflight and WSI queries.
        reads: Rc<Cell<usize>>,
    }
    impl IDrawable for Probe {
        fn pixel_size(&self) -> ComResult<Size, NcStatus> {
            let count = self.reads.get() + 1;
            self.reads.set(count);
            if count == 1 { self.owner.pixel_size() } else { ComResult::Err(NC_E_DROPPED) }
        }
    }
    impl INativeWindowTarget for Probe {
        fn handles(&self) -> ComResult<NativeHandlePair, NcStatus> {
            self.owner.query::<INativeWindowTargetAbi>().unwrap().handles()
        }
    }
    /// A provisional device and surface cannot outlive a failed second read.
    #[test]
    #[ignore = "requires a Vulkan surface"]
    fn second_size_failure_releases_provisional_surface() {
        let _session = native_session();
        let sdl = sdl2::init().unwrap();
        let video = sdl.video().unwrap();
        let window = create(&video, "WSI observation", Size { width: 32, height: 32 }, binding::profile().drawable).unwrap();
        let reads = Rc::new(Cell::new(0));
        let probe: ComArc<IDrawableAbi> = ComArc::new(Probe {
            owner: drawable(&window).unwrap(),
            reads: reads.clone(),
        });
        let services = binding::Selection::Direct.services().unwrap();
        // SAFETY: this target forwards the SDL pair and retains its owner.
        let result = unsafe { services.open(&probe, Default::default()) };
        assert!(matches!(result, Err(OpenError::Call(NC_E_DROPPED))));
        assert_eq!(reads.get(), 2);
        drop(probe);
        drop(drawable(&window).unwrap());
    }
}
