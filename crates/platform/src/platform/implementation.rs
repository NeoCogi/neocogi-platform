// The validated platform implementation expands at crate root from lib.rs.
// Its public surface and native owners are identical for each legal backend selection.
use neocogi_platform::render::platform::*;
use neocogi_platform_contracts::audio::{AudioConfig, AudioDirection, IAudioCapabilitiesAbi, IAudioOpenRequestAbi};
use neocogi_platform::render::abi::*;
use crate::gpu::endpoint::{self, identity};
#[cfg(any(target_arch = "wasm32", test, feature = "test-support"))]
use crate::gpu::endpoint::Device;
#[cfg(all(target_arch = "wasm32", any(test, feature = "test-support")))]
use crate::gpu::endpoint::Prepared;
#[cfg(any(target_arch = "wasm32", all(test, feature = "glow")))]
use crate::gpu::endpoint::execute as gpu;
use forward::Attached;
use neocogi_com_sdk::{ComResult, ComArc, ComRef, NcCopyFromBufferOffset, NcStatus, RuntimeHandle, NC_E_INVALID_ARG, com_object};
use std::cell::Cell;
use std::rc::{Rc, Weak};
#[cfg(any(not(target_arch = "wasm32"), test, feature = "test-support"))]
use std::cell::RefCell;
mod binding;
mod clipboard;
mod forward;
#[cfg(not(target_arch = "wasm32"))]
mod input;
mod input_backlog;
#[cfg(not(target_arch = "wasm32"))]
mod native;

mod wheel;
#[cfg(not(target_arch = "wasm32"))]
pub mod window;
#[cfg(target_arch = "wasm32")]
#[path = "window/canvas.rs"]
pub mod window;
#[cfg(not(target_arch = "wasm32"))]
use native::NativeHost;
#[cfg(target_arch = "wasm32")]
pub(crate) mod browser;
#[cfg(target_arch = "wasm32")]
#[path = "browser_input.rs"]
mod input;
#[com_object(
    persist = false,
    interfaces(neocogi_platform::render::platform::Platform, neocogi_platform::render::abi::ShaderCompilerFactory)
)]
/// Native bootstrap; initialization is fallible and no native subsystem crosses the COM boundary.
pub struct PlatformObject {
    /// Direct selection or the checked writer projection of the registered backend.
    selection: binding::Selection,
    /// One SDL event pump shared by this platform's windows.
    #[cfg(not(target_arch = "wasm32"))]
    host: RefCell<Option<Rc<NativeHost>>>,
}

impl PlatformObject {
    /// Creates a native-free platform; each device later owns its backend-bound compiler.
    pub fn new() -> Self {
        Self::selected(binding::Selection::Direct)
    }

    /// Construct without initializing a native video, audio or event subsystem.
    fn selected(selection: binding::Selection) -> Self {
        Self {
            selection,
            #[cfg(not(target_arch = "wasm32"))]
            host: RefCell::new(None),
        }
    }
}

impl Default for PlatformObject {
    /// Same native-free construction as `new`.
    fn default() -> Self {
        Self::new()
    }
}

/// Shader compilation is a native-free COM service on the existing platform plugin root.
/// Each returned compiler owns its fixed target and independently owned result graphs.
impl ShaderCompilerFactory for PlatformObject {
    fn create(&self, target: ShaderTarget) -> ComResult<ComArc<ShaderCompilerAbi>, NcStatus> {
        if target == binding::profile().writer.target {
            return self.selection.compiler().into();
        }
        // Keep offline target errors and the optional WGSL test writer.
        ShaderCompilerFactory::create(&crate::render::compiler::Factory, target)
    }
}

impl Platform for PlatformObject {
    /// Query native/backend observations without constructing a window or requesting capture permission.
    fn audio_capabilities(&self) -> ComResult<ComArc<IAudioCapabilitiesAbi>, NcStatus> {
        crate::audio::capabilities().into()
    }
    /// Audio initializes independently of the window host and never constructs a graphics device.
    fn open_audio(&self, direction: AudioDirection, config: AudioConfig) -> ComResult<neocogi_com_sdk::ComBox<IAudioOpenRequestAbi>, NcStatus> {
        crate::audio::open(direction, config).into()
    }
    /// Validates input and publishes one complete native object only after the selected backend exists.
    fn create_window_result(
        &self,
        title: NcCopyFromBufferOffset<'_, u8>,
        size: Size,
    ) -> ComResult<neocogi_com_sdk::ComBox<IWindowCreationResultAbi>, NcStatus> {
        let result = (|| -> Result<_, RenderError> {
            if title.offset() != 0 || size.width <= 0 || size.height <= 0 {
                return Err(NC_E_INVALID_ARG.into());
            }
            let title = std::str::from_utf8(title.as_slice()).map_err(|_| NC_E_INVALID_ARG)?;
            self.window(title, size)
        })();
        ComResult::from_fn(|| {
            let result = match result {
                Ok(window) => Ok(ComArc::try_new(window)?),
                Err(error) => Err(error.context("create window")),
            };
            try_window_creation_result(result)
        })
    }
}

