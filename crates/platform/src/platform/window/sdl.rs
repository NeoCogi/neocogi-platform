//! SDL creation, initial generation capture and compatibility constructors.
use crate::render::{abi::Size, backend::abi::DrawableRequest};
use sdl2::video::Window;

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
        Self::from_window(native::capture(window)?, width, height)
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
#[cfg(any(not(feature="vulkan"),target_os="macos"))]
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
