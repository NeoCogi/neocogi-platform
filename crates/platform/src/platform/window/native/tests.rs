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
    let mut endpoint = unsafe { super::super::tests::exercise(&root, &source) };
    let token = endpoint.driver_identity().into_result().unwrap();
    let size = Size { width: 80, height: 72 };
    owner.resize(size);
    drop((root, source, owner));
    assert!(weak.upgrade().is_some());
    let drawable = endpoint.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    assert_eq!(endpoint.extent(drawable.as_com_ref()).into_result().unwrap().size().into_result().unwrap(), size);
    let stream: ComArc<IRenderStreamAbi> = ComArc::new(crate::platform::tests::Empty);
    endpoint
        .render_window(
            drawable.as_com_ref(),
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
    drop((drawable, endpoint));
    assert!(weak.upgrade().is_none());
}

/// The stream chooses the next host extent callback for the last public
/// surface release. The block retains only the target it recorded against.
#[cfg(feature = "vulkan")]
mod callbacks {
    use super::*;
    use neocogi_com_sdk::{ComOption, ComRef, ComResult, NcOutputBuffer};
    use std::cell::Cell;

    /// The observer survives the host and stream calls without holding a borrow.
    #[derive(Default)]
    struct Release {
        /// The stream moves the last application reference here once.
        pending: Cell<Option<ComArc<IRenderSurfaceAbi>>>,
        /// Count releases so the test cannot pass by skipping the callback.
        count: Cell<usize>,
    }

    /// Real Xlib owner with an application-controlled size callback.
    struct Host {
        /// Retains both native handles through final release.
        owner: Rc<XWindow>,
        /// Shared with the stream and observed after each presentation.
        release: Rc<Release>,
    }
    impl Window for Host {
        fn handles(&self) -> Result<NativeHandlePair, NcStatus> {
            self.owner.handles()
        }
        fn pixel_size(&self) -> Result<Size, NcStatus> {
            let size = self.owner.measure()?;
            if let Some(surface) = self.release.pending.take() {
                drop(surface);
                self.release.count.set(self.release.count.get() + 1);
            }
            Ok(size)
        }
    }

    /// The same sealed block must remain replayable after the callback.
    #[com_object(persist = false, interfaces(IRenderStream))]
    struct Stream {
        /// Owned for both invocations.
        block: ComBox<IRenderViewBlockAbi>,
        /// Moved out on the first stream request only.
        surface: Cell<Option<ComArc<IRenderSurfaceAbi>>>,
        /// The next size observation consumes the application reference.
        release: Rc<Release>,
    }
    impl IRenderStream for Stream {
        fn view(&self, _: u64, index: u32) -> ComResult<ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
            assert_eq!(index, 0);
            if let Some(surface) = self.surface.take() {
                self.release.pending.set(Some(surface));
            }
            ComResult::Ok(self.block.as_com_ref())
        }
    }

    /// Exercise both window entry points at a stable size. Only the regional
    /// clear can turn a pixel of the host's red pass green.
    #[test]
    #[ignore = "requires X11 and a Vulkan graphics device"]
    fn final_drawable_callback_cannot_invalidate_sealed_window_work() {
        let _session = native_session();
        let root = PlatformObject::new();
        let release = Rc::<Release>::default();
        let source = source(Host {
            owner: Rc::new(XWindow::new()),
            release: release.clone(),
        })
        .unwrap();
        // SAFETY: This retained Xlib pair belongs only to this device on this thread.
        let mut report = unsafe { attach_graphics(&root, source.as_com_ref()) }.unwrap();
        let mut device = report.take_device().into_result().unwrap();
        let drawable = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
        let size = device.extent(drawable.as_com_ref()).into_result().unwrap().size().into_result().unwrap();
        for receipt in [false, true] {
            let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
            let capture = device
                .query_mut::<IRenderTargetsAbi>()
                .unwrap()
                .target_info(surface.as_com_ref())
                .into_result()
                .unwrap()
                .window_capture;
            let root = Rect { x: 0, y: 0, width: 8, height: 8 };
            let mut frame = device.begin_frame().into_result().unwrap();
            let mut view = device
                .begin_view(frame.as_com_mut(), surface.as_com_ref(), RenderViewRoot { local: root, target: root })
                .into_result()
                .unwrap();
            device.clear_color(view.as_com_mut(), 0xff00ff00).into_result().unwrap();
            device.end_view(view.as_com_mut()).into_result().unwrap();
            let block = device.take_block(frame.as_com_mut()).into_result().unwrap();
            device.end_frame(frame.as_com_mut()).into_result().unwrap();
            let stream = ComArc::<IRenderStreamAbi>::new(Stream {
                block,
                surface: Cell::new(Some(surface)),
                release: release.clone(),
            });
            let before = release.count.get();
            for invocation in [1, 2] {
                if receipt {
                    let pass = GpuPassInfo::window(size, invocation, 1, [1., 0., 0., 1.]);
                    let crop = if capture == GpuSupport::Unsupported {
                        ComOption::None
                    } else {
                        ComOption::Some(Rect { x: 1, y: 1, width: 1, height: 1 })
                    };
                    let work = device.submit_window_result(drawable.as_com_ref(), pass, stream.as_com_ref(), crop).into_result().unwrap();
                    check_outcome(&work, "window").unwrap();
                    let mut completion = device.query_mut::<IRenderCompletionAbi>().unwrap();
                    assert_eq!(completion.wait(work.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
                    if capture != GpuSupport::Unsupported {
                        let mut out = NcOutputBuffer::new();
                        completion.readback(work.as_com_ref(), out.output(0, 4)).into_result().unwrap();
                        assert_eq!(out.as_slice(), &[0, 255, 0, 255]);
                        eprintln!("{capture:?} replay {invocation}, pixel {:?}", out.as_slice());
                    }
                } else {
                    device
                        .render_window(
                            drawable.as_com_ref(),
                            RenderInfo {
                                size,
                                invocation,
                                block_count: 1,
                                clear: 0xff0000ff,
                            },
                            stream.as_com_ref(),
                        )
                        .unwrap();
                }
                assert_eq!(release.count.get(), before + 1);
            }
        }
    }
}
