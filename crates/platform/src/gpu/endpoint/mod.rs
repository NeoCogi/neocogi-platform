//! Native execution, resource registries and the renderer's COM endpoint.
//! Host input and event lifetimes are independent of this device.
use crate::{
    render::{abi::*, backend::abi::*, platform::PLATFORM_E_BACKEND},
    gpu::target::SubmissionTarget,
};
use neocogi_com_sdk::{com_object, ComArc, ComInterface, ComRef, ComResult, NcStatus, NC_E_INVALID_ARG};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};

pub(crate) mod execute;
use execute as gpu;
mod prepared;
mod resources;
mod surface;
use prepared::{PreparedFrame, Resources};
use resources::TextureRecord;

/// Reusable typed preparation storage for exactly one native family.
pub(crate) type Prepared = PreparedFrame<gpu::Backend>;

/// Assemble a single device after the host has bound its compiler and the
/// physical provider has successfully constructed a renderer.
pub(crate) fn assemble(gpu: gpu::Gpu, target: ShaderTarget, compiler: ComArc<ShaderCompilerAbi>) -> Result<Rc<Device>, NcStatus> {
    let logical = crate::gpu::GpuDevice::from_fixed(gpu.core(), target, compiler)?;
    Ok(Rc::new(Device {
        logical,
        success: operation_result(Ok(())),
        #[cfg(feature = "vulkan")]
        drawable: gpu.drawable(),
        #[cfg(target_arch = "wasm32")]
        drawable: gpu.core(),
        #[cfg(target_arch = "wasm32")]
        window: gpu.window(),
        #[cfg(any(feature = "glow", feature = "wgpu"))]
        drawable: gpu.drawable.clone(),
        render: RefCell::new(Some(RenderState { gpu, prepared: Prepared::default() })),
        textures: Rc::default(),
        surfaces: RefCell::default(),
    }))
}

/// Publish a separate backend identity. No endpoint projection can
/// recover input, the public window, a drawable or the private backend.
pub(crate) fn export(device: Rc<Device>) -> Result<ComArc<IRenderEndpointAbi>, NcStatus> {
    ComArc::try_new(Endpoint { device })
}

#[com_object(
    persist = false,
    interfaces(IRenderEndpoint, IRenderer, IRenderResourceGroupFactory, ITextureFactory, IRenderSurfaceFactory)
)]
/// Own the render facade while any of its projections is reachable.
struct Endpoint {
    /// Shared with resources and independent host projections.
    device: Rc<Device>,
}

impl IRenderEndpoint for Endpoint {
    /// The actual surface extent remains observable while state is detached.
    fn drawable_size(&self) -> ComResult<Size, NcStatus> {
        self.device.synchronized_drawable_size().map_err(|_| PLATFORM_E_BACKEND).into()
    }
    /// A new narrow graphics identity never has the window's authority.
    fn graphics_host(&self) -> ComResult<ComArc<IRenderHostAbi>, NcStatus> {
        GraphicsHost::for_device(self.device.clone()).into()
    }
}

/// Native renderer and reusable preparation storage are detached together across all foreign stream calls.
pub(crate) struct RenderState {
    /// Owns the generic native backend, context and presentation surface.
    pub(crate) gpu: gpu::Gpu,
    /// Resource references are cleared before restoring this state, preventing a Device ownership cycle.
    prepared: Prepared,
}

/// Existing driver facade retained by active window/surface/host capabilities; images retain only Core.
pub(crate) struct Device {
    /// None throughout preparation and submission; reentrant GPU operations receive RENDER_E_BUSY.
    render: RefCell<Option<RenderState>>,
    /// Immutable device-free success report reused by successful frame and maintenance calls.
    success: ComArc<IRenderOutcomeAbi>,
    /// Generic resource provenance and CPU recording shared with this native device.
    pub(crate) logical: neocogi_platform::gpu::GpuDevice<gpu::Backend>,
    /// Canonical COM identity maps contain weak native records and never own their COM objects.
    pub(crate) textures: Rc<RefCell<HashMap<usize, Weak<TextureRecord>>>>,
    /// Weak construction records authenticate surface parameters without querying caller metadata.
    /// COM uses shared receivers, so registration/retirement use short interior borrows; no registry
    /// borrow spans foreign calls. Public surfaces remove their entry before address reuse.
    pub(crate) surfaces: RefCell<HashMap<usize, Weak<surface::SurfaceRecord>>>,
    /// The static browser adapter synchronizes CSS on explicit requests.
    #[cfg(target_arch = "wasm32")]
    window: gpu::Window,
    /// Extent observation remains live when render state is detached.
    #[cfg(any(target_arch = "wasm32", feature = "vulkan"))]
    pub(crate) drawable: Rc<gpu::Drawable>,
    /// Physical pixels of one native generation without an input owner.
    #[cfg(any(feature = "glow", feature = "wgpu"))]
    drawable: ComArc<IDrawableAbi>,
}

/// Private ownership transaction, never a RefCell guard held while foreign code runs.
pub(crate) struct RenderAccess<'a> {
    /// Native owner remains alive until restoration and pending destruction finish.
    device: &'a Device,
    /// Owned state is taken exactly once and restored by Drop on every Result path.
    pub(crate) state: Option<RenderState>,
}
impl Device {
    /// Verify post-submit retirement without exposing the detached state slot.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn prepared_is_empty(&self) -> bool {
        self.render.borrow().as_ref().is_some_and(|state| state.prepared.blocks().is_empty())
    }

    /// Observes the actual drawable without synchronizing browser CSS or acquiring a frame.
    /// Metadata queries and final submission admission share this owner even while render state is detached.
    pub(crate) fn drawable_size(&self) -> Result<Size, RenderError> {
        #[cfg(not(any(target_arch = "wasm32", feature = "vulkan")))]
        {
            let size = self.drawable.pixel_size().into_result()?;
            if size.width < 0 || size.height < 0 {
                return Err(NC_E_INVALID_ARG.into());
            }
            Ok(size)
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
            crate::platform::browser::resize(&self.window).map_err(|error| self.failure(error))?;
        }
        self.drawable_size()
    }

    /// Takes the complete native state; nested render/upload attempts cannot borrow its internals.
    pub(crate) fn access(&self) -> Result<RenderAccess<'_>, NcStatus> {
        let state = self.render.try_borrow_mut().map_err(|_| RENDER_E_BUSY)?.take().ok_or(RENDER_E_BUSY)?;
        Ok(RenderAccess { device: self, state: Some(state) })
    }
    /// Preserves backend text directly in the operation's returned error.
    pub(crate) fn failure(&self, error: impl std::fmt::Display) -> RenderError {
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
    pub(crate) fn state(&mut self) -> &mut RenderState {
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
impl IRenderResourceGroupFactory for Endpoint {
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

impl IRenderer for Endpoint {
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

impl IRenderDriverBound for Endpoint {
    fn driver_identity(&self) -> ComResult<ComArc<IRenderDriverIdentityAbi>, NcStatus> {
        ComResult::Ok(self.device.logical.driver_identity())
    }
}

impl IRenderDriverBound for GraphicsHost {
    fn driver_identity(&self) -> ComResult<ComArc<IRenderDriverIdentityAbi>, NcStatus> {
        ComResult::Ok(self.device.logical.driver_identity())
    }
}

/// ABI v4 keeps one allocation address across interface projections.
pub(crate) fn identity<I: ComInterface>(interface: &ComArc<I>) -> usize {
    interface.as_raw().object as usize
}
