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
        feedback_buffers: 0,
        feedback_components: 0,
        feedback_separate_components: 0,
        fragment_input_components: 64,
        textures_per_stage: bindings.textures,
        uniform_blocks_per_stage: bindings.uniforms,
        total_bindings: 2 * bindings.total(),
        uniform_bytes: 16 * 1024,
        uniform_alignment: 256,
        // A 1-pixel high RGBA8 image must still fit the allocation policy.
        max_2d: max_2d.min((MAX_IMAGE_BYTES / 4) as u32),
        max_cube: 0,
        max_3d: 0,
        max_layers: 0,
        min_line_width: 1.,
        max_line_width: 1.,
        min_point_size: 1.0,
        max_point_size: 1.0,
        max_lod_bias: if cfg!(feature = "extended-rendering") { 2.0 } else { 0.0 },
        min_texel_offset: if cfg!(feature = "extended-rendering") { TextureOp::MIN_OFFSET } else { 0 },
        max_texel_offset: if cfg!(feature = "extended-rendering") { TextureOp::MAX_OFFSET } else { 0 },
        max_render_width: if cfg!(feature = "extended-rendering") { max_2d } else { 0 },
        max_render_height: if cfg!(feature = "extended-rendering") { max_2d } else { 0 },
        max_color_targets: if cfg!(feature = "extended-rendering") { 4 } else { 1 },
        max_color_attachment_bytes_per_sample: 0,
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

/// Check logical device ceilings after validating the complete descriptor.
/// Array depth counts layers. All three spatial axes shrink in a volume.
pub(super) fn check_texture_extent(limits: &GpuLimits, desc: GpuTextureDesc) -> Result<(), NcStatus> {
    use GpuTextureDimension as D;
    let side = desc.width.max(desc.height);
    let valid = match desc.dimension {
        D::D2 => side <= limits.max_2d,
        D::D2Array => side <= limits.max_2d && desc.depth_or_layers <= limits.max_layers,
        D::D3 => side.max(desc.depth_or_layers) <= limits.max_3d,
        D::Cube => side <= limits.max_cube,
        _ => false,
    };
    valid.then_some(()).ok_or(NC_E_OUT_OF_RANGE)
}

/// One format has an independent physical shape for each target.
#[cfg(feature = "extended-rendering")]
type FormatLimits = [Option<[u32; 4]>; GpuTextureDimension::D2Array.0 as usize + 1];

/// Frozen dimensions for sampled color images. The rows contain no
/// dispatch or device references. Only the extended profile allocates the
/// table, shared by the device and any detached capability reports.
#[derive(Clone)]
pub(super) struct SampledFormats {
    /// Whether the adapter can exclude false positives.
    #[cfg(feature = "extended-rendering")]
    exact_occlusion: bool,
    /// Fixed coverage is independent of alpha-to-coverage and resolve.
    #[cfg(feature = "extended-rendering")]
    sample_coverage: bool,
    /// The exact usages of a renderable image can be stricter than sampling.
    #[cfg(feature = "extended-rendering")]
    attachments: Rc<[Option<crate::gpu::native::AttachmentLimits>; GpuTextureFormat::Stencil8.0 as usize + 1]>,
    /// A device restriction on allocated level zero, separate from
    /// the logical rules for partial blocks at lower mips.
    #[cfg(feature = "extended-rendering")]
    block_aligned: bool,
    /// wgpu GL infers the target from the physical base dimensions.
    #[cfg(feature = "extended-rendering")]
    inferred_array: bool,
    /// Exact storage and upload probes per encoding and dimension. Each
    /// result bounds width, height, slice count and mip count separately.
    #[cfg(feature = "extended-rendering")]
    rows: Rc<[FormatLimits; GpuTextureFormat::Stencil8.0 as usize + 1]>,
}

impl SampledFormats {
    /// Probe before exporting a device. This never calls application code.
    pub(super) fn probe<B: NativeResources>(_core: &B::Core) -> Self {
        #[cfg(feature = "extended-rendering")]
        let inferred = B::inferred_array_target(_core);
        #[cfg(not(feature = "extended-rendering"))]
        let inferred = false;
        Self::collect(
            B::BLOCK_ALIGNED_TEXTURES,
            inferred,
            |format, dimension| B::sampled_limits(_core, format, dimension),
            #[cfg(feature = "extended-rendering")]
            |format| B::attachment_limits(_core, format),
            #[cfg(feature = "extended-rendering")]
            B::sample_coverage(_core),
            #[cfg(feature = "extended-rendering")]
            B::exact_occlusion(_core),
        )
    }

