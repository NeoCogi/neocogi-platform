//! Only the device and admitted work retain the contents of a public texture.
use super::*;
use crate::gpu::resource::Registration;

#[com_object(persist = false, interfaces(ITexture))]
/// Metadata remains readable after the owning device has released the image.
struct Texture {
    /// Never consult the device to answer an immutable metadata query.
    size: Size,
    /// Stable driver identity cannot be used to recover the device.
    identity: DriverIdentity,
    /// The table owns the record until this generation expires or the device closes.
    _lifetime: Rc<Registration>,
}
impl ITexture for Texture {
    fn size(&self) -> ComResult<Size, NcStatus> {
        ComResult::Ok(self.size)
    }
}
impl IRenderDriverBound for Texture {
    fn driver_identity(&self) -> ComResult<DriverIdentity, NcStatus> {
        ComResult::Ok(self.identity.clone())
    }
}
impl<B: NativeResources> TextureRecord<B> {
    /// A single-level native output permits sampling and copying.
    pub(super) fn output(image: Rc<B::Image>) -> Self {
        Self::Native {
            image,
            usage: GpuTextureUsage::SAMPLED | GpuTextureUsage::COPY_SRC,
        }
    }
}

impl<B: NativeResources> ResourceManager<B> {
    /// Register an exact image. An unpublished candidate's handle must stay
    /// private until the operation and its mandatory cleanup have succeeded.
    pub(super) fn register_texture(&mut self, identity: DriverIdentity, image: Rc<B::Image>) -> Result<ComArc<ITextureAbi>, NcStatus> {
        self.register_export(identity, TextureRecord::output(image))
    }

    /// Keep the export mask beside the exact image revision. The private
    /// framebuffer blit path never creates one of these public records.
    pub(super) fn register_export(&mut self, identity: DriverIdentity, record: TextureRecord<B>) -> Result<ComArc<ITextureAbi>, NcStatus> {
        let install = self.reserve_export(identity, record.desc().size())?;
        Ok(install(Rc::new(record)))
    }

    /// Reserve the wrapper and table capacity before any render work. The
    /// installer borrows the table, so a later insertion cannot take its slot.
    pub(super) fn reserve_export(
        &mut self,
        identity: DriverIdentity,
        size: Size,
    ) -> Result<impl FnOnce(Rc<TextureRecord<B>>) -> ComArc<ITextureAbi> + '_, NcStatus> {
        self.textures.collect();
        let lifetime = self.textures.registration();
        let marker = Rc::downgrade(&lifetime);
        #[cfg(test)]
        if std::mem::take(&mut self.fail_export_handle) {
            return Err(NC_E_OUT_OF_MEMORY);
        }
        let handle: ComArc<ITextureAbi> = ComArc::try_new(Texture { size, identity, _lifetime: lifetime })?;
        self.textures.reserve_handle(handle, marker)
    }
    /// Retaining the allocation cannot authenticate a later COM object.
    pub(super) fn texture_record(&self, image: ComRef<'_, ITextureAbi>) -> Result<Rc<TextureRecord<B>>, NcStatus> {
        self.textures.get(image).cloned()
    }
}
