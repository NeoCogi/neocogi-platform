//! Freeze the renderer's usable subset at device creation. A capability report
//! contains values only and remains readable after its device has shut down.
use super::*;
use neocogi_com_sdk::NC_E_OUT_OF_RANGE;

/// These are ceilings of the current portable layout and compiler. A backend
/// with more hardware slots cannot expose them until the writer can address them.
pub(super) fn limits(max_2d: u32) -> GpuLimits {
    use neocogi_platform_contracts::render::shader::ast::TextureOp;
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
        max_lod_bias: if cfg!(feature = "extended-rendering") { 2.0 } else { 0.0 },
        min_texel_offset: if cfg!(feature = "extended-rendering") { TextureOp::MIN_OFFSET } else { 0 },
        max_texel_offset: if cfg!(feature = "extended-rendering") { TextureOp::MAX_OFFSET } else { 0 },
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

/// Frozen dimensions for sampled color images. The rows contain no
/// dispatch or device references. Only the extended profile allocates the
/// table, shared by the device and any detached capability reports.
#[derive(Clone)]
pub(super) struct SampledFormats {
    /// A device restriction on allocated level zero, separate from
    /// the logical rules for partial blocks at lower mips.
    #[cfg(feature = "extended-rendering")]
    block_aligned: bool,
    /// One exact 2D usage probe per admitted encoding. Each successful
    /// row bounds width, height and mip count separately.
    #[cfg(feature = "extended-rendering")]
    rows: Rc<[Option<[u32; 3]>; GpuTextureFormat::Stencil8.0 as usize + 1]>,
}

impl SampledFormats {
    /// Probe before exporting a device. This never calls application code.
    pub(super) fn probe<B: NativeResources>(_core: &B::Core) -> Self {
        Self::new(B::BLOCK_ALIGNED_TEXTURES, |format| B::sampled_limits(_core, format))
    }

    /// Keep test probes on the same logical admission path as real hardware.
    pub(super) fn new(_block_aligned: bool, _query: impl Fn(GpuTextureFormat) -> Option<[u32; 3]>) -> Self {
        Self {
            #[cfg(feature = "extended-rendering")]
            block_aligned: _block_aligned,
            #[cfg(feature = "extended-rendering")]
            rows: Rc::new(std::array::from_fn(|i| {
                let format = GpuTextureFormat(i as u8);
                if !crate::gpu::resource::sampled_format(format, GpuTextureDimension::D2, 1) {
                    return None;
                }
                _query(crate::gpu::resource::physical_format(format)).filter(|limits| !limits.contains(&0))
            })),
        }
    }

    /// All callers perform structural and logical format checks first.
    pub(super) fn supports(&self, desc: GpuTextureDesc) -> bool {
        #[cfg(feature = "extended-rendering")]
        {
            if self.block_aligned && crate::gpu::resource::partial_blocks(desc) {
                return false;
            }
            self.bounds(desc.format)
                .is_some_and(|[w, h, n]| desc.width <= w && desc.height <= h && desc.mip_count <= n)
        }
        #[cfg(not(feature = "extended-rendering"))]
        {
            self.bounds(desc.format).is_some()
        }
    }

    /// A compact device opens only under the baseline RGBA8 contract.
    fn bounds(&self, format: GpuTextureFormat) -> Option<[u32; 3]> {
        #[cfg(feature = "extended-rendering")]
        {
            self.rows.get(usize::from(format.0)).copied().flatten()
        }
        #[cfg(not(feature = "extended-rendering"))]
        {
            crate::gpu::resource::sampled_format(format, GpuTextureDimension::D2, 1).then_some([u32::MAX; 3])
        }
    }
}

#[com_object(persist = false, interfaces(IGpuCapabilities))]
/// Owned projection of the same limits used for resource admission.
struct Capabilities {
    /// Immutable snapshot of native color format queries.
    sampled_formats: SampledFormats,
    /// Snapshot only. No back-reference to the physical GPU or execution state.
    limits: GpuLimits,
}

/// Project on request so users that never inspect capabilities pay no COM allocation.
pub(super) fn export(limits: GpuLimits, sampled_formats: SampledFormats) -> Result<ComArc<IGpuCapabilitiesAbi>, NcStatus> {
    ComArc::try_new(Capabilities { limits, sampled_formats })
}

impl IGpuCapabilities for Capabilities {
    fn limits(&self) -> ComResult<GpuLimits, NcStatus> {
        ComResult::Ok(self.limits)
    }

    fn feature(&self, feature: GpuFeature) -> ComResult<GpuSupport, NcStatus> {
        if cfg!(feature = "extended-rendering")
            && matches!(
                feature,
                GpuFeature::BufferMapping | GpuFeature::BufferCopy | GpuFeature::PrimitiveRestart | GpuFeature::SamplerArray | GpuFeature::TextureSwizzle
            )
        {
            return ComResult::Ok(GpuSupport::Emulated);
        }
        if cfg!(feature = "extended-rendering") && feature == GpuFeature::PointSize && self.limits.max_point_size > 1.0 {
            return ComResult::Ok(GpuSupport::Native);
        }
        if crate::gpu::pipeline::REVERSED_DEPTH && feature == GpuFeature::ReversedDepthRange {
            return ComResult::Ok(GpuSupport::Native);
        }
        if cfg!(feature = "extended-rendering") && feature == GpuFeature::Divisor {
            return ComResult::Ok(if crate::gpu::vertex::DIRECT_INSTANCE {
                GpuSupport::Native
            } else {
                GpuSupport::Emulated
            });
        }
        if cfg!(feature = "extended-rendering")
            && matches!(
                feature,
                GpuFeature::Fence | GpuFeature::Discard | GpuFeature::FragmentDepth | GpuFeature::DepthRange | GpuFeature::DepthBias
            )
        {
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

    fn buffer_support(&self, desc: GpuBufferDesc) -> ComResult<GpuSupport, NcStatus> {
        ComResult::from_fn(|| {
            desc.checked_len()?;
            if desc.byte_len > self.limits.max_buffer_bytes || desc.usage.contains(GpuBufferUsage::TRANSFORM_FEEDBACK) {
                return Ok(GpuSupport::Unsupported);
            }
            // Copies use the charged staging path in both directions.
            // The least direct requested use determines the result.
            if !cfg!(feature = "extended-rendering") && desc.update == GpuBufferUpdate::Device {
                return Ok(GpuSupport::Unsupported);
            }
            if cfg!(feature = "extended-rendering") && (desc.update == GpuBufferUpdate::Device || desc.usage.contains(GpuBufferUsage::COPY_SRC)) {
                return Ok(GpuSupport::Emulated);
            }
            Ok(GpuSupport::Native)
        })
    }

    fn texture_support(&self, desc: GpuTextureDesc, samples: u32) -> ComResult<GpuSupport, NcStatus> {
        if samples == 0 {
            return ComResult::Err(NC_E_INVALID_ARG);
        }
        let supplied = desc.update == GpuBufferUpdate::Static;
        match crate::gpu::resource::texture_bytes(desc, supplied) {
            Ok(bytes)
                if self.sampled_formats.supports(desc)
                    && samples == 1
                    && bytes as u64 <= self.limits.max_texture_bytes
                    && desc.width.max(desc.height) <= self.limits.max_2d =>
            {
                ComResult::Ok(crate::gpu::resource::sampled_support(desc.format))
            }
            Ok(_) | Err(RENDER_E_UNSUPPORTED) => ComResult::Ok(GpuSupport::Unsupported),
            Err(e) => ComResult::Err(e),
        }
    }

    fn format(&self, format: GpuTextureFormat, dimension: GpuTextureDimension, samples: u32) -> ComResult<GpuFormatSupport, NcStatus> {
        if format.0 > GpuTextureFormat::Stencil8.0 || dimension.0 > GpuTextureDimension::D2Array.0 {
            return ComResult::Err(neocogi_com_sdk::NC_E_INVALID_TAG);
        }
        if samples == 0 {
            return ComResult::Err(NC_E_INVALID_ARG);
        }
        let no = GpuSupport::Unsupported;
        let sampled = if crate::gpu::resource::sampled_format(format, dimension, samples) && self.sampled_formats.bounds(format).is_some() {
            crate::gpu::resource::sampled_support(format)
        } else {
            no
        };
        ComResult::Ok(GpuFormatSupport {
            color_bytes_per_sample: 0,
            color_alignment: 1,
            sampled,
            linear_filter: if cfg!(feature = "extended-rendering") && !format.info().is_ok_and(|i| i.filterable) {
                no
            } else {
                sampled
            },
            attachment: no,
            blend: no,
            mip_generation: no,
            comparison: no,
            copy_src: no,
            copy_dst: no,
            readback: no,
        })
    }
}