    /// Keep test probes on the same logical admission path as real hardware.
    #[cfg(test)]
    pub(super) fn new(block_aligned: bool, inferred_array: bool, query: impl Fn(GpuTextureFormat, GpuTextureDimension) -> Option<[u32; 4]>) -> Self {
        Self::collect(
            block_aligned,
            inferred_array,
            query,
            #[cfg(feature = "extended-rendering")]
            |format| crate::gpu::native::AttachmentLimits::new(format, [u32::MAX; 2]),
            #[cfg(feature = "extended-rendering")]
            true,
            #[cfg(feature = "extended-rendering")]
            true,
        )
    }

    /// Build the sampling and framebuffer tables once while the native device is current.
    fn collect(
        _block_aligned: bool,
        _inferred_array: bool,
        _query: impl Fn(GpuTextureFormat, GpuTextureDimension) -> Option<[u32; 4]>,
        #[cfg(feature = "extended-rendering")] color: impl Fn(GpuTextureFormat) -> Option<crate::gpu::native::AttachmentLimits>,
        #[cfg(feature = "extended-rendering")] sample_coverage: bool,
        #[cfg(feature = "extended-rendering")] exact_occlusion: bool,
    ) -> Self {
        Self {
            #[cfg(feature = "extended-rendering")]
            sample_coverage,
            #[cfg(feature = "extended-rendering")]
            exact_occlusion,
            #[cfg(feature = "extended-rendering")]
            attachments: Rc::new(std::array::from_fn(|i| color(GpuTextureFormat(i as u8)))),
            #[cfg(feature = "extended-rendering")]
            block_aligned: _block_aligned,
            #[cfg(feature = "extended-rendering")]
            inferred_array: _inferred_array,
            #[cfg(feature = "extended-rendering")]
            rows: Rc::new(std::array::from_fn(|i| {
                let format = GpuTextureFormat(i as u8);
                std::array::from_fn(|d| {
                    let dimension = GpuTextureDimension(d as u8);
                    if !crate::gpu::resource::sampled_format(format, dimension, 1) {
                        return None;
                    }
                    _query(crate::gpu::resource::physical_format(format), dimension)
                        .filter(|limits| !limits.contains(&0) && (dimension != GpuTextureDimension::Cube || limits[2] >= 6))
                })
            })),
        }
    }

    /// Each supported selection must satisfy the native extent and the
    /// aggregate byte cap. Skip holes without incurring padding.
    #[cfg(feature = "extended-rendering")]
    pub(super) fn validate_colors(&self, info: &GpuTargetInfo, limits: &GpuLimits) -> Result<(), NcStatus> {
        let mut bytes = 0u32;
        for slot in info.colors {
            if let neocogi_com_sdk::ComOption::Some(GpuTargetFormat::Texture(format)) = slot {
                let color = self.attachment(format).ok_or(RENDER_E_UNSUPPORTED)?;
                bytes = bytes
                    .checked_next_multiple_of(color.alignment)
                    .and_then(|n| n.checked_add(color.bytes))
                    .ok_or(RENDER_E_UNSUPPORTED)?;
            }
        }
        let limit = limits.max_color_attachment_bytes_per_sample;
        if limit != 0 && bytes > limit {
            return Err(RENDER_E_UNSUPPORTED);
        }
        Ok(())
    }

    /// Every selected plane renders as an ordinary D2 image. Multi-plane
    /// storage also needs the complete logical shape for texture exports.
    #[cfg(feature = "extended-rendering")]
    pub(super) fn validate_attachment(&self, desc: GpuAttachmentDesc, limits: &GpuLimits) -> Result<GpuSupport, NcStatus> {
        let texture = desc.texture;
        crate::gpu::resource::attachment::validate(desc, limits, self.attachment(texture.format))?;
        let layered = texture.dimension != GpuTextureDimension::D2 || texture.mip_count != 1;
        let class = texture.format.info()?.class;
        if matches!(class, GpuTextureClass::Depth | GpuTextureClass::DepthStencil | GpuTextureClass::Stencil) {
            if layered || texture.usage.contains(GpuTextureUsage::COPY_SRC) || (texture.usage.contains(GpuTextureUsage::SAMPLED) && !self.supports(texture)) {
                return Err(RENDER_E_UNSUPPORTED);
            }
            return Ok(if class == GpuTextureClass::Stencil {
                GpuSupport::Emulated
            } else {
                GpuSupport::Native
            });
        }
        if layered
            && (check_texture_extent(limits, texture).is_err()
                || !self.supports(texture)
                || !crate::gpu::resource::sampled_format(texture.format, texture.dimension, 1))
        {
            return Err(RENDER_E_UNSUPPORTED);
        }
        Ok(if layered || texture.usage.contains(GpuTextureUsage::COPY_SRC) {
            GpuSupport::Emulated
        } else {
            GpuSupport::Native
        })
    }

