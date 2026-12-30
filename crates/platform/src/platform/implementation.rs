// The validated platform implementation expands at crate root from lib.rs.
// Its public surface and native owners are identical for each legal backend selection.
use neocogi_platform::render::platform::*;
use neocogi_platform_contracts::audio::{AudioConfig, AudioDirection, IAudioCapabilitiesAbi, IAudioOpenRequestAbi};
use neocogi_platform::render::abi::*;
use crate::gpu::endpoint::{self, identity};
use forward::Attached;
use neocogi_com_sdk::{ComResult, ComArc, ComRef, NcCopyFromBufferOffset, NcStatus, RuntimeHandle, NC_E_INVALID_ARG, com_object};
use std::cell::Cell;
#[cfg(any(not(target_arch = "wasm32"), test, feature = "test-support"))]
use std::rc::{Rc, Weak};
#[cfg(any(not(target_arch = "wasm32"), test, feature = "test-support"))]
use std::cell::RefCell;
/// Both host implementations expose the same six exclusive projections.
/// Keep the device private so owning queries cannot detach it from a window.
macro_rules! window_render_interfaces {
    () => {
        /// Borrow the private device interface for this window alone.
        fn device(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderDeviceAbi>, NcStatus> {
            ComResult::Ok(self.device.as_com_mut())
        }
        /// Borrow the private host interface for this window alone.
        fn host(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderHostAbi>, NcStatus> {
            self.device.query_mut().into()
        }
        /// Borrow the private encoder interface for this window alone.
        fn encoder(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderEncoderAbi>, NcStatus> {
            self.device.query_mut().into()
        }
        /// Borrow the private targets interface for this window alone.
        fn targets(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderTargetsAbi>, NcStatus> {
            self.device.query_mut().into()
        }
        /// Borrow the private transfer interface for this window alone.
        fn transfer(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderTransferAbi>, NcStatus> {
            self.device.query_mut().into()
        }
        /// Borrow the private completion interface for this window alone.
        fn completion(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderCompletionAbi>, NcStatus> {
            self.device.query_mut().into()
        }
    };
}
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
    /// Video and clipboard may outlive the last input registration.
    /// Reject recursive initialization while SDL is constructing the host.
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
        budget: RenderBudget,
    ) -> ComResult<neocogi_com_sdk::ComBox<IWindowCreationResultAbi>, NcStatus> {
        let result = (|| -> Result<_, RenderError> {
            if title.offset() != 0 || size.width <= 0 || size.height <= 0 || title.as_slice().contains(&0) {
                return Err(NC_E_INVALID_ARG.into());
            }
            let title = std::str::from_utf8(title.as_slice()).map_err(|_| NC_E_INVALID_ARG)?;
            self.window_with_budget(title, size, budget)
        })();
        window_report(result.map_err(|error| error.context("create window"))).into()
    }
}

/// Both native attachment and ordinary creation transfer a single window.
/// Keep final allocation failures outside the completed outcome. Failure at
/// either boundary drops the whole window, starting with its registration.
fn window_report(result: Result<WindowObject, RenderError>) -> Result<neocogi_com_sdk::ComBox<IWindowCreationResultAbi>, NcStatus> {
    let result = match result {
        Ok(window) => {
            #[cfg(any(test, all(target_arch = "wasm32", feature = "test-support")))]
            WindowAllocation::Owner.check()?;
            Ok(neocogi_com_sdk::ComBox::try_new(window)?)
        }
        Err(error) => Err(error),
    };
    #[cfg(any(test, all(target_arch = "wasm32", feature = "test-support")))]
    WindowAllocation::Report.check()?;
    try_window_creation_result(result)
}

/// Deterministic failures immediately before fallible owner construction.
#[cfg(any(test, all(target_arch = "wasm32", feature = "test-support")))]
#[derive(Clone, Copy, PartialEq)]
enum WindowAllocation {
    /// Native input registration after inserting the live route.
    #[cfg(not(target_arch = "wasm32"))]
    Registration,
    /// Native window creation after initializing video.
    #[cfg(not(target_arch = "wasm32"))]
    NativeWindow,
    /// Graphics setup after creating the native host window.
    #[cfg(not(target_arch = "wasm32"))]
    Device,
    /// Canvas reservation after insertion but before allocation of its owner.
    #[cfg(target_arch = "wasm32")]
    CanvasTarget,
    /// The final exclusive window owner.
    Owner,
    /// The completed creation report.
    Report,
}
#[cfg(any(test, all(target_arch = "wasm32", feature = "test-support")))]
thread_local! {
    /// One-shot fault scoped to the current test thread.
    static FAIL_ALLOCATION: Cell<Option<WindowAllocation>> = const { Cell::new(None) };
}
#[cfg(any(test, all(target_arch = "wasm32", feature = "test-support")))]
impl WindowAllocation {
    /// Fail once while the unpublished value is still owned by the caller.
    fn check(self) -> Result<(), NcStatus> {
        if FAIL_ALLOCATION.get() == Some(self) {
            FAIL_ALLOCATION.set(None);
            return Err(neocogi_com_sdk::NC_E_OUT_OF_MEMORY);
        }
        Ok(())
    }
}

#[com_object(persist = false, interfaces(IPlatformWindow), ownership = exclusive)]
/// The public identity exposes only a window. Drop input and observers first,
/// then the complete device while its host or DOM mount still exists.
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
    /// The device and the input listener observe the same WebGL generation.
    #[cfg(target_arch = "wasm32")]
    extent: ComArc<IRenderExtentAbi>,
    /// Only a Platform-created SDL window is hidden at logical close.
    /// Its physical lifetime can extend past this owner for late GL deletion.
    #[cfg(not(target_arch = "wasm32"))]
    _created: Option<native::CreatedWindow>,
    /// The only execution owner. Sibling interfaces are short reborrows.
    device: neocogi_com_sdk::ComBox<IRenderDeviceAbi>,
    /// Unmount after the device shuts down. Native images can still pin the reservation.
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
