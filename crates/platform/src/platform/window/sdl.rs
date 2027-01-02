//! SDL creation, initial generation capture and compatibility constructors.
use crate::render::{abi::Size, backend::abi::DrawableRequest};
use sdl2::video::Window;
#[cfg(not(feature = "glow"))]
use crate::render::platform::PLATFORM_E_BACKEND;

/// Set all precreation flags from the selected profile. The host alone
/// chooses the toolkit and creates the physical object.
pub(crate) fn create(video: &sdl2::VideoSubsystem, title: &str, size: Size, request: DrawableRequest) -> Result<Window, String> {
    let mut builder = video.window(title, size.width as u32, size.height as u32);
    builder.resizable().allow_highdpi();
    match request {
        DrawableRequest::Gles3 { depth_bits } => {
            let attributes = video.gl_attr();
            attributes.set_context_profile(sdl2::video::GLProfile::GLES);
            attributes.set_context_version(3, 0);
            attributes.set_depth_size(depth_bits);
            attributes.set_share_with_current_context(false);
            builder.opengl();
        }
        DrawableRequest::VulkanWindow => {
            #[cfg(not(target_os = "macos"))]
            builder.vulkan();
            #[cfg(target_os = "macos")]
            builder.set_window_flags(builder.window_flags() | sdl2::sys::SDL_WindowFlags::SDL_WINDOW_METAL as u32);
        }
        DrawableRequest::NativeWindow { view_requirement } => {
            use crate::render::backend::abi::ViewRequirement;
            match view_requirement {
                ViewRequirement::Ordinary => {}
                ViewRequirement::Metal => {
                    builder.set_window_flags(builder.window_flags() | sdl2::sys::SDL_WindowFlags::SDL_WINDOW_METAL as u32);
                }
                _ => return Err("unsupported native view requirement".into()),
            }
        }
        DrawableRequest::WebGl2 => return Err("browser canvas required".into()),
    }
    builder.build().map_err(|e| e.to_string())
}

#[cfg(any(feature = "vulkan", feature = "wgpu"))]
pub(crate) mod native;

#[cfg(feature = "vulkan")]
impl crate::gpu::backends::vulkan::VulkanRenderer {
    /// Create a Vulkan surface, retaining a clone of this SDL window.
    /// The caller may drop its clone immediately after construction.
    /// On macOS supply an SDL_WINDOW_METAL window for a dedicated view.
    pub fn new(window: &Window, width: u32, height: u32) -> Result<Self, String> {
        // Keep extent errors independent of native-handle availability.
        Self::check_initial_extent(width, height)?;
        Self::from_window(native::capture(window)?, width, height).map_err(|e| RenderError::from(e).message)
    }
}

#[cfg(feature = "wgpu")]
impl crate::gpu::backends::wgpu::WgpuRenderer {
    /// Create a WGPU surface, retaining this window until after surface drop.
    /// On macOS supply an SDL_WINDOW_METAL window for a dedicated view.
    pub fn new(window: &Window, width: u32, height: u32) -> Result<Self, String> {
        Self::from_window(native::capture(window)?, width, height)
    }
}

/// SDL 2.26+ provides physical pixel dimensions independently of the selected native graphics API.
#[cfg(any(not(feature = "vulkan"), target_os = "macos"))]
pub(crate) fn pixel_size(window: &Window) -> Size {
    let (mut width, mut height) = (0, 0);
    // SAFETY: This owned live window and both writable outputs remain valid for the synchronous SDL call.
    unsafe {
        sdl2::sys::SDL_GetWindowSizeInPixels(window.raw(), &mut width, &mut height);
    }
    Size { width, height }
}

#[cfg(feature = "glow")]
pub(crate) mod gles;

use crate::render::{
    abi::{RenderError, drawable_result},
    backend::abi::{IDrawableSource, IDrawableSourceAbi, IDrawableSourceVtblFor, IDrawableResultAbi},
    platform::PLATFORM_E_BUSY,
};
use neocogi_com_sdk::{com_object, ComArc, ComBox, ComResult, NcStatus, NC_E_INVALID_ARG};

thread_local! {
    /// SDL windows may also enter through the retained Rust constructors.
    /// Their IDs stay unique while pinned on this video thread. Borrow only
    /// for insertion/removal, never during native or COM calls.
    static PRESENTERS: std::cell::RefCell<Vec<u32>> = const {std::cell::RefCell::new(Vec::new())};
}

