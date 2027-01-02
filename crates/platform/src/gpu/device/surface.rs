//! Register drawing surfaces and export completed images with independent pixel ownership.
use super::*;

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
    pub(super) fn create_surface(&mut self, core: Rc<B::Core>, desc: RenderSurfaceDesc, limits: &GpuLimits) -> Result<ComArc<IRenderSurfaceAbi>, NcStatus> {
        match desc {
            RenderSurfaceDesc::Framebuffer => self.register_surface(self.framebuffer.clone(), None),
            RenderSurfaceDesc::Image(size) => {
                validate_size(limits, size)?;
                self.register_surface(SurfaceTarget::new(core, RenderSurfaceKind::Image)?, Some(size))
            }
        }
    }

    /// Install a surface only after the complete selection is validated.
    pub(super) fn register_surface(&mut self, target: Rc<SurfaceTarget<B>>, image_size: Option<Size>) -> Result<ComArc<IRenderSurfaceAbi>, NcStatus> {
        let kind = target.kind();
        self.issue::<IRenderSurfaceAbi>(kind, std::cell::RefCell::new(SurfaceRecord { target, image_size, completed: None }))
    }

    /// Retaining the allocation cannot authenticate a later COM object.
    pub(super) fn texture_record(&self, image: ComRef<'_, ITextureAbi>) -> Result<Rc<TextureRecord<B>>, NcStatus> {
        Ok(self.get(image)?.clone())
    }
}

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
