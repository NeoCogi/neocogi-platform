// The validated platform implementation expands at crate root from lib.rs.
// Its public surface and native owners are identical for each legal backend selection.
use neocogi_platform::render::platform::*;
use neocogi_platform_contracts::audio::{AudioConfig, AudioDirection, IAudioCapabilitiesAbi, IAudioOpenRequestAbi};
use neocogi_platform::render::abi::*;
use neocogi_platform::gpu::target::SubmissionTarget;
use neocogi_platform::platform::prepared::{PreparedFrame, Resources};
use neocogi_com_sdk::{ComResult, ComInterface, ComArc, ComRef, NcCopyFromBufferOffset, NcStatus, RuntimeHandle, NC_E_INVALID_ARG, com_object};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};
mod binding;
mod clipboard;
mod gpu;
#[cfg(not(target_arch = "wasm32"))]
mod input;
mod input_backlog;
#[cfg(not(target_arch = "wasm32"))]
mod native;
mod prepared;
mod wheel;
#[cfg(not(target_arch = "wasm32"))]
mod window;
#[cfg(not(target_arch = "wasm32"))]
use native::NativeHost;
#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(target_arch = "wasm32")]
#[path = "browser_input.rs"]
mod input;
mod resources;
mod surface;
use resources::TextureRecord;

/// Prepared resources are concrete native records, never erased objects or callbacks.
type Prepared = PreparedFrame<gpu::Backend>;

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
            Ok(ComArc::new(self.window(title, size)?))
        })();
        ComResult::Ok(window_creation_result(result.map_err(|error| error.context("create window"))))
    }
}

/// Native renderer and reusable preparation storage are detached together across all foreign stream calls.
struct RenderState {
    /// Owns the generic native backend, context and presentation surface.
    gpu: gpu::Gpu,
    /// Resource references are cleared before restoring this state, preventing a Device ownership cycle.
    prepared: Prepared,
}

/// Existing driver facade retained by active window/surface/host capabilities; images retain only Core.
struct Device {
    /// None throughout preparation and submission; reentrant GPU operations receive RENDER_E_BUSY.
    render: RefCell<Option<RenderState>>,
    /// Immutable device-free success report reused by successful frame and maintenance calls.
    success: ComArc<IRenderOutcomeAbi>,
    /// Generic resource provenance and CPU recording shared with this native device.
    logical: neocogi_platform::gpu::GpuDevice<gpu::Backend>,
    /// Canonical COM identity maps contain weak native records and never own their COM objects.
    textures: Rc<RefCell<HashMap<usize, Weak<TextureRecord>>>>,
    /// Weak construction records authenticate surface parameters without querying caller metadata.
    /// COM uses shared receivers, so registration/retirement use short interior borrows; no registry
    /// borrow spans foreign calls. Public surfaces remove their entry before address reuse.
    surfaces: RefCell<HashMap<usize, Weak<surface::SurfaceRecord>>>,
    /// Polling can access a live SDL owner even while renderer state is detached.
    window: gpu::Window,
    /// The physical drawable remains observable while the owning renderer is detached.
    #[cfg(any(target_arch = "wasm32", feature = "vulkan"))]
    drawable: Rc<gpu::Drawable>,
    /// SDL subsystems outlive the backend and every native window clone.
    #[cfg(not(target_arch = "wasm32"))]
    host: Rc<NativeHost>,
}

/// Private ownership transaction, never a RefCell guard held while foreign code runs.
struct RenderAccess<'a> {
    /// Native owner remains alive until restoration and pending destruction finish.
    device: &'a Device,
    /// Owned state is taken exactly once and restored by Drop on every Result path.
    state: Option<RenderState>,
}
impl Device {
    /// Observes the actual drawable without synchronizing browser CSS or acquiring a frame.
    /// Metadata queries and final submission admission share this owner even while render state is detached.
    fn drawable_size(&self) -> Result<Size, RenderError> {
        #[cfg(not(any(target_arch = "wasm32", feature = "vulkan")))]
        {
            Ok(gpu::pixel_size(&self.window))
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.drawable.drawable_size().map_err(|error| self.failure(error))
        }
        #[cfg(feature = "vulkan")]
        {
            self.drawable.size().map_err(|error| self.failure(error))
        }
    }

    /// Metadata getters expose the platform status, while renderer outcomes retain native detail.
    fn drawable_size_status(&self) -> Result<Size, NcStatus> {
        self.drawable_size().map_err(|_| PLATFORM_E_BACKEND)
    }

    /// Applies the browser's requested canvas size only while this core still owns the drawable.
    fn synchronized_drawable_size(&self) -> Result<Size, RenderError> {
        #[cfg(target_arch = "wasm32")]
        {
            self.drawable.current().map_err(|error| self.failure(error))?;
            browser::resize(&self.window);
        }
        self.drawable_size()
    }