/// Reserve a window before context or view creation. Rollback and final
/// release use the same Drop path. No generation may replace a live entry.
struct Presentation(u32);

impl Presentation {
    /// Handles attempts through different clones of the same SDL Window.
    fn reserve(window: &Window) -> Result<Self, NcStatus> {
        let id = window.id();
        PRESENTERS.with_borrow_mut(|ids| {
            if ids.contains(&id) {
                return Err(PLATFORM_E_BUSY);
            }
            ids.try_reserve(1).map_err(|_| neocogi_com_sdk::NC_E_OUT_OF_MEMORY)?;
            ids.push(id);
            Ok(Self(id))
        })
    }
}
impl Drop for Presentation {
    /// Never borrow another thread's table, including during thread exit.
    fn drop(&mut self) {
        let _ = PRESENTERS.try_with(|ids| {
            let mut ids = ids.borrow_mut();
            if let Some(index) = ids.iter().position(|id| *id == self.0) {
                ids.swap_remove(index);
            }
        });
    }
}

/// Capability restricted to the native object prepared for the given request.
/// The SDL clone owns video without retaining input, a renderer or its host.
#[com_object(persist = false, interfaces(IDrawableSource))]
struct Source {
    /// Present for platform-owned peers, absent for standalone attachments.
    #[cfg(feature = "glow")]
    context: Option<std::rc::Rc<sdl2::video::GLContext>>,
    /// Prepared by create for exactly this profile.
    window: Window,
    /// Required options cannot be changed on acquisition.
    request: DrawableRequest,
}
/// All drawables in a native application bind this same GLES context.
#[cfg(feature = "glow")]
pub(in crate::platform) fn shared_source(
    window: &Window,
    request: DrawableRequest,
    context: std::rc::Rc<sdl2::video::GLContext>,
) -> Result<ComArc<IDrawableSourceAbi>, NcStatus> {
    ComArc::try_new(Source {
        window: window.clone(),
        request,
        context: Some(context),
    })
}
/// Expose only acquisition and let the host keep its own SDL clone.
#[cfg(any(test, not(feature = "glow")))]
pub(in crate::platform) fn source(window: &Window, request: DrawableRequest) -> Result<ComArc<IDrawableSourceAbi>, NcStatus> {
    ComArc::try_new(Source {
        window: window.clone(),
        request,
        #[cfg(feature = "glow")]
        context: None,
    })
}
impl IDrawableSource for Source {
    /// Hold the reservation even when a successful result is never taken.
    fn acquire_result(&self, request: DrawableRequest) -> ComResult<ComBox<IDrawableResultAbi>, NcStatus> {
        ComResult::from_fn(|| {
            if request != self.request {
                return drawable_result(Err(RenderError::new(NC_E_INVALID_ARG, "incompatible SDL drawable request")));
            }
            let presentation = match Presentation::reserve(&self.window) {
                Ok(value) => value,
                Err(PLATFORM_E_BUSY) => return drawable_result(Err(RenderError::new(PLATFORM_E_BUSY, "SDL window already presenting"))),
                Err(status) => return Err(status),
            };
            #[cfg(feature = "glow")]
            let owner = match gles::reserved(&self.window, presentation, self.context.clone()) {
                Ok(owner) => Ok(owner),
                Err(error) => Err(error.report()?),
            };
            #[cfg(not(feature = "glow"))]
            let owner = match native::reserved(&self.window, presentation) {
                Err(PLATFORM_E_BACKEND) => Err(RenderError::new(PLATFORM_E_BACKEND, "unsupported SDL surface")),
                other => Ok(other?),
            };
            drawable_result(owner)
        })
    }
}