#[com_object(
    persist = false,
    interfaces(IPlatformWindow, IRenderer, IRenderResourceGroupFactory, ITextureFactory, IRenderSurfaceFactory)
)]
/// One COM identity exposes OS polling, rendering and concrete resource factories.
struct WindowObject {
    /// Revoke input before any renderer projection or host is dropped.
    #[cfg(not(target_arch = "wasm32"))]
    _registration: neocogi_com_sdk::ComBox<crate::render::platform::assembly::IWindowRegistrationAbi>,
    /// Host callbacks see only this read-only identity.
    #[cfg(not(target_arch = "wasm32"))]
    extent: ComArc<crate::render::platform::assembly::IWindowExtentAbi>,
    /// DOM registrations and committed text queue belong to the canvas COM object.
    #[cfg(target_arch = "wasm32")]
    input: input::BrowserInputHost,
    /// Complete renderer projections. No native rendering state lives in this facade.
    attached: Attached,
    /// Only test helpers can inspect the native driver directly.
    #[cfg(any(test, feature = "test-support"))]
    device: Rc<Device>,
    /// Browser DOM object, independent of renderer state.
    #[cfg(target_arch = "wasm32")]
    window: browser::MountedCanvas,
    /// Observe exact backend retention without extending the lifetime.
    #[cfg(all(target_arch = "wasm32", any(test, feature = "test-support")))]
    target: neocogi_com_sdk::ComWeak<crate::render::backend::abi::IDrawableAbi>,
    /// Retained independently of the input registration. Drops last.
    #[cfg(not(target_arch = "wasm32"))]
    owner: ComArc<crate::render::platform::assembly::IHostWindowAbi>,
    /// SDL-only lifetime observations for native acceptance tests.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    observed: Option<native::Observed>,
    /// Rejects recursive delivery even after native and queue borrows have been released.
    polling: Cell<bool>,
}

/// Resets delivery authority on all exits without keeping a RefCell borrow during a callback.
struct Polling<'a> {
    /// Delivery flag whose owner remains borrowed until the current callback completes.
    active: &'a Cell<bool>,
}
impl Drop for Polling<'_> {
    fn drop(&mut self) {
        self.active.set(false);
    }
}

#[cfg(feature = "glow")]
/// Acquires one owned root; object construction remains on its typed methods.
#[neocogi_com_sdk::plugin(name = "neocogi.platform.glow")]
fn acquire_root(_runtime: RuntimeHandle) -> Result<ComArc<PlatformAbi>, NcStatus> {
    binding::activate()
}
#[cfg(feature = "vulkan")]
/// Acquires one owned root; object construction remains on its typed methods.
#[neocogi_com_sdk::plugin(name = "neocogi.platform.vulkan")]
fn acquire_root(_runtime: RuntimeHandle) -> Result<ComArc<PlatformAbi>, NcStatus> {
    binding::activate()
}
#[cfg(feature = "wgpu")]
/// Acquires one owned root; object construction remains on its typed methods.
#[neocogi_com_sdk::plugin(name = "neocogi.platform.wgpu")]
fn acquire_root(_runtime: RuntimeHandle) -> Result<ComArc<PlatformAbi>, NcStatus> {
    binding::activate()
}
#[cfg(feature = "webgl")]
/// Acquires one owned root; object construction remains on its typed methods.
#[neocogi_com_sdk::plugin(name = "neocogi.platform.webgl")]
fn acquire_root(_runtime: RuntimeHandle) -> Result<ComArc<PlatformAbi>, NcStatus> {
    binding::activate()
}
// Only the native assembly owns the dynamic entrypoint; browser assembly uses static descriptors.

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

/// Owned acceptance observations, enabled explicitly and absent from normal deployment builds.
#[cfg(any(test, feature = "test-support"))]
pub mod testing;

#[cfg(all(any(feature = "glow", feature = "webgl"), any(test, all(target_arch = "wasm32", feature = "test-support"))))]
mod extent_tests;

#[cfg(all(test, feature = "vulkan"))]
mod vulkan_window_tests;