    /// Takes the complete native state; nested render/upload attempts cannot borrow its internals.
    fn access(&self) -> Result<RenderAccess<'_>, NcStatus> {
        let state = self.render.try_borrow_mut().map_err(|_| RENDER_E_BUSY)?.take().ok_or(RENDER_E_BUSY)?;
        Ok(RenderAccess { device: self, state: Some(state) })
    }
    /// Preserves backend text directly in the operation's returned error.
    fn failure(&self, error: impl std::fmt::Display) -> RenderError {
        RenderError::new(RENDER_E_BACKEND, error.to_string())
    }
    /// Reuses only immutable success; each failure has an independent owned report.
    fn complete(&self, result: Result<(), RenderError>, operation: &str) -> ComArc<IRenderOutcomeAbi> {
        match result {
            Ok(()) => self.success.clone(),
            Err(error) => operation_result(Err(error.context(operation))),
        }
    }
    /// Retires submitted snapshots before completing an operation. A primary
    /// failure wins over a cleanup failure. Success and a recoverable window
    /// rejection both depend on successful cleanup.
    /// No native/registry borrow spans a foreign stream, source, or destructor.
    fn execute<T>(&self, operation: impl FnOnce(&mut RenderState) -> Result<T, RenderError>) -> Result<T, RenderError> {
        let mut access = self.access()?;
        let result = operation(access.state());
        let cleanup = access.retire();
        match result {
            Err(error) if error.status == RENDER_E_WINDOW_RETRY => cleanup.and(Err(error)),
            result => result.and_then(|value| cleanup.map(|()| value)),
        }
    }
}
impl RenderAccess<'_> {
    /// Borrow the render state mutably within this local Rust transaction. The borrow never crosses COM.
    fn state(&mut self) -> &mut RenderState {
        self.state.as_mut().expect("live render transaction")
    }
    /// Restores native ownership on both cleanup outcomes; a completed retirement is idempotent.
    fn retire(&mut self) -> Result<(), RenderError> {
        let Some(mut state) = self.state.take() else {
            return Ok(());
        };
        state.prepared.clear();
        let result = state.gpu.maintain().map_err(|error| self.device.failure(error));
        *self.device.render.borrow_mut() = Some(state);
        result
    }
}
impl Drop for RenderAccess<'_> {
    /// Panic and status-only metadata paths still restore ownership and attempt
    /// cleanup. Result-bearing native operations call retire explicitly so their
    /// cleanup failure is returned. Destructors cannot deliver a new error.
    fn drop(&mut self) {
        let _ = self.retire();
    }
}
#[com_object(
    persist = false,
    interfaces(IPlatformWindow, IRenderer, IRenderResourceGroupFactory, ITextureFactory, IRenderSurfaceFactory)
)]
/// One COM identity exposes OS polling, rendering and concrete resource factories.
struct WindowObject {
    /// Resources retain this same native owner after the public window interface is released.
    device: Rc<Device>,
    /// Fractional wheel input belongs to this window and is reset on focus cancellation.
    #[cfg(not(target_arch = "wasm32"))]
    input: RefCell<input::InputState>,
    /// DOM registrations and committed text queue belong to the canvas COM object.
    #[cfg(target_arch = "wasm32")]
    input: input::BrowserInputHost,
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

impl Device {
    /// Resolve the selected surface before constructing its independently controlled resource group.
    /// The live surface borrow identifies the registration without acquiring an owner.
    /// Only locally registered surfaces are accepted; the logical device then validates permissions/limits.
    fn create_group(
        &self,
        limits: RenderGroupLimits,
        surface: ComRef<'_, IRenderSurfaceAbi>,
        permissions: RenderGroupPermissions,
    ) -> Result<neocogi_com_sdk::ComBox<IRenderResourceGroupAbi>, NcStatus> {
        let _access = self.access()?;
        let record = self.surface(surface)?;
        self.logical.create_group(limits, record.target.clone(), permissions)
    }
}
impl IRenderResourceGroupFactory for WindowObject {
    /// Application setup selects the actual target and delegates only the resulting restricted factory.
    fn create_group(
        &self,
        limits: RenderGroupLimits,
        surface: ComRef<'_, IRenderSurfaceAbi>,
        permissions: RenderGroupPermissions,
    ) -> ComResult<neocogi_com_sdk::ComBox<IRenderResourceGroupAbi>, NcStatus> {
        self.device.create_group(limits, surface, permissions).into()
    }
}
impl IRenderResourceGroupFactory for GraphicsHost {
    /// Grants the same group assembly as the window without exposing window presentation or OS interfaces.
    fn create_group(
        &self,
        limits: RenderGroupLimits,
        surface: ComRef<'_, IRenderSurfaceAbi>,
        permissions: RenderGroupPermissions,
    ) -> ComResult<neocogi_com_sdk::ComBox<IRenderResourceGroupAbi>, NcStatus> {
        self.device.create_group(limits, surface, permissions).into()
    }
}
#[com_object(persist = false, interfaces(IRenderHost, IRenderResourceGroupFactory, IRenderSurfaceFactory))]
/// Trusted graphics assembly retains no window COM object, input registration or UI runtime.
/// Its surface/group factory projections select targets and permissions; they cannot recover the window
/// renderer. An independently created image surface exposes only that image's renderer.
struct GraphicsHost {
    /// Native resources survive public window release without retaining UI/event authority.
    device: Rc<Device>,
}
impl GraphicsHost {
    /// Publish a separate allocation so QI cannot turn retained assembly access into a window.
    fn for_device(device: Rc<Device>) -> Result<ComArc<IRenderHostAbi>, NcStatus> {
        ComArc::try_new(Self { device })
    }
}
impl IRenderHost for GraphicsHost {
    /// Reclamation is reachable before GFX lowers and allocates the next frame's resources.
    fn maintain_result(&self) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        ComResult::Ok(self.device.complete(self.device.execute(|_| Ok(())), "maintain renderer"))
    }
    /// Resolves image provenance while detached; the result exclusively owns the imported texture.
    fn import_texture_result(
        &self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        image: ComRef<'_, ITextureAbi>,
    ) -> ComResult<neocogi_com_sdk::ComBox<ITextureImportResultAbi>, NcStatus> {
        let result = self.device.execute(|_| {
            // Resolve the live allocation before capturing its independent native image.
            let record = self.device.texture(image)?;
            self.device.logical.import_texture_with_error(resources, record.image.clone())
        });
        ComResult::Ok(texture_import_result(result.map_err(|error| error.context("import texture"))))
    }
    /// Prepares the owned version without acquiring a target and returns its exact native failure.
    fn prepare_texture_result(
        &self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        texture: ComRef<'_, IGpuBufferAbi>,
    ) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        let result = self.device.execute(|state| {
            let version = self.device.logical.imported_texture_snapshot(resources, texture)?;
            state.gpu.prepare_texture(version).map_err(|error| self.device.failure(error))
        });
        ComResult::Ok(self.device.complete(result, "prepare texture"))
    }

    /// Separate broker identity prevents indirect QueryInterface access to the window.
    fn recording_broker(&self) -> ComResult<ComArc<IRenderViewBrokerAbi>, NcStatus> {
        ComResult::Ok(self.device.logical.broker())
    }
}