    /// A failed probe and an unrecognized tag never name a renderable format.
    #[cfg(feature = "extended-rendering")]
    pub(super) fn attachment(&self, format: GpuTextureFormat) -> Option<crate::gpu::native::AttachmentLimits> {
        self.attachments.get(format.0 as usize).copied().flatten()
    }

    /// Require at least one multisample color format before exposing resolve.
    #[cfg(feature = "extended-rendering")]
    pub(super) fn max_samples(&self) -> u32 {
        if self.attachments.iter().flatten().any(|c| c.blend && !c.multisample_extent.contains(&0)) {
            4
        } else {
            1
        }
    }

    /// All callers perform structural and logical format checks first.
    pub(super) fn supports(&self, desc: GpuTextureDesc) -> bool {
        #[cfg(feature = "extended-rendering")]
        {
            if self.block_aligned && crate::gpu::resource::partial_blocks(desc) {
                return false;
            }
            if self.inferred_array && desc.dimension == GpuTextureDimension::D2Array {
                // wgpu-hal GL allocates a plain 2D target for one layer and
                // cube storage for square multiples of six. A strict interval
                // may start at any level, so include later square mip bases.
                if desc.depth_or_layers == 1 || (desc.depth_or_layers.is_multiple_of(6) && desc.level_extent(desc.mip_count - 1).is_ok_and(|[w, h, _]| w == h))
                {
                    return false;
                }
            }
            self.bounds(desc.format, desc.dimension)
                .is_some_and(|[w, h, z, n]| desc.width <= w && desc.height <= h && desc.depth_or_layers <= z && desc.mip_count <= n)
        }
        #[cfg(not(feature = "extended-rendering"))]
        {
            self.bounds(desc.format, desc.dimension).is_some()
        }
    }

