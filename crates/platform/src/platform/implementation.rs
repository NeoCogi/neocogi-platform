// The validated platform implementation expands at crate root from lib.rs.
// Its public surface and native owners are identical for each legal backend selection.
use neocogi_platform::render::platform::*;
use neocogi_platform_contracts::audio::{AudioConfig, AudioDirection, IAudioCapabilitiesAbi, IAudioOpenRequestAbi};
use neocogi_platform::render::abi::*;
use crate::gpu::endpoint::{self, identity};
use forward::Attached;
use neocogi_com_sdk::{ComBox, ComResult, ComArc, ComRef, NcCopyFromBufferOffset, NcStatus, RuntimeHandle, NC_E_INVALID_ARG, com_object};
use std::cell::Cell;
#[cfg(any(not(target_arch = "wasm32"), test, feature = "test-support"))]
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
    /// Shared COM calls may reenter creation. Reserve the one application
    /// slot through publication and allow retry only after failure.
    started: Cell<bool>,
    /// Private multi-device rejection tests share one SDL pump. Production
    /// opens exactly one host and never caches it on the platform root.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    host: RefCell<Weak<NativeHost>>,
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
            started: Cell::new(false),
            #[cfg(all(test, not(target_arch = "wasm32")))]
            host: RefCell::default(),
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
        ShaderCompilerFactory::create(&crate::gpu::compiler::Factory, target)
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
    /// Claim the run before invoking any native callbacks.
    fn create_host_result(&self, title: NcCopyFromBufferOffset<'_, u8>, size: Size) -> ComResult<ComBox<IApplicationHostResultAbi>, NcStatus> {
        if self.started.replace(true) {
            return try_host_creation_result(Err(RENDER_E_STATE.into())).into();
        }
        let result = window_title(title, size).and_then(|title| self.window(title, size));
        let failed = result.is_err();
        let report = host_report(result.map_err(|error| error.context("create application host")));
        if failed || report.is_err() {
            self.started.set(false);
        }
        report.into()
    }
}

/// Validate before acquiring SDL, a DOM mount or any GPU resources.
fn window_title(title: NcCopyFromBufferOffset<'_, u8>, size: Size) -> Result<&str, RenderError> {
    if title.offset() != 0 || size.width <= 0 || size.height <= 0 || title.as_slice().contains(&0) {
        return Err(NC_E_INVALID_ARG.into());
    }
    Ok(std::str::from_utf8(title.as_slice()).map_err(|_| NC_E_INVALID_ARG)?)
}

/// Bootstrap keeps the graphics attachment and input route together until
/// the first window can be published. No client can supply the device.
struct Opened {
    /// Input and native ownership for the initial drawable.
    parts: WindowParts,
    /// The built-in backend's unreplaced execution owner.
    device: ComBox<IRenderDeviceAbi>,
    /// Only SDL owns the authority to open additional physical peers.
    #[cfg(not(target_arch = "wasm32"))]
    native: Option<native::Desktop>,
}

impl Opened {
    /// Move presentation authority out of the graphics attachment before
    /// exposing a device borrow. No implicit window remains in the device.
    fn publish(mut self) -> Result<ComBox<IApplicationHostAbi>, NcStatus> {
        #[cfg(any(test, all(target_arch = "wasm32", feature = "test-support")))]
        WindowAllocation::Owner.check()?;
        // SAFETY: only the private Builtin gate constructs Opened.
        let binding = unsafe { local_device(&mut self.device) }?.take_window()?;
        let initial = ComBox::try_new(WindowObject { parts: self.parts, binding })?;
        ComBox::try_new(HostObject {
            initial: Some(initial),
            device: self.device,
            #[cfg(not(target_arch = "wasm32"))]
            native: self.native,
        })
    }
}

/// Access the concrete device under the unique owner held by this module.
///
/// # Safety
/// The exclusive owner must originate from the local Builtin gate.
unsafe fn local_device(device: &mut ComBox<IRenderDeviceAbi>) -> Result<&mut endpoint::NativeDevice, NcStatus> {
    use neocogi_com_sdk::ComExclusiveObject;
    let object = std::ptr::NonNull::new(device.as_com_mut().as_raw().object).ok_or(RENDER_E_OWNER)?;
    // SAFETY: Services only opens the compiled Builtin through its private
    // gate. The device never leaves Opened or HostObject by value and the
    // returned borrow cannot outlive this exclusive projection.
    unsafe { endpoint::NativeDevice::borrow_abi_mut(object) }
}