impl IRenderer for WindowObject {
    /// Prepares the complete frame without borrowing native state, then executes and explicitly finishes it.
    fn render_result(&self, info: RenderInfo, stream: ComRef<'_, IRenderStreamAbi>) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        let result = (|| -> Result<(), RenderError> {
            if info.size != self.device.synchronized_drawable_size()? {
                return Err(RenderError::new(NC_E_INVALID_ARG, "submitted frame size differs from the window drawable size"));
            }
            self.device.execute(|state| {
                let _operation = self.device.logical.operation()?;
                state.prepared.read(info, stream, self.device.as_ref(), SubmissionTarget::Framebuffer)?;
                // A final callback may also have resized the physical drawable.
                #[cfg(not(feature = "vulkan"))]
                if info.size != self.device.drawable_size()? {
                    return Err(RenderError::new(NC_E_INVALID_ARG, "window drawable size changed during frame preparation"));
                }
                state.gpu.render(info, &state.prepared)
            })
        })();
        ComResult::Ok(self.device.complete(result, "render window"))
    }
}

/// ABI v4 keeps one allocation address across interface projections.
fn identity<I: ComInterface>(interface: &ComArc<I>) -> usize {
    interface.as_raw().object as usize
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

impl IRenderDriverBound for WindowObject {
    fn driver_identity(&self) -> ComResult<ComArc<IRenderDriverIdentityAbi>, NcStatus> {
        ComResult::Ok(self.device.logical.driver_identity())
    }
}

impl IRenderDriverBound for GraphicsHost {
    fn driver_identity(&self) -> ComResult<ComArc<IRenderDriverIdentityAbi>, NcStatus> {
        ComResult::Ok(self.device.logical.driver_identity())
    }
}

/// Owned acceptance observations, enabled explicitly and absent from normal deployment builds.
#[cfg(any(test, feature = "test-support"))]
pub mod testing;

#[cfg(all(any(feature = "glow", feature = "webgl"), any(test, all(target_arch = "wasm32", feature = "test-support"))))]
mod extent_tests;

#[cfg(all(test, feature = "vulkan"))]
mod vulkan_window_tests;
