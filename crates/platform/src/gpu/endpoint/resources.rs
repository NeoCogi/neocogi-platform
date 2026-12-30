//! Only the device and admitted work retain the contents of a public texture.
use super::*;
use crate::gpu::resource::Handle;

#[com_object(persist = false, interfaces(ITexture))]
/// Metadata remains readable after the owning device has released the image.
struct Texture {
    /// Never consult the device to answer an immutable metadata query.
    size: Size,
    /// Stable driver identity cannot be used to recover the device.
    identity: DriverIdentity,
    /// The table owns the record until this generation expires or the device closes.
    _handle: Rc<Handle<ITextureAbi>>,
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

impl<B: NativeResources, D: Driver<B>> Device<B, D> {
    /// Retirement and readback can release public images. Deleting those
    /// images can abandon a recording or lose the device before publication.
    pub(super) fn finish_export(&mut self, result: Result<TextureRecord<B>, RenderError>) -> Result<ComArc<ITextureAbi>, RenderError> {
        self.resources.textures.drain();
        let record = self.finish_resource(result)?;
        match self.resources.reserve_export(self.identity.clone(), record.desc().size()) {
            Ok(install) => Ok(install(Rc::new(record))),
            Err(error) => {
                // A failed reservation may leave us holding the last native
                // reference. Refund an abandoned frame and keep this error.
                drop(record);
                self.render.discard_dropped_frame();
                Err(error.into())
            }
        }
    }
}

impl<B: NativeResources> ResourceManager<B> {
    /// The owner drains expired registrations before this callback-free
    /// reservation. A synchronous submission reserves before issuing work.
    pub(super) fn reserve_export(
        &mut self,
        identity: DriverIdentity,
        size: Size,
    ) -> Result<impl FnOnce(Rc<TextureRecord<B>>) -> ComArc<ITextureAbi> + '_, NcStatus> {
        #[cfg(test)]
        if std::mem::take(&mut self.fail_export_handle) {
            return Err(NC_E_OUT_OF_MEMORY);
        }
        let pending = self.textures.prepare_shared(|_handle| ComArc::try_new(Texture { size, identity, _handle }))?;
        Ok(move |record| self.textures.commit(pending, record))
    }
    /// Retaining the allocation cannot authenticate a later COM object.
    pub(super) fn texture_record(&self, image: ComRef<'_, ITextureAbi>) -> Result<Rc<TextureRecord<B>>, NcStatus> {
        self.textures.get(image).cloned()
    }
}