/// Allocation failure drops the whole provisional host before returning.
fn host_report(result: Result<Opened, RenderError>) -> Result<ComBox<IApplicationHostResultAbi>, NcStatus> {
    let result = match result {
        Ok(opened) => Ok(opened.publish()?),
        Err(error) => Err(error),
    };
    #[cfg(any(test, all(target_arch = "wasm32", feature = "test-support")))]
    WindowAllocation::Report.check()?;
    try_host_creation_result(result)
}

#[com_object(persist = false, interfaces(IApplicationHost), ownership = exclusive)]
/// One execution owner for the entire application. Windows cannot query it.
struct HostObject {
    /// Taken once by the application or dropped on failed initialization.
    initial: Option<ComBox<IPlatformWindowAbi>>,
    /// All resource creation, execution and completion share this owner.
    device: ComBox<IRenderDeviceAbi>,
    /// Survives even when the application has no open windows.
    #[cfg(not(target_arch = "wasm32"))]
    native: Option<native::Desktop>,
}

impl IApplicationHost for HostObject {
    fn take_initial_window(&mut self) -> ComResult<ComBox<IPlatformWindowAbi>, NcStatus> {
        self.initial.take().ok_or(RENDER_E_STATE).into()
    }

    fn create_window_result(&mut self, title: NcCopyFromBufferOffset<'_, u8>, size: Size) -> ComResult<ComBox<IWindowCreationResultAbi>, NcStatus> {
        let peer: Result<WindowObject, RenderError> = window_title(title, size).and_then(|title| {
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(desktop) = &self.native {
                // SAFETY: publish moved the private Builtin device intact.
                return desktop.peer(unsafe { local_device(&mut self.device) }?, title, size);
            }
            let _ = title;
            Err(RenderError::new(RENDER_E_UNSUPPORTED, "this host supports a single drawable"))
        });
        ComResult::from_fn(|| {
            let outcome = match peer {
                Ok(window) => Ok(ComBox::try_new(window)?),
                Err(error) => Err(error.context("create peer window")),
            };
            try_window_creation_result(outcome)
        })
    }

    fn poll_quit(&mut self) -> ComResult<bool, NcStatus> {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(desktop) = &self.native {
            return desktop.poll_quit().into();
        }
        ComResult::Ok(false)
    }
    /// Borrow the private device interface for the duration of this borrow.
    fn device(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderDeviceAbi>, NcStatus> {
        ComResult::Ok(self.device.as_com_mut())
    }
    /// Borrow the private host interface for the duration of this borrow.
    fn host(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderHostAbi>, NcStatus> {
        self.device.query_mut().into()
    }
    /// Borrow the private encoder interface for the duration of this borrow.
    fn encoder(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderEncoderAbi>, NcStatus> {
        self.device.query_mut().into()
    }
    /// Borrow the private targets interface for the duration of this borrow.
    fn targets(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderTargetsAbi>, NcStatus> {
        self.device.query_mut().into()
    }
    /// Borrow the private transfer interface for the duration of this borrow.
    fn transfer(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderTransferAbi>, NcStatus> {
        self.device.query_mut().into()
    }
    /// Borrow the private completion interface for the duration of this borrow.
    fn completion(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderCompletionAbi>, NcStatus> {
        self.device.query_mut().into()
    }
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
/// Revoke input and hide the physical window before retiring presentation.
struct WindowObject {
    /// Physical owner, event route and observations.
    parts: WindowParts,
    /// Owns this peer's liveness and exact surface.
    binding: endpoint::WindowBinding,
}

/// Platform input and physical lifetime independent of device ownership.
struct WindowParts {
    /// Revoke input before any renderer projection or host is dropped.
    #[cfg(not(target_arch = "wasm32"))]
    _registration: neocogi_com_sdk::ComBox<crate::render::platform::assembly::IWindowRegistrationAbi>,
    /// Host callbacks see only this read-only identity.
    #[cfg(not(target_arch = "wasm32"))]
    extent: ComArc<crate::render::platform::assembly::IWindowExtentAbi>,
    /// DOM registrations and committed text queue belong to the canvas COM object.
    #[cfg(target_arch = "wasm32")]
    input: input::BrowserInputHost,
    /// WebGL tests inspect the same observer as the input listener.
    #[cfg(all(target_arch = "wasm32", any(test, feature = "test-support")))]
    extent: ComArc<IRenderExtentAbi>,
    /// Only a Platform-created SDL window is hidden at logical close.
    /// Its physical lifetime can extend past this owner for late GL deletion.
    #[cfg(not(target_arch = "wasm32"))]
    _created: Option<native::CreatedWindow>,
    /// Unmount on logical close. Native images can still pin the reservation.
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
