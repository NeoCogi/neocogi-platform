//! Mesa pbuffer integration without SDL video or an event pump.
use super::*;
use crate::platform::tests::native_session;
use khronos_egl as api;
use neocogi_com_sdk::NC_E_DROPPED;
use crate::platform::testing::NativeProbe;
mod callbacks;
/// A foreign call can release independently owned values. Take the closure
/// before invoking it so nested observations cannot invoke it a second time.
#[derive(Default)]
struct Hook {
    /// One-based call number counted from arming.
    remaining: Cell<usize>,
    /// Only the provider may run this callback.
    action: Cell<Option<Box<dyn FnOnce()>>>,
}
impl Hook {
    fn arm(&self, n: usize, action: impl FnOnce() + 'static) {
        assert!(n > 0 && self.remaining.get() == 0);
        self.action.set(Some(Box::new(action)));
        self.remaining.set(n);
    }
    fn run(&self) {
        let n = self.remaining.get();
        if n > 0 {
            self.remaining.set(n - 1);
            if n == 1 {
                self.action.take().unwrap()()
            }
        }
    }
}

/// Observations outlive the externally supplied EGL objects.
#[derive(Default)]
struct Counts {
    /// Callback after selecting the actual ES3 context.
    select: Hook,
    /// Callback inside a physical size observation.
    extent: Hook,
    /// Return one provider error independently of context selection.
    fail_extent: Cell<bool>,
    /// One deliberate selection failure after opening the device.
    fail_select: Cell<bool>,
    /// Actual successful calls to eglSwapBuffers.
    swaps: Cell<usize>,
    /// Successful selections, including deletion after endpoint release.
    selections: Cell<usize>,
    /// Observe the owner being destroyed exactly once.
    closed: Cell<bool>,
}

/// One real display, context and matched pbuffer pair, owned by this host.
struct Pbuffer {
    /// Dynamic dispatch remains live through every cleanup operation.
    egl: api::DynamicInstance,
    /// Independent surfaceless Mesa display.
    display: api::Display,
    /// Dedicated non-shared ES3 context.
    context: api::Context,
    /// Same pbuffer for drawing and reading.
    surface: api::Surface,
    /// Callback and release observations.
    counts: Rc<Counts>,
}
impl Pbuffer {
    /// Create physical objects only after checking the selected profile.
    fn new(counts: Rc<Counts>, depth: u8) -> Self {
        // SAFETY: the installed system library supplies the EGL 1.5 ABI.
        let egl = unsafe { api::DynamicInstance::<api::EGL1_5>::load_required() }.unwrap();
        const SURFACELESS_MESA: api::Enum = 0x31DD;
        // SAFETY: EGL_MESA_platform_surfaceless requires EGL_DEFAULT_DISPLAY.
        let display = unsafe { egl.get_platform_display(SURFACELESS_MESA, api::DEFAULT_DISPLAY, &[api::ATTRIB_NONE]) }.unwrap();
        egl.initialize(display).unwrap();
        egl.bind_api(api::OPENGL_ES_API).unwrap();
        let config = egl
            .choose_first_config(
                display,
                &[
                    api::SURFACE_TYPE,
                    api::PBUFFER_BIT,
                    api::RENDERABLE_TYPE,
                    api::OPENGL_ES3_BIT,
                    api::RED_SIZE,
                    8,
                    api::GREEN_SIZE,
                    8,
                    api::BLUE_SIZE,
                    8,
                    api::ALPHA_SIZE,
                    8,
                    api::DEPTH_SIZE,
                    depth.into(),
                    api::NONE,
                ],
            )
            .unwrap()
            .unwrap();
        let context = egl.create_context(display, config, None, &[api::CONTEXT_CLIENT_VERSION, 3, api::NONE]).unwrap();
        let surface = egl
            .create_pbuffer_surface(display, config, &[api::WIDTH, 32, api::HEIGHT, 24, api::NONE])
            .unwrap();
        Self { egl, display, context, surface, counts }
    }
}
impl Binding for Pbuffer {
    fn pixel_size(&self) -> Result<Size, NcStatus> {
        self.counts.extent.run();
        if self.counts.fail_extent.replace(false) {
            return Err(PLATFORM_E_BACKEND);
        }
        let dimension = |field| self.egl.query_surface(self.display, self.surface, field).map_err(|_| PLATFORM_E_BACKEND);
        Ok(Size {
            width: dimension(api::WIDTH)?,
            height: dimension(api::HEIGHT)?,
        })
    }
    fn make_current(&self) -> Result<(), RenderError> {
        self.egl
            .make_current(self.display, Some(self.surface), Some(self.surface), Some(self.context))
            .map_err(|e| RenderError::new(PLATFORM_E_BACKEND, e.to_string()))?;
        self.counts.selections.set(self.counts.selections.get() + 1);
        self.counts.select.run();
        if self.counts.fail_select.replace(false) {
            return Err(RenderError::new(RENDER_E_BACKEND, "fixture selection failed"));
        }
        Ok(())
    }
    fn resolve(&self, symbol: &str) -> *const c_void {
        self.egl.get_proc_address(symbol).map_or(std::ptr::null(), |address| address as *const c_void)
    }
    fn swap(&self) -> Result<(), RenderError> {
        assert_eq!(self.egl.get_current_context(), Some(self.context));
        assert_eq!(self.egl.get_current_display(), Some(self.display));
        assert_eq!(self.egl.get_current_surface(api::DRAW), Some(self.surface));
        assert_eq!(self.egl.get_current_surface(api::READ), Some(self.surface));
        // Verify the rendered frame on this physical binding before presentation.
        use glow::HasContext;
        let mut pixel = [0_u8; 4];
        // SAFETY: the test owns the current ES3 context and its EGL loader.
        // The default framebuffer has a readable RGBA pixel at the origin.
        unsafe {
            let gl = glow::Context::from_loader_function(|symbol| self.resolve(symbol));
            gl.read_pixels(0, 0, 1, 1, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut pixel)));
        }
        assert_eq!(pixel, 0xff2030a0_u32.to_le_bytes());
        self.egl
            .swap_buffers(self.display, self.surface)
            .map_err(|e| RenderError::new(PLATFORM_E_BACKEND, e.to_string()))?;
        self.counts.swaps.set(self.counts.swaps.get() + 1);
        Ok(())
    }
}
impl Drop for Pbuffer {
    /// Only the embedding owner destroys native resources, after late use.
    fn drop(&mut self) {
        self.egl.make_current(self.display, None, None, None).unwrap();
        self.egl.destroy_context(self.display, self.context).unwrap();
        self.egl.destroy_surface(self.display, self.surface).unwrap();
        self.egl.terminate(self.display).unwrap();
        assert!(!self.counts.closed.replace(true));
    }
}