/// Switch repeatedly without rebuilding the device, close the original
/// window with recent work and draw again into the surviving generation.
#[cfg(test)]
#[test]
#[ignore = "requires native video"]
fn one_device_presents_to_two_different_windows() {
    use crate::{
        platform::{binding, tests::native_session},
        render::{Color, FrameInfo, RendererBackend, RendererFrame, prelude::Dimensioni},
    };
    let _session = native_session();
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    let request = binding::profile().drawable;
    let a = Size { width: 64, height: 64 };
    let b = Size { width: 96, height: 48 };
    let first = create(&video, "First", a, request).unwrap();
    let second = create(&video, "Second", b, request).unwrap();
    #[cfg(feature = "glow")]
    let (mut renderer, peer) = {
        use crate::gpu::backends::glow::{Core, GLRenderer, WindowTarget};
        use std::rc::Rc;
        let context = Rc::new(first.gl_create_context().unwrap());
        let one = gles::shared(&first, &context).unwrap();
        let two = gles::shared(&second, &context).unwrap();
        let DrawableRequest::Gles3 { depth_bits } = request else { unreachable!() };
        // SAFETY: both SDL bindings own the same context, on this thread.
        let (core, _) = unsafe { Core::acquire(&one, depth_bits) }.unwrap();
        let peer: WindowTarget = unsafe { core.open_window(&two) }.unwrap();
        (GLRenderer::from_current(core, 64, 64), peer)
    };
    #[cfg(feature = "wgpu")]
    let mut renderer = crate::gpu::backends::wgpu::WgpuRenderer::new(&first, 64, 64).unwrap();
    #[cfg(feature = "vulkan")]
    let mut renderer = crate::gpu::backends::vulkan::VulkanRenderer::new(&first, 64, 64).unwrap();
    #[cfg(feature = "vulkan")]
    let (peer, _) = renderer.open_window(native::capture(&second).unwrap(), b).unwrap();
    #[cfg(feature = "wgpu")]
    let peer = renderer.open_window(native::capture(&second).unwrap(), b).unwrap();
    let core = renderer.core_ref().clone();
    let mut select = |window, size: Size, red| {
        #[cfg(feature = "glow")]
        // SAFETY: the two targets above were created on this exact core.
        let old = unsafe { renderer.core_ref().replace_window(window) }.unwrap();
        #[cfg(not(feature = "glow"))]
        let old = renderer.replace_window(window);
        assert!(std::rc::Rc::ptr_eq(renderer.core_ref(), &core));
        let info = FrameInfo::try_new(Dimensioni::new(size.width, size.height), Color { r: red, g: 24, b: 63, a: 255 }).unwrap();
        assert!(renderer.frame(info).unwrap().finish().unwrap().is_none());
        old
    };
    let original = select(peer, b, 41);
    let peer = select(original, a, 79);
    let original = select(peer, b, 104);
    drop((first, original));
    let info = FrameInfo::try_new(Dimensioni::new(b.width, b.height), Color { r: 120, g: 24, b: 63, a: 255 }).unwrap();
    assert!(renderer.frame(info).unwrap().finish().unwrap().is_none());
}

/// Independent source identities must still serialize one physical window.
/// Exercise both untaken rollback and retained projections through the ABI.
#[cfg(test)]
#[test]
#[ignore = "requires native video"]
fn one_presenter_per_sdl_window_until_final_release() {
    use crate::{
        platform::{binding, tests::native_session},
        render::abi::{check_outcome, RENDER_E_STATE},
    };
    let _session = native_session();
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    let request = binding::profile().drawable;
    let window = create(&video, "source", Size { width: 48, height: 48 }, request).unwrap();
    let first = source(&window, request).unwrap();
    let second = source(&window, request).unwrap();
    let mut wrong = first.acquire_result(DrawableRequest::WebGl2).into_result().unwrap();
    assert_eq!(wrong.take_drawable().into_result().err(), Some(NC_E_INVALID_ARG));
    let busy = || {
        let mut failed = second.acquire_result(request).into_result().unwrap();
        assert_eq!(failed.status().into_result().unwrap(), PLATFORM_E_BUSY.code());
        assert_eq!(failed.take_drawable().into_result().err(), Some(PLATFORM_E_BUSY));
    };
    let ready = || {
        let report = first.acquire_result(request).into_result().unwrap();
        check_outcome(&report, "acquire").unwrap();
        report
    };
    let unused = ready();
    busy();
    drop(unused);
    let mut report = ready();
    let owner = report.take_drawable().into_result().unwrap();
    assert_eq!(report.take_drawable().into_result().err(), Some(RENDER_E_STATE));
    drop(report);
    busy();
    #[cfg(feature = "glow")]
    let projection = owner.query::<crate::render::backend::abi::IGlesContextAbi>().unwrap();
    #[cfg(not(feature = "glow"))]
    let projection = owner.query::<crate::render::backend::abi::INativeWindowTargetAbi>().unwrap();
    drop(owner);
    busy();
    drop(projection);
    drop(ready());
}
