//! Exercise real Vulkan and WGPU presentation through a host-owned Xlib pair.
use super::*;
use crate::platform::tests::native_session;
use libloading::Library;
use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void};

/// ABI handle to the real opaque Xlib Display.
type Display = *mut c_void;
/// XCreateSimpleWindow signature from Xlib.h.
type Create = unsafe extern "C" fn(Display, c_ulong, c_int, c_int, c_uint, c_uint, c_uint, c_ulong, c_ulong) -> c_ulong;

/// No SDL window or event pump participates in the lifetime of this pair.
struct XWindow {
    /// Keep all native function addresses live.
    library: Library,
    /// Matched connection retained through surface destruction.
    display: Display,
    /// Real zero-based X screen for this window's root.
    screen: c_int,
    /// Integer XID. Never used as an address.
    window: c_ulong,
}

impl XWindow {
    /// Create and map a window on the configured X server.
    fn new() -> Self {
        let size = Size { width: 64, height: 64 };
        // SAFETY: libX11.so.6 exports the following Xlib ABI. Resolve
        // only the specified signatures and keep the library loaded.
        unsafe {
            let library = Library::new("libX11.so.6").unwrap();
            let open = library.get::<unsafe extern "C" fn(*const c_char) -> Display>(b"XOpenDisplay").unwrap();
            let display = open(std::ptr::null());
            assert!(!display.is_null(), "required X11 display");
            let screen = library.get::<unsafe extern "C" fn(Display) -> c_int>(b"XDefaultScreen").unwrap()(display);
            let root = library.get::<unsafe extern "C" fn(Display, c_int) -> c_ulong>(b"XRootWindow").unwrap()(display, screen);
            let window = library.get::<Create>(b"XCreateSimpleWindow").unwrap()(display, root, 0, 0, size.width as u32, size.height as u32, 0, 0, 0);
            assert_ne!(window, 0);
            library.get::<unsafe extern "C" fn(Display, c_ulong) -> c_int>(b"XMapWindow").unwrap()(display, window);
            let owner = Self { library, display, screen, window };
            owner.sync();
            owner
        }
    }
    /// Wait for the server to apply the window changes before WSI observation.
    fn sync(&self) {
        // SAFETY: live display and the exact XSync signature.
        unsafe {
            self.library.get::<unsafe extern "C" fn(Display, c_int) -> c_int>(b"XSync").unwrap()(self.display, 0);
        }
    }
    /// Resize without changing the physical generation.
    fn resize(&self, size: Size) {
        // SAFETY: live matching display and XID, positive test dimensions.
        unsafe {
            self.library
                .get::<unsafe extern "C" fn(Display, c_ulong, c_uint, c_uint) -> c_int>(b"XResizeWindow")
                .unwrap()(self.display, self.window, size.width as u32, size.height as u32);
        }
        self.sync();
        // XSync finishes server requests, but the window manager can
        // apply the ConfigureRequest later on a separate connection.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while self.measure().unwrap() != size {
            assert!(std::time::Instant::now() < until, "window manager did not apply the resize");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    /// Observe the actual geometry in pixels on this pair's connection.
    fn measure(&self) -> Result<Size, NcStatus> {
        type Geometry =
            unsafe extern "C" fn(Display, c_ulong, *mut c_ulong, *mut c_int, *mut c_int, *mut c_uint, *mut c_uint, *mut c_uint, *mut c_uint) -> c_int;
        let (mut root, mut x, mut y, mut width, mut height, mut border, mut depth) = (0, 0, 0, 0, 0, 0, 0);
        // SAFETY: signature from Xlib.h, live connection and XID, all
        // writable outputs remain in scope for this synchronous query.
        let ok = unsafe {
            self.library.get::<Geometry>(b"XGetGeometry").unwrap()(
                self.display,
                self.window,
                &mut root,
                &mut x,
                &mut y,
                &mut width,
                &mut height,
                &mut border,
                &mut depth,
            )
        };
        if ok == 0 {
            return Err(PLATFORM_E_BACKEND);
        }
        Ok(Size {
            width: width as i32,
            height: height as i32,
        })
    }
}
impl Drop for XWindow {
    fn drop(&mut self) {
        // SAFETY: this is the final owner and dependent WSI objects are gone.
        unsafe {
            self.library.get::<unsafe extern "C" fn(Display, c_ulong) -> c_int>(b"XDestroyWindow").unwrap()(self.display, self.window);
            self.library.get::<unsafe extern "C" fn(Display) -> c_int>(b"XCloseDisplay").unwrap()(self.display);
        }
    }
}
impl Window for Rc<XWindow> {
    fn handles(&self) -> Result<NativeHandlePair, NcStatus> {
        #[allow(clippy::unnecessary_cast)] // XIDs also support ILP32.
        Ok(NativeHandlePair::Xlib {
            display: self.display.expose_provenance() as u64,
            screen: self.screen,
            window: self.window as u64,
            visual_id: 0,
        })
    }
    fn pixel_size(&self) -> Result<Size, NcStatus> {
        self.measure()
    }
}

/// Supply a pair directly, draw, resize and release the host before the
/// endpoint. Presentation belongs entirely to the selected backend.
#[test]
#[ignore = "requires X11 and a native Vulkan or WGPU device"]
fn supplied_xlib_window_presents_and_resizes() {
    let _session = native_session();
    let root = PlatformObject::new();
    assert!(matches!(
        requirements(&root).unwrap(),
        DrawableRequest::VulkanWindow | DrawableRequest::NativeWindow { .. }
    ));
    let owner = Rc::new(XWindow::new());
    let weak = Rc::downgrade(&owner);
    let source = source(owner.clone()).unwrap();
    // SAFETY: one retained owner controls this exact dedicated display pair.
    let endpoint = unsafe { super::super::tests::exercise(&root, &source) };
    let token = endpoint.driver_identity().into_result().unwrap();
    let size = Size { width: 80, height: 72 };
    owner.resize(size);
    drop((root, source, owner));
    assert!(weak.upgrade().is_some());
    assert_eq!(endpoint.drawable_size().into_result().unwrap(), size);
    let stream: ComArc<IRenderStreamAbi> = ComArc::new(crate::platform::tests::Empty);
    endpoint
        .query::<IRendererAbi>()
        .unwrap()
        .render(
            RenderInfo {
                invocation: 3,
                size,
                block_count: 0,
                clear: 0xff001122,
            },
            stream.as_com_ref(),
        )
        .unwrap();
    assert_eq!(identity(&token), identity(&endpoint.driver_identity().into_result().unwrap()));
    drop(endpoint);
    assert!(weak.upgrade().is_none());
}
