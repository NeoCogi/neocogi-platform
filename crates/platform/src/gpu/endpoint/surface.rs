//! A shareable surface identifies a device-owned target and has no submission path.
use super::*;

#[com_object(persist = false, interfaces(IRenderSurface))]
/// Public metadata stays independent of the device and the last completed image.
struct Surface {
    /// Compatible device metadata.
    identity: DriverIdentity,
    /// Immutable target class.
    kind: RenderSurfaceKind,
    /// Sole strong reference to the registration.
    _lifetime: Rc<crate::gpu::resource::Registration>,
}
impl IRenderDriverBound for Surface {
    fn driver_identity(&self) -> ComResult<DriverIdentity, NcStatus> {
        ComResult::Ok(self.identity.clone())
    }
}
impl IRenderSurface for Surface {
    fn kind(&self) -> ComResult<RenderSurfaceKind, NcStatus> {
        ComResult::Ok(self.kind)
    }
}
/// Zero suspends rendering. The other dimension must still be representable.
pub(super) fn validate_size(limits: &GpuLimits, size: Size) -> Result<(), NcStatus> {
    if size.width < 0 || size.height < 0 {
        return Err(NC_E_INVALID_ARG);
    }
    // Validate a minimal positive counterpart so even a suspended dimension cannot
    // smuggle an unbounded extent into later allocation.
    rgba_bytes(Size {
        width: size.width.max(1),
        height: size.height.max(1),
    })?;
    // Reject malformed RGBA storage before applying the narrower device limits.
    capabilities::check_extent(limits, size)
}
impl<B: NativeResources> ResourceManager<B> {
    /// Record the physical target and initial size without allocating image storage.
    pub(super) fn create_surface(
        &mut self,
        identity: DriverIdentity,
        core: Rc<B::Core>,
        desc: RenderSurfaceDesc,
        limits: &GpuLimits,
    ) -> Result<ComArc<IRenderSurfaceAbi>, NcStatus> {
        let (kind, image_size) = match desc {
            RenderSurfaceDesc::Framebuffer => (RenderSurfaceKind::Framebuffer, None),
            RenderSurfaceDesc::Image(size) => {
                validate_size(limits, size)?;
                (RenderSurfaceKind::Image, Some(size))
            }
        };
        let target = SurfaceTarget::new(core, kind)?;
        self.register_surface(identity, target, image_size)
    }

    /// Install a surface only after the complete selection is validated.
    pub(super) fn register_surface(
        &mut self,
        identity: DriverIdentity,
        target: Rc<SurfaceTarget<B>>,
        image_size: Option<Size>,
    ) -> Result<ComArc<IRenderSurfaceAbi>, NcStatus> {
        let kind = target.kind();
        let lifetime = self.surfaces.registration();
        let marker = Rc::downgrade(&lifetime);
        let handle: ComArc<IRenderSurfaceAbi> = ComArc::try_new(Surface { identity, kind, _lifetime: lifetime })?;
        self.surfaces
            .insert(handle.as_com_ref(), marker, SurfaceRecord { target, image_size, completed: None })?;
        Ok(handle)
    }
}
