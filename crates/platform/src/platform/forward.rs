//! Keep one public window identity while delegating to the backend.
use super::*;
use crate::render::backend::abi::*;
use neocogi_com_sdk::ComBox;

/// Complete projections for one driver. Query and validate once before
/// installing input or handing any capability to the caller.
pub(super) struct Attached {
    /// Independent backend identity for size and narrow host queries.
    pub(super) endpoint: ComArc<IRenderEndpointAbi>,
    /// Retain the exact host whose provenance was checked during admission.
    pub(super) host: ComArc<IRenderHostAbi>,
    /// Only the endpoint can submit window frames.
    renderer: ComArc<IRendererAbi>,
    /// Native group provenance is checked by the device.
    groups: ComArc<IRenderResourceGroupFactoryAbi>,
    /// Uploads share the same device registry.
    textures: ComArc<ITextureFactoryAbi>,
    /// Image and framebuffer surfaces use this device's driver identity.
    surfaces: ComArc<IRenderSurfaceFactoryAbi>,
    /// Retained canonical driver token for this physical generation.
    driver: ComArc<IRenderDriverIdentityAbi>,
}

impl Attached {
    /// Cross-check all inherited driver identities and the host before
    /// exposing a window. The narrow host must be a separate allocation.
    pub(super) fn bind(endpoint: ComArc<IRenderEndpointAbi>) -> Result<Self, NcStatus> {
        let renderer = endpoint.query::<IRendererAbi>()?;
        let groups = endpoint.query::<IRenderResourceGroupFactoryAbi>()?;
        let textures = endpoint.query::<ITextureFactoryAbi>()?;
        let surfaces = endpoint.query::<IRenderSurfaceFactoryAbi>()?;
        let driver = endpoint.driver_identity().into_result()?;
        let host = endpoint.graphics_host().into_result()?;
        if identity(&endpoint) == identity(&host)
            || [identity(&renderer), identity(&groups), identity(&textures), identity(&surfaces)]
                .into_iter()
                .any(|key| key != identity(&endpoint))
        {
            return Err(NC_E_INVALID_ARG);
        }
        // Stop on the first failed call or mismatched driver. Later
        // projections may fail independently and must not mask it.
        let check = |projection: ComResult<ComArc<IRenderDriverIdentityAbi>, NcStatus>| {
            if identity(&projection.into_result()?) != identity(&driver) {
                return Err(RENDER_E_OWNER);
            }
            Ok(())
        };
        check(renderer.driver_identity())?;
        check(groups.driver_identity())?;
        check(textures.driver_identity())?;
        check(surfaces.driver_identity())?;
        check(host.driver_identity())?;
        check(host.query::<IRenderResourceGroupFactoryAbi>()?.driver_identity())?;
        check(host.query::<IRenderSurfaceFactoryAbi>()?.driver_identity())?;
        Ok(Self {
            endpoint,
            host,
            renderer,
            groups,
            textures,
            surfaces,
            driver,
        })
    }
}
impl IRenderDriverBound for WindowObject {
    fn driver_identity(&self) -> ComResult<ComArc<IRenderDriverIdentityAbi>, NcStatus> {
        ComResult::Ok(self.attached.driver.clone())
    }
}
impl IRenderer for WindowObject {
    /// Preserve the backend's exact outcome and transport status.
    fn render_result(&self, info: RenderInfo, stream: ComRef<'_, IRenderStreamAbi>) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        self.attached.renderer.render_result(info, stream)
    }
}
impl ITextureFactory for WindowObject {
    fn create_texture_result(&self, size: Size, pixels: InitialGpuData<'_>) -> ComResult<ComBox<ITextureCreationResultAbi>, NcStatus> {
        self.attached.textures.create_texture_result(size, pixels)
    }
}
impl IRenderResourceGroupFactory for WindowObject {
    fn create_group(
        &self,
        limits: RenderGroupLimits,
        surface: ComRef<'_, IRenderSurfaceAbi>,
        permissions: RenderGroupPermissions,
    ) -> ComResult<ComBox<IRenderResourceGroupAbi>, NcStatus> {
        self.attached.groups.create_group(limits, surface, permissions)
    }
}
impl IRenderSurfaceFactory for WindowObject {
    fn create_surface(&self, desc: RenderSurfaceDesc) -> ComResult<ComArc<IRenderSurfaceAbi>, NcStatus> {
        self.attached.surfaces.create_surface(desc)
    }
}
