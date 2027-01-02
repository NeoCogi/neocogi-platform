//! Public textures own immutable image records. Imports retain the pixels independently.
use super::*;

impl<B: NativeResources> TextureRecord<B> {
    /// A single-level native output permits sampling and copying.
    pub(super) fn output(image: Rc<B::Image>) -> Self {
        Self {
            image,
            usage: GpuTextureUsage::SAMPLED | GpuTextureUsage::COPY_SRC,
        }
    }
}

impl<B: NativeResources, D: Driver<B>> Device<B, D> {
    /// Finish provider work before publishing an immutable image.
    pub(super) fn finish_export(&mut self, result: Result<TextureRecord<B>, RenderError>) -> Result<ComArc<ITextureAbi>, RenderError> {
        let record = self.finish_resource(result)?;
        self.resources.issue::<ITextureAbi>(record.desc().size(), Rc::new(record)).map_err(|error| {
            // A rejected image can own the last GL reference. Settle any
            // recording abandoned during deletion and keep the first error.
            self.render.discard_dropped_frame();
            error.into()
        })
    }
}

impl<B: NativeResources> ResourceManager<B> {
    /// Retaining the allocation cannot authenticate a later COM object.
    pub(super) fn texture_record(&self, image: ComRef<'_, ITextureAbi>) -> Result<Rc<TextureRecord<B>>, NcStatus> {
        Ok(self.get(image)?.clone())
    }
}
