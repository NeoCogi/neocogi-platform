//! Freeze the renderer's usable subset at device creation. A capability report
//! contains values only and remains readable after its device has shut down.
use super::*;
use neocogi_com_sdk::NC_E_OUT_OF_RANGE;

/// These are ceilings of the current portable layout and compiler. A backend
/// with more hardware slots cannot expose them until the writer can address them.
pub(super) fn limits(max_2d: u32) -> GpuLimits {
    let bindings = crate::render::shader::BindingLimits::profile(cfg!(feature = "extended-rendering"));
    GpuLimits {
        attributes: 16,
        streams: 16,
        max_stride: crate::gpu::vertex::MAX_STRIDE,
        max_element_index: (1 << 24) - 1,
        vertex_output_components: 64,
        fragment_input_components: 64,
        textures_per_stage: bindings.textures,
        uniform_blocks_per_stage: bindings.uniforms,
        total_bindings: 2 * bindings.total(),
        uniform_bytes: 16 * 1024,
        uniform_alignment: 256,
        // A 1-pixel high RGBA8 image must still fit the allocation policy.
        max_2d: max_2d.min((MAX_IMAGE_BYTES / 4) as u32),
        min_point_size: 1.0,
        max_point_size: 1.0,
        max_color_targets: 1,
        max_samples: 1,
        max_buffer_bytes: crate::gpu::resource::MAX_BUFFER_BYTES as u64,
        max_texture_bytes: MAX_IMAGE_BYTES as u64,
    }
}

/// Callers retain their own rules for empty dimensions. Surface suspension
/// permits a zero dimension, but the other side must still fit the hardware.
pub(super) fn check_extent(limits: &GpuLimits, size: Size) -> Result<(), NcStatus> {
    if size.width < 0 || size.height < 0 {
        return Err(NC_E_INVALID_ARG);
    }
    if size.width.max(size.height) as u32 > limits.max_2d {
        return Err(NC_E_OUT_OF_RANGE);
    }
    Ok(())
}

impl<B: NativeResources, D: Driver<B>> Device<B, D> {
    /// Check dimensions before calling application data providers or allocating storage.
    pub(super) fn check_texture_size(&self, size: Size) -> Result<(), NcStatus> {
        check_extent(&self.limits, size)
    }
}

#[com_object(persist = false, interfaces(IGpuCapabilities))]
/// Owned projection of the same limits used for resource admission.
struct Capabilities {
    /// Snapshot only. No back-reference to the physical GPU or execution state.
    limits: GpuLimits,
}

/// Project on request so users that never inspect capabilities pay no COM allocation.
pub(super) fn export(limits: GpuLimits) -> Result<ComArc<IGpuCapabilitiesAbi>, NcStatus> {
    ComArc::try_new(Capabilities { limits })
}

impl IGpuCapabilities for Capabilities {
    fn limits(&self) -> ComResult<GpuLimits, NcStatus> {
        ComResult::Ok(self.limits)
    }

    fn feature(&self, feature: GpuFeature) -> ComResult<GpuSupport, NcStatus> {
        if cfg!(feature = "extended-rendering")
            && matches!(
                feature,
                GpuFeature::BufferMapping | GpuFeature::BufferCopy | GpuFeature::PrimitiveRestart | GpuFeature::SamplerArray
            )
        {
            return ComResult::Ok(GpuSupport::Emulated);
        }
        if cfg!(feature = "extended-rendering") && feature == GpuFeature::PointSize && self.limits.max_point_size > 1.0 {
            return ComResult::Ok(GpuSupport::Native);
        }
        if cfg!(feature = "extended-rendering") && feature == GpuFeature::Divisor {
            return ComResult::Ok(if crate::gpu::vertex::DIRECT_INSTANCE {
                GpuSupport::Native
            } else {
                GpuSupport::Emulated
            });
        }
        if cfg!(feature = "extended-rendering") && matches!(feature, GpuFeature::Fence | GpuFeature::Discard | GpuFeature::FragmentDepth) {
            return ComResult::Ok(GpuSupport::Native);
        }
        // Keep malformed integer tags distinct from recognized but unavailable requests.
        if feature.0 > GpuFeature::BufferMapping.0 {
            return ComResult::Err(neocogi_com_sdk::NC_E_INVALID_TAG);
        }
        ComResult::Ok(GpuSupport::Unsupported)
    }

    fn vertex_format(&self, format: GpuVertexFormat, components: u8, conversion: GpuVertexConversion) -> ComResult<GpuSupport, NcStatus> {
        crate::gpu::vertex::Field::new(format, components, conversion)
            .map(|field| field.support())
            .into()
    }

    fn topology(&self, topology: GpuPrimitiveTopology) -> ComResult<GpuSupport, NcStatus> {
        use GpuPrimitiveTopology as T;
        match topology {
            T::Triangles => ComResult::Ok(GpuSupport::Native),
            T::Points | T::Lines if cfg!(feature = "extended-rendering") => ComResult::Ok(GpuSupport::Native),
            T::LineStrip | T::LineLoop | T::TriangleStrip | T::TriangleFan if cfg!(feature = "extended-rendering") => ComResult::Ok(GpuSupport::Emulated),
            T::Points | T::Lines | T::LineStrip | T::LineLoop | T::TriangleStrip | T::TriangleFan => ComResult::Ok(GpuSupport::Unsupported),
            _ => ComResult::Err(neocogi_com_sdk::NC_E_INVALID_TAG),
        }
    }
}