/// A retained texture delays reuse and selects the original GL binding on release.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn supplied_egl_selects_swaps_once_and_outlives_endpoint() {
    let _session = native_session();
    let root = PlatformObject::new();
    let DrawableRequest::Gles3 { depth_bits } = requirements(&root).unwrap() else {
        panic!("expected GLES")
    };
    let counts = Rc::<Counts>::default();
    let source = source(Pbuffer::new(counts.clone(), depth_bits)).unwrap();
    // SAFETY: the fixture retains its dedicated display, surfaces, dispatch
    // and context until the last allocation is deleted on this thread.
    let mut endpoint = unsafe { super::super::tests::exercise(&root, &source) };
    assert_eq!(counts.swaps.get(), 1);
    let texture = endpoint.create_image(Size { width: 2, height: 2 }, InitialGpuData::None).unwrap();
    let drawable = endpoint.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let extent = endpoint.extent(drawable.as_com_ref()).into_result().unwrap();
    let size = extent.size().into_result().unwrap();
    assert_eq!(size, Size { width: 32, height: 24 });
    drop((drawable, endpoint, root));
    assert_eq!(extent.size().into_result().err(), Some(neocogi_com_sdk::NC_E_DROPPED));
    let acquire = || source.acquire_result(binding::profile().drawable).into_result().unwrap();
    assert_eq!(acquire().take_drawable().into_result().err(), Some(PLATFORM_E_BUSY));
    assert!(!counts.closed.get());
    assert_eq!(texture.size().into_result().unwrap(), Size { width: 2, height: 2 });
    let before = counts.selections.get();
    drop(texture);
    assert!(counts.selections.get() > before);
    let acquired = acquire().take_drawable().into_result().unwrap();
    drop((acquired, source));
    assert!(counts.closed.get());
    assert_eq!(counts.swaps.get(), 1);
}

/// Fails before any address or native invocation is possible.
struct Unavailable;
impl Binding for Unavailable {
    fn pixel_size(&self) -> Result<Size, NcStatus> {
        Ok(Size { width: 4, height: 4 })
    }
    fn make_current(&self) -> Result<(), RenderError> {
        Err(RenderError::new(RENDER_E_EXPIRED, "display disconnected"))
    }
    fn resolve(&self, _: &str) -> *const c_void {
        panic!("no dispatch after loss")
    }
    fn swap(&self) -> Result<(), RenderError> {
        panic!("no presentation after loss")
    }
}

/// A completed selection rejection preserves its status and message.
/// Neither a wrong profile nor abandoned report consumes the generation.
#[test]
fn supplied_egl_rejection_retires_the_generation() {
    let root = PlatformObject::new();
    let request = requirements(&root).unwrap();
    let source = source(Unavailable).unwrap();
    let mut wrong = source.acquire_result(DrawableRequest::WebGl2).into_result().unwrap();
    assert_eq!(wrong.take_drawable().into_result().err(), Some(NC_E_INVALID_ARG));
    let unused = source.acquire_result(request).into_result().unwrap();
    check_outcome(&unused, "untaken").unwrap();
    drop(unused);
    // SAFETY: selection fails unconditionally before any native use.
    let mut report = unsafe { attach_graphics(&root, source.as_com_ref()) }.unwrap();
    let failure = check_outcome(&report, "open").unwrap_err();
    assert_eq!(failure.status, RENDER_E_EXPIRED);
    assert_eq!(failure.message, "display disconnected");
    assert_eq!(report.take_device().into_result().err(), Some(RENDER_E_EXPIRED));
    assert_eq!(
        source.acquire_result(request).into_result().unwrap().take_drawable().into_result().err(),
        Some(PLATFORM_E_BACKEND)
    );
}
