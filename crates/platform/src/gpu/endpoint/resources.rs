//! Immutable textures own their native allocations independently of their device.
use super::*;

#[com_object(persist = false, interfaces(ITexture))]
/// Only this public object keeps the weak registration valid.
struct Texture<B: NativeResources> {
    /// Canonical image wrapper, separate from native image references.
    record: Rc<TextureRecord<B>>,
    /// Stable metadata survives device destruction.
    identity: DriverIdentity,
}
impl<B: NativeResources> ITexture for Texture<B> {
    fn size(&self) -> ComResult<Size, NcStatus> {
        ComResult::Ok(self.record.desc().size())
    }
}
impl<B: NativeResources> IRenderDriverBound for Texture<B> {
    fn driver_identity(&self) -> ComResult<DriverIdentity, NcStatus> {
        ComResult::Ok(self.identity.clone())
    }
}
impl<B: NativeResources> ResourceManager<B> {
    /// Install only completed images, never a temporary render target.
    pub(super) fn register_texture(&mut self, identity: DriverIdentity, image: Rc<B::Image>) -> Result<ComArc<ITextureAbi>, NcStatus> {
        self.register_export(
            identity,
            TextureRecord::Native {
                image,
                #[cfg(feature = "extended-rendering")]
                usage: GpuTextureUsage::SAMPLED | GpuTextureUsage::COPY_SRC,
            },
        )
    }

    /// Keep the export mask beside the exact image revision. The private
    /// framebuffer blit path never creates one of these public records.
    pub(super) fn register_export(&mut self, identity: DriverIdentity, record: TextureRecord<B>) -> Result<ComArc<ITextureAbi>, NcStatus> {
        self.textures.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        let record = Rc::new(record);
        let marker = Rc::downgrade(&record);
        let handle: ComArc<ITextureAbi> = ComArc::try_new(Texture { record, identity })?;
        self.textures.insert(handle.as_raw().object as usize, marker);
        Ok(handle)
    }
    /// Retaining the allocation cannot authenticate a later COM object.
    pub(super) fn texture_record(&self, image: ComRef<'_, ITextureAbi>) -> Result<Rc<TextureRecord<B>>, NcStatus> {
        self.textures
            .get(&(image.as_raw().object as usize))
            .and_then(Weak::upgrade)
            .ok_or(RENDER_E_OWNER)
    }
}