    /// A compact device opens only under the baseline RGBA8 contract.
    fn bounds(&self, format: GpuTextureFormat, dimension: GpuTextureDimension) -> Option<[u32; 4]> {
        #[cfg(feature = "extended-rendering")]
        {
            self.rows.get(usize::from(format.0))?.get(usize::from(dimension.0)).copied().flatten()
        }
        #[cfg(not(feature = "extended-rendering"))]
        {
            crate::gpu::resource::sampled_format(format, dimension, 1).then_some([u32::MAX; 4])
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
        // Vulkan samples through the view's native component mapping.
        // Text backends apply the same selection in the shader.
        if cfg!(feature = "extended-rendering") && feature == GpuFeature::TextureSwizzle {
            return ComResult::Ok(if cfg!(feature = "vulkan") { GpuSupport::Native } else { GpuSupport::Emulated });
        }
        if cfg!(feature = "extended-rendering")
            && matches!(
                feature,
                GpuFeature::BufferMapping | GpuFeature::BufferCopy | GpuFeature::TextureCopy | GpuFeature::PrimitiveRestart | GpuFeature::SamplerArray
            )
        {
            return ComResult::Ok(GpuSupport::Emulated);
        }
        if cfg!(all(feature = "extended-rendering", not(feature = "wgpu"))) && feature == GpuFeature::IntegerTextureSampling {
            return ComResult::Ok(GpuSupport::Native);
        }
        #[cfg(feature = "extended-rendering")]
        if feature == GpuFeature::Blit && self.limits.max_render_width > 0 && self.limits.max_render_height > 0 {
            return ComResult::Ok(GpuSupport::Emulated);
        }
        if cfg!(feature = "extended-rendering") && feature == GpuFeature::PixelReadback && self.limits.max_render_width > 0 && self.limits.max_render_height > 0
        {
            return ComResult::Ok(GpuSupport::Native);
        }
        #[cfg(feature = "extended-rendering")]
        if self.limits.max_samples > 1 {
            match feature {
                GpuFeature::Resolve => return ComResult::Ok(GpuSupport::Emulated),
                GpuFeature::Coverage if self.sampled_formats.sample_coverage => return ComResult::Ok(GpuSupport::Native),
                GpuFeature::AlphaToCoverage => return ComResult::Ok(GpuSupport::Native),
                _ => {}
            }
        }
        #[cfg(feature = "extended-rendering")]
        match feature {
            GpuFeature::TransformFeedback if self.limits.feedback_buffers != 0 => return ComResult::Ok(GpuSupport::Native),
            GpuFeature::Occlusion if self.sampled_formats.exact_occlusion => return ComResult::Ok(GpuSupport::Native),
            GpuFeature::ConservativeOcclusion => return ComResult::Ok(GpuSupport::Native),
            GpuFeature::PrimitiveQuery => return ComResult::Ok(GpuSupport::Emulated),
            _ => {}
        }
        if cfg!(feature = "extended-rendering") && feature == GpuFeature::RasterizerDiscard {
            return ComResult::Ok(if cfg!(feature = "wgpu") { GpuSupport::Emulated } else { GpuSupport::Native });
        }
        #[cfg(feature = "extended-rendering")]
        if (feature == GpuFeature::SeparateStencil
            || (crate::gpu::pipeline::SEPARATE_STENCIL_VALUES && feature == GpuFeature::SeparateStencilReferenceAndMasks))
            && [
                GpuTextureFormat::Stencil8,
                GpuTextureFormat::Depth24Stencil8,
                GpuTextureFormat::Depth32FloatStencil8,
            ]
            .into_iter()
            .any(|format| self.sampled_formats.attachment(format).is_some())
        {
            return ComResult::Ok(GpuSupport::Native);
        }
        if cfg!(feature = "extended-rendering") && feature == GpuFeature::MixedAttachmentBlend && self.limits.max_color_targets > 1 {
            return ComResult::Ok(GpuSupport::Native);
        }
        if cfg!(feature = "extended-rendering") && feature == GpuFeature::LineWidth && self.limits.max_line_width > 1.0 {
            return ComResult::Ok(GpuSupport::Native);
        }
        if crate::gpu::pipeline::DITHER && feature == GpuFeature::Dither {
            return ComResult::Ok(GpuSupport::Native);
        }
        if cfg!(feature = "extended-rendering") && feature == GpuFeature::PointSize && self.limits.max_point_size > 1.0 {
            return ComResult::Ok(GpuSupport::Native);
        }
        if crate::gpu::pipeline::MIXED_CONSTANT_RGB && feature == GpuFeature::MixedConstantRgbFactors {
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
                GpuFeature::Fence
                    | GpuFeature::BlendConstant
                    | GpuFeature::Discard
                    | GpuFeature::FragmentDepth
                    | GpuFeature::DepthRange
                    | GpuFeature::DepthBias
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
            if desc.byte_len > self.limits.max_buffer_bytes || (self.limits.feedback_buffers == 0 && desc.usage.contains(GpuBufferUsage::TRANSFORM_FEEDBACK)) {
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
        #[cfg(feature = "extended-rendering")]
        if desc.usage.contains(GpuTextureUsage::RENDER_ATTACHMENT) {
            return match self
                .sampled_formats
                .validate_attachment(GpuAttachmentDesc { texture: desc, samples }, &self.limits)
            {
                Ok(support) => ComResult::Ok(support),
                Err(RENDER_E_UNSUPPORTED) => ComResult::Ok(GpuSupport::Unsupported),
                Err(err) => ComResult::Err(err),
            };
        }
        let supplied = desc.update == GpuBufferUpdate::Static;
        match crate::gpu::resource::texture_bytes(desc, supplied) {
            Ok(bytes)
                if self.sampled_formats.supports(desc)
                    && samples == 1
                    && bytes as u64 <= self.limits.max_texture_bytes
                    && check_texture_extent(&self.limits, desc).is_ok() =>
            {
                ComResult::Ok(if desc.usage == GpuTextureUsage::SAMPLED {
                    crate::gpu::resource::sampled_support(desc.format)
                } else {
                    GpuSupport::Emulated
                })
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
        let sampled = if crate::gpu::resource::sampled_format(format, dimension, samples) && self.sampled_formats.bounds(format, dimension).is_some() {
            crate::gpu::resource::sampled_support(format)
        } else {
            no
        };
        let copy = if cfg!(feature = "extended-rendering") && sampled != no {
            GpuSupport::Emulated
        } else {
            no
        };
        #[cfg(feature = "extended-rendering")]
        let mip = if crate::gpu::resource::mip::supported(format) { copy } else { no };
        #[cfg(not(feature = "extended-rendering"))]
        let mip = no;
        #[cfg(not(feature = "extended-rendering"))]
        let attachment = no;
        #[cfg(feature = "extended-rendering")]
        let attachment = if self.limits.max_render_width > 0
            && self.limits.max_render_height > 0
            && self.sampled_formats.attachment(format).is_some_and(|c| {
                samples == 1 || (samples == 4 && self.limits.max_samples >= 4 && dimension == GpuTextureDimension::D2 && !c.multisample_extent.contains(&0))
            }) {
            if !format.info().is_ok_and(|i| i.color_renderable) {
                match (dimension, format) {
                    (GpuTextureDimension::D2, GpuTextureFormat::Stencil8) => GpuSupport::Emulated,
                    (GpuTextureDimension::D2, _) => GpuSupport::Native,
                    _ => no,
                }
            } else if dimension == GpuTextureDimension::D2 {
                GpuSupport::Native
            } else {
                copy
            }
        } else {
            no
        };
        #[cfg(feature = "extended-rendering")]
        let (color_bytes_per_sample, color_alignment, blend) = self
            .sampled_formats
            .attachment(format)
            .filter(|_| attachment != no)
            .map_or((0, 1, no), |v| (v.bytes, v.alignment, if v.blend { attachment } else { no }));
        #[cfg(not(feature = "extended-rendering"))]
        let (color_bytes_per_sample, color_alignment, blend) = (0, 1, no);
        let blit = if attachment != no && format.info().is_ok_and(|i| i.color_renderable) {
            GpuSupport::Emulated
        } else {
            attachment
        };
        ComResult::Ok(GpuFormatSupport {
            color_bytes_per_sample,
            color_alignment,
            sampled,
            linear_filter: if cfg!(feature = "extended-rendering") && !format.info().is_ok_and(|i| i.filterable) {
                no
            } else {
                sampled
            },
            attachment,
            blend,
            blit_src: if samples > 1 && !format.info().is_ok_and(|i| i.color_renderable) {
                no
            } else {
                blit
            },
            blit_dst: if samples == 1 { blit } else { no },
            mip_generation: mip,
            comparison: if cfg!(feature = "extended-rendering")
                && format
                    .info()
                    .is_ok_and(|i| matches!(i.class, GpuTextureClass::Depth | GpuTextureClass::DepthStencil))
            {
                sampled
            } else {
                no
            },
            copy_src: copy,
            copy_dst: copy,
            readback: copy,
        })
    }
}

/// Verify physical cost independently of native adapters. An inner hole
/// consumes no bytes. Alignment applies only before occupied locations.
#[cfg(all(test, feature = "extended-rendering"))]
#[test]
fn aggregate_color_cost_preserves_order_and_checks_alignment_and_overflow() {
    use GpuTextureFormat as F;
    use neocogi_com_sdk::ComOption;
    let mut formats = SampledFormats::new(false, false, |_, _| Some([16, 16, 1, 1]));
    let rows = Rc::get_mut(&mut formats.attachments).unwrap();
    for (format, bytes, alignment) in [(F::R8Unorm, 1, 1), (F::Rgba32Uint, 16, 4)] {
        let color = rows[format.0 as usize].as_mut().unwrap();
        color.bytes = bytes;
        color.alignment = alignment;
    }
    let slot = |format| ComOption::Some(GpuTargetFormat::Texture(format));
    let mut info = crate::gpu::resource::attachment::color_info(Size { width: 2, height: 2 });
    info.colors = [slot(F::R8Unorm), ComOption::None, slot(F::Rgba32Uint), ComOption::None];
    let mut limits = limits(16);
    limits.max_color_attachment_bytes_per_sample = 19;
    assert_eq!(formats.validate_colors(&info, &limits), Err(RENDER_E_UNSUPPORTED));
    limits.max_color_attachment_bytes_per_sample = 20;
    formats.validate_colors(&info, &limits).unwrap();
    info.colors.swap(0, 2);
    limits.max_color_attachment_bytes_per_sample = 17;
    formats.validate_colors(&info, &limits).unwrap();
    info.colors[1] = slot(F::Rgba32Uint);
    info.colors[2] = slot(F::Rgba32Uint);
    limits.max_color_attachment_bytes_per_sample = 32;
    assert_eq!(formats.validate_colors(&info, &limits), Err(RENDER_E_UNSUPPORTED));
    limits.max_color_attachment_bytes_per_sample = 0;
    formats.validate_colors(&info, &limits).unwrap();
    Rc::get_mut(&mut formats.attachments).unwrap()[F::Rgba32Uint.0 as usize].as_mut().unwrap().bytes = u32::MAX;
    assert_eq!(formats.validate_colors(&info, &limits), Err(RENDER_E_UNSUPPORTED));
}
