//! Native WGPU realization of the shared immutable command vocabulary.
//! No drawing callbacks or COM owners enter a render pass or completion collection.
use crate::gpu::{command::IndexFormat, resource::LinearRole};
use crate::gpu::{abi::*, command::DrawRange, budget::PendingCharge, resource::BackingCharge, native::NativeResources, scope::physical_rect};
use std::{
    collections::HashMap,
    num::NonZeroU64,
    rc::Rc,
    ops::Deref,
    sync::{
        mpsc::{self, Sender, Receiver, SendError},
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use super::{Core, Image, ImageAllocation};
mod creation;
#[cfg(test)]
pub(crate) use creation::CreationProbe;
/// The DX12 backend of wgpu-hal 30 converts all four clear values to f32
/// for ClearRenderTargetView. It cannot preserve a 32-bit integer ID.
/// wgpu GL reads back using the texture's external upload pair. On ES
/// contexts a reduced channel count or narrow integer read depends on
/// implementation-specific support. Only admit portable RGBA reads.
/// This restricts framebuffer attachment only. Texture loads remain exact.
fn exact_color_io(backend: wgpu::Backend, format: wgpu::TextureFormat) -> bool {
    use wgpu::TextureFormat as F;
    match backend {
        wgpu::Backend::Dx12 => !matches!(format, F::R32Uint | F::R32Sint | F::Rg32Uint | F::Rg32Sint | F::Rgba32Uint | F::Rgba32Sint),
        wgpu::Backend::Gl => matches!(format, F::Rgba8Unorm | F::Rgba8UnormSrgb | F::Rgba32Uint | F::Rgba32Sint),
        _ => true,
    }
}

/// Check the backend restriction independently of the installed adapter.
#[cfg(test)]
#[test]
fn integer_attachments_require_exact_clears() {
    use wgpu::{Backend as B, TextureFormat as F};
    for format in [F::R32Uint, F::R32Sint, F::Rg32Uint, F::Rg32Sint, F::Rgba32Uint, F::Rgba32Sint] {
        assert!(!exact_color_io(B::Dx12, format));
        for backend in [B::Vulkan, B::Metal] {
            assert!(exact_color_io(backend, format));
        }
    }
    for format in [F::Rgba8Unorm, F::Rgba8UnormSrgb, F::Rgba32Uint, F::Rgba32Sint] {
        assert!(exact_color_io(B::Gl, format));
    }
    for format in [F::R8Uint, F::Rg32Uint, F::R32Sint, F::Rgba16Sint, F::Rgb10a2Uint] {
        assert!(!exact_color_io(B::Gl, format));
    }
    for format in [F::Rgba8Unorm, F::R16Sint, F::Rg16Uint, F::Rgba16Sint, F::Rgb10a2Uint] {
        assert!(exact_color_io(B::Dx12, format));
    }
}

/// Exact native storage for a canonical color payload.
fn sampled_format(format: GpuTextureFormat) -> Option<wgpu::TextureFormat> {
    Some(match format {
        GpuTextureFormat::Rgba8Unorm => wgpu::TextureFormat::Rgba8Unorm,
        GpuTextureFormat::Rgba8Srgb => wgpu::TextureFormat::Rgba8UnormSrgb,
        GpuTextureFormat::EacR11Unorm => wgpu::TextureFormat::EacR11Unorm,
        GpuTextureFormat::EacR11Snorm => wgpu::TextureFormat::EacR11Snorm,
        GpuTextureFormat::EacRg11Unorm => wgpu::TextureFormat::EacRg11Unorm,
        GpuTextureFormat::EacRg11Snorm => wgpu::TextureFormat::EacRg11Snorm,
        GpuTextureFormat::Etc2Rgb8Unorm => wgpu::TextureFormat::Etc2Rgb8Unorm,
        GpuTextureFormat::Etc2Rgb8Srgb => wgpu::TextureFormat::Etc2Rgb8UnormSrgb,
        GpuTextureFormat::Etc2Rgb8A1Unorm => wgpu::TextureFormat::Etc2Rgb8A1Unorm,
        GpuTextureFormat::Etc2Rgb8A1Srgb => wgpu::TextureFormat::Etc2Rgb8A1UnormSrgb,
        GpuTextureFormat::Etc2Rgba8Unorm => wgpu::TextureFormat::Etc2Rgba8Unorm,
        GpuTextureFormat::Etc2Rgba8Srgb => wgpu::TextureFormat::Etc2Rgba8UnormSrgb,
        GpuTextureFormat::R8Sint => wgpu::TextureFormat::R8Sint,
        GpuTextureFormat::R8Uint => wgpu::TextureFormat::R8Uint,
        GpuTextureFormat::R16Sint => wgpu::TextureFormat::R16Sint,
        GpuTextureFormat::R16Uint => wgpu::TextureFormat::R16Uint,
        GpuTextureFormat::R32Sint => wgpu::TextureFormat::R32Sint,
        GpuTextureFormat::R32Uint => wgpu::TextureFormat::R32Uint,
        GpuTextureFormat::Rg8Sint => wgpu::TextureFormat::Rg8Sint,
        GpuTextureFormat::Rg8Uint => wgpu::TextureFormat::Rg8Uint,
        GpuTextureFormat::Rg16Sint => wgpu::TextureFormat::Rg16Sint,
        GpuTextureFormat::Rg16Uint => wgpu::TextureFormat::Rg16Uint,
        GpuTextureFormat::Rg32Sint => wgpu::TextureFormat::Rg32Sint,
        GpuTextureFormat::Rg32Uint => wgpu::TextureFormat::Rg32Uint,
        GpuTextureFormat::Rgba8Sint => wgpu::TextureFormat::Rgba8Sint,
        GpuTextureFormat::Rgba8Uint => wgpu::TextureFormat::Rgba8Uint,
        GpuTextureFormat::Rgba16Sint => wgpu::TextureFormat::Rgba16Sint,
        GpuTextureFormat::Rgba16Uint => wgpu::TextureFormat::Rgba16Uint,
        GpuTextureFormat::Rgba32Sint => wgpu::TextureFormat::Rgba32Sint,
        GpuTextureFormat::Rgba32Uint => wgpu::TextureFormat::Rgba32Uint,
        GpuTextureFormat::Rgb10A2Uint => wgpu::TextureFormat::Rgb10a2Uint,
        GpuTextureFormat::Depth16Unorm => wgpu::TextureFormat::Depth16Unorm,
        GpuTextureFormat::R8Unorm => wgpu::TextureFormat::R8Unorm,
        GpuTextureFormat::Rg8Unorm => wgpu::TextureFormat::Rg8Unorm,
        GpuTextureFormat::R8Snorm => wgpu::TextureFormat::R8Snorm,
        GpuTextureFormat::Rg8Snorm => wgpu::TextureFormat::Rg8Snorm,
        GpuTextureFormat::Rgba8Snorm => wgpu::TextureFormat::Rgba8Snorm,
        GpuTextureFormat::R16Float => wgpu::TextureFormat::R16Float,
        GpuTextureFormat::Rg16Float => wgpu::TextureFormat::Rg16Float,
        GpuTextureFormat::Rgba16Float => wgpu::TextureFormat::Rgba16Float,
        GpuTextureFormat::R32Float => wgpu::TextureFormat::R32Float,
        GpuTextureFormat::Rg32Float => wgpu::TextureFormat::Rg32Float,
        GpuTextureFormat::Rgba32Float => wgpu::TextureFormat::Rgba32Float,
        GpuTextureFormat::Rgb10A2Unorm => wgpu::TextureFormat::Rgb10a2Unorm,
        GpuTextureFormat::R11G11B10Float => wgpu::TextureFormat::Rg11b10Ufloat,
        GpuTextureFormat::Rgb9E5Float => wgpu::TextureFormat::Rgb9e5Ufloat,
        _ => return None,
    })
}

type Block = crate::gpu::record::Block<Backend>;
type Command = crate::gpu::command::Command<Backend>;
type Draw<'a> = crate::gpu::command::DrawRef<'a, Backend>;
type BufferVersion = crate::gpu::resource::BufferVersion<Backend>;
type TextureVersion = crate::gpu::resource::TextureVersion<Backend>;
type SamplerVersion = crate::gpu::resource::SamplerVersion<Backend>;
type PipelineVersion = crate::gpu::resource::PipelineVersion<Backend>;
/// Statically selected native WGPU resource family, never an erased payload or COM extension.
pub struct Backend;
/// Exclusive native construction capability, not publicly constructible from a resource owner.
pub struct Preparation<'a> {
    /// Exclusive existing driver; native construction never borrows a foreign capability.
    executor: &'a mut Executor,
}
/// Physical pass compatibility, including holes in the fragment interface.
#[derive(Clone, Copy, Eq, PartialEq, Hash)]
pub(super) struct Signature {
    /// Native pass compatibility includes the sample count.
    pub(super) samples: u32,
    /// Physical format at each output location, including inactive slots.
    pub(super) colors: [Option<wgpu::TextureFormat>; 4],
    /// Exact depth format selects compatible user and regional clear pipelines.
    pub(super) depth: Option<wgpu::TextureFormat>,
}
impl Signature {
    /// A normal window or convenience image has one attachment.
    pub(super) fn single(format: wgpu::TextureFormat, depth: bool) -> Self {
        Self {
            samples: 1,
            colors: [Some(format), None, None, None],
            depth: depth.then_some(super::DEPTH_FORMAT),
        }
    }
    /// A target with no corresponding output must have an empty write mask.
    /// Retain its format for render-pass compatibility, even for a clear.
    fn targets(self, outputs: u8, writes: wgpu::ColorWrites, blend: Option<wgpu::BlendState>) -> Vec<Option<wgpu::ColorTargetState>> {
        let span = self.colors.iter().rposition(Option::is_some).map_or(0, |i| i + 1);
        self.colors[..span]
            .iter()
            .enumerate()
            .map(|(i, &color)| {
                let format = color?;
                let active = outputs & (1 << i) != 0;
                let integer = matches!(
                    format.sample_type(None, None),
                    Some(wgpu::TextureSampleType::Uint | wgpu::TextureSampleType::Sint)
                );
                Some(wgpu::ColorTargetState {
                    format,
                    blend: if active && !integer { blend } else { None },
                    write_mask: if active { writes } else { wgpu::ColorWrites::empty() },
                })
            })
            .collect()
    }
}

/// Source-owned variants share immutable shader, vertex, depth and
/// raster state. Only target compatibility and the resolved texture
/// layout can change across draws with the same logical pipeline.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct PipelineKey {
    /// Layout against which replay is legal.
    signature: Signature,
    /// One bit per paired binding requiring nonfiltering access. A
    /// texture revision or a change to another filterable format does
    /// not require a different physical layout.
    nonfiltering: u32,
}
impl PipelineKey {
    /// Stage-separated logical slots have already been checked at draw.
    fn bit(stage: GpuShaderStage, slot: u32) -> u32 {
        1u32 << (slot + if stage == GpuShaderStage::Vertex { 0 } else { 16 })
    }
    /// Resolve actual image formats before probing the pipeline cache.
    fn new(signature: Signature, _draw: &Draw<'_>) -> Self {
        let nonfiltering = _draw.textures.iter().fold(0, |mask, pair| {
            if pair.texture.desc().format.info().expect("admitted format").filterable {
                mask
            } else {
                mask | Self::bit(pair.stage, pair.slot)
            }
        });
        Self { signature, nonfiltering }
    }
    /// Select both halves of the layout from the same bit.
    fn filterable(&self, _stage: GpuShaderStage, _slot: u32) -> bool {
        self.nonfiltering & Self::bit(_stage, _slot) == 0
    }
}

/// A cube and an array both use 2D storage. The view type must agree
/// exactly with the pipeline, including for arrays with only one layer.
fn view_dimension(dimension: GpuTextureDimension) -> wgpu::TextureViewDimension {
    use wgpu::TextureViewDimension as V;
    match dimension {
        GpuTextureDimension::D3 => V::D3,
        GpuTextureDimension::Cube => V::Cube,
        GpuTextureDimension::D2Array => V::D2Array,
        _ => V::D2,
    }
}

impl NativeResources for Backend {
    fn color_targets(core: &Self::Core) -> u32 {
        let limits = core.device.limits();
        // wgpu-hal 30 GLES attaches by location but compacts the list
        // before applying clear values and color masks. Do not advertise
        // locations whose contents could be silently redirected.
        if core.independent_blend && core.device.adapter_info().backend != wgpu::Backend::Gl {
            limits.max_color_attachments
        } else {
            1
        }
    }
    fn color_byte_limit(core: &Self::Core) -> u32 {
        core.device.limits().max_color_attachment_bytes_per_sample
    }
    fn exact_occlusion(core: &Self::Core) -> bool {
        // wgpu-hal's GL query set uses ANY_SAMPLES_PASSED_CONSERVATIVE.
        core.device.adapter_info().backend != wgpu::Backend::Gl
    }
    fn sample_coverage(core: &Self::Core) -> bool {
        // In wgpu-hal 30 the GL and Metal implementations apply alpha
        // coverage but ignore MultisampleState.mask.
        matches!(core.device.adapter_info().backend, wgpu::Backend::Vulkan | wgpu::Backend::Dx12)
    }
    fn attachment_limits(core: &Self::Core, format: GpuTextureFormat) -> Option<crate::gpu::native::AttachmentLimits> {
        let mut limits = crate::gpu::native::AttachmentLimits::new(format, Self::render_extent(core))?;
        let native = attachment_format(format)?;
        let depth = native.is_depth_stencil_format();
        if native.has_stencil_aspect() {
            if !core.depth_copies || !core.device.features().contains(native.required_features()) {
                return None;
            }
        } else if depth {
            Self::sampled_limits(core, format, GpuTextureDimension::D2)?;
        } else if !exact_color_io(core.device.adapter_info().backend, native) {
            return None;
        }
        let features = native.guaranteed_format_features(core.device.features());
        let usage =
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::RENDER_ATTACHMENT;
        if !features.allowed_usages.contains(usage) || (limits.blend && !features.flags.contains(wgpu::TextureFormatFeatureFlags::BLENDABLE)) {
            return None;
        }
        use wgpu::TextureFormatFeatureFlags as Flags;
        if features.flags.contains(Flags::MULTISAMPLE_X4) && (depth || (limits.blend && features.flags.contains(Flags::MULTISAMPLE_RESOLVE))) {
            limits.multisample_extent = limits.extent;
        }
        if depth {
            return Some(limits);
        }
        limits.bytes = native.target_pixel_byte_cost()?;
        limits.alignment = native.target_component_alignment()?;
        Some(limits)
    }
    fn render_extent(core: &Self::Core) -> [u32; 2] {
        [core.device.limits().max_texture_dimension_2d; 2]
    }
    fn texture_limits(core: &Self::Core) -> [u32; 3] {
        let limits = core.device.limits();
        [
            limits.max_texture_dimension_2d,
            limits.max_texture_dimension_3d,
            limits.max_texture_array_layers,
        ]
    }
    fn inferred_array_target(core: &Self::Core) -> bool {
        core.device.adapter_info().backend == wgpu::Backend::Gl
    }
    const BLOCK_ALIGNED_TEXTURES: bool = true;
    fn sampled_limits(core: &Self::Core, format: GpuTextureFormat, dimension: GpuTextureDimension) -> Option<[u32; 4]> {
        // Use only guarantees enabled on the actual device. A stronger
        // adapter feature that was never requested cannot authorize a view.
        if format == GpuTextureFormat::Depth16Unorm && !core.depth_copies {
            return None;
        }
        let native = sampled_format(format)?;
        let enabled = core.device.features();
        if !enabled.contains(native.required_features()) {
            return None;
        }
        let capabilities = native.guaranteed_format_features(enabled);
        let usages = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC;
        if !capabilities.allowed_usages.contains(usages)
            || (format.info().ok()?.filterable && !capabilities.flags.contains(wgpu::TextureFormatFeatureFlags::FILTERABLE))
        {
            return None;
        }
        let [planar, spatial, layers] = Self::texture_limits(core);
        let (side, slices) = if dimension == GpuTextureDimension::D3 {
            (spatial, spatial)
        } else {
            (planar, layers)
        };
        Some([side, side, slices, side.checked_ilog2()? + 1])
    }

    fn binding_limits(core: &Self::Core) -> crate::render::shader::BindingLimits {
        core.bindings
    }
    fn interstage_components(core: &Self::Core) -> (u32, u32) {
        let n = core.device.limits().max_inter_stage_shader_variables.saturating_mul(4);
        (n, n)
    }
    fn first_provoking(core: &Self::Core) -> bool {
        core.first_provoking
    }
    fn shader_target(_core: &Self::Core) -> crate::render::shader::ShaderTarget {
        crate::render::shader::ShaderTarget::Wgsl
    }
    type Core = Core;
    type Buffer = Buffer;
    type Image = Image;
    type Sampler = Sampler;
    type Pipeline = Pipeline;
    type PipelineKey = PipelineKey;
    type Preparation<'a> = Preparation<'a>;
    fn storage_available(core: &Core) -> Result<(), String> {
        core.check()
    }
    fn core<'a>(preparation: &'a Preparation<'_>) -> &'a Rc<Core> {
        &preparation.executor.core
    }
    fn check(preparation: &mut Preparation<'_>) -> Result<(), String> {
        preparation.executor.core.check()
    }
    fn image_core(image: &Image) -> &Rc<Core> {
        &image.core
    }
    fn image_format(image: &Image) -> GpuTextureFormat {
        image.format
    }
    fn image_size(image: &Image) -> Size {
        image.size
    }
    fn buffer(source: &BufferVersion, preparation: &mut Preparation<'_>) -> Result<Rc<Buffer>, String> {
        let core = preparation.executor.core.clone();
        core.scoped(|| preparation.executor.buffer(source))
    }
    /// Fill an idle upload page once. Queue submission encodes the copy
    /// before any consumer, then remaps staging independently of the primary.
    fn update_buffer(source: &BufferVersion, native: &Rc<Buffer>, preparation: &mut Preparation<'_>) -> Result<(), String> {
        let executor = &mut preparation.executor;
        let core = executor.core.clone();
        core.scoped(|| executor.fill_buffer(native, source.bytes().as_slice(), source.dirty_range()))
    }
    /// Retains the original texture and receipt through the executor's next submission.
    fn update_image(source: &TextureVersion, native: &Rc<Image>, preparation: &mut Preparation<'_>) -> Result<(), String> {
        let (desc, bytes) = source.upload_pixels()?;
        let executor = &mut preparation.executor;
        executor.uploads.try_reserve(1).map_err(|error| error.to_string())?;
        executor.uploads.push(Upload::Image {
            _resource: native.clone(),
            _receipt: Some(source.receipt()),
        });
        executor
            .core
            .scoped(|| write_levels(&mut executor.upload_state, &executor.core.queue, &native._texture, desc, &bytes))
    }
    fn sampler(source: &SamplerVersion, preparation: &mut Preparation<'_>) -> Result<Rc<Sampler>, String> {
        let core = preparation.executor.core.clone();
        core.scoped(|| preparation.executor.sampler(source))
    }
    fn pipeline(source: &PipelineVersion, key: &Self::PipelineKey, preparation: &mut Preparation<'_>) -> Result<Rc<Pipeline>, String> {
        let core = preparation.executor.core.clone();
        core.scoped(|| preparation.executor.pipeline(source, *key))
    }
    fn image(source: &TextureVersion, preparation: &mut Preparation<'_>) -> Result<Rc<Image>, String> {
        let executor = &mut preparation.executor;
        if let Some(image) = source.imported_image() {
            executor.uploads.try_reserve(1).map_err(|e| e.to_string())?;
            executor.uploads.push(Upload::Image {
                _resource: image.clone(),
                _receipt: Some(source.receipt()),
            });
            return Ok(image.clone());
        }
        if let Some((desc, base, pixels)) = source.prefixed_upload() {
            return executor.create_image(
                desc,
                base,
                sampled_format(desc.format).ok_or("unsupported compressed texture encoding")?,
                Some(pixels),
                Some(source.receipt()),
                None,
            );
        }
        let (desc, bytes) = source.upload_pixels()?;
        executor.create_image(
            desc,
            0,
            sampled_format(desc.format).ok_or("unsupported sampled texture encoding")?,
            Some(&bytes),
            Some(source.receipt()),
            None,
        )
    }
}
/// Queue writes accept tight rows. Use one exact byte slice per
/// level so the row pitch shrinks independently at each upload.
fn write_levels(
    state: &mut crate::gpu::native::IssueState,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    desc: GpuTextureDesc,
    pixels: &[u8],
) -> Result<(), String> {
    for (index, level) in desc.levels().map_err(|e| e.to_string())?.enumerate() {
        let [width, height, depth_or_array_layers] = level.extent;
        let data = level.bytes(pixels).map_err(|e| e.to_string())?;
        state.begin();
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: index as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: if desc.format == GpuTextureFormat::Depth16Unorm {
                    wgpu::TextureAspect::DepthOnly
                } else {
                    wgpu::TextureAspect::All
                },
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(level.row as u32),
                rows_per_image: Some(height.div_ceil(level.info.block[1])),
            },
            // Queue copies count the full edge blocks. Dimensions and
            // shader guards continue to see the logical texel extent.
            wgpu::Extent3d { width, height, depth_or_array_layers }.physical_size(texture.format()),
        );
    }
    Ok(())
}

/// Sender-free owned packets retain only actual native handles, physical lifetime and reservations.
pub(in crate::gpu::backends::wgpu) enum Retirement {
    /// Vertex/index/uniform storage and its opaque receipt.
    Buffer(BufferAllocation),
    /// Independent native sampling state.
    Sampler(SamplerAllocation),
    /// One target-compatible executable and dependency receipts.
    Pipeline(PipelineAllocation),
    /// Exact immutable native pixels and physical lifetime.
    Image(ImageAllocation),
}
impl Retirement {
    /// Exhaustively destroy the returned/drained owned packet; payloads contain no producer.
    pub(in crate::gpu::backends::wgpu) fn discard(self) {
        match self {
            Self::Buffer(value) => drop(value),
            Self::Sampler(value) => drop(value),
            Self::Pipeline(value) => drop(value),
            Self::Image(value) => drop(value),
        }
    }
}
macro_rules! allocation {
    ($name:ident,$allocation:ident,$native:ty $(, $field:ident: $ty:ty)*) => {
        /// Owned sender-free native allocation with no logical version or facade back-reference.
        pub struct $allocation {
            /// Physical device lifetime only, with no driver or channel endpoint.
            _core: Rc<Core>,
            /// Exact native handle is destroyed before its reservation refunds.
            raw: $native,
            $(
                /// Per-allocation CPU mapping, only for reusable linear storage.
                $field: $ty,
            )*
            /// Shared original reservation, with no source-version or domain reference.
            _charge: BackingCharge,
        }
        /// Last-owner notification transfers the complete native allocation to the existing driver.
        pub struct $name {
            /// Taken exactly once into an owned packet on final native backing release.
            allocation: Option<$allocation>,
            /// Producer exists only on this native backing; disconnected sends recover ownership.
            retired: Sender<Retirement>,
        }
        impl Deref for $name {
            type Target = $allocation;
            fn deref(&self) -> &$allocation {
                self.allocation.as_ref().expect("live native allocation")
            }
        }
        impl Drop for $name {
            fn drop(&mut self) {
                if let Some(allocation) = self.allocation.take()
                    && let Err(SendError(packet)) = self.retired.send(Retirement::$name(allocation))
                {
                    packet.discard();
                }
            }
        }
    };
}
allocation!(Buffer, BufferAllocation, wgpu::Buffer, staging: Option<wgpu::Buffer>, readback:Option<Rc<wgpu::Buffer>>);
allocation!(Sampler, SamplerAllocation, wgpu::Sampler);

#[cfg(test)]
impl Buffer {
    /// Let native tests read the actual destination after its staging copy
    /// in the same queue submission, without granting mutable map access.
    pub(super) fn read_into(&self, encoder: &mut wgpu::CommandEncoder, target: &wgpu::Buffer) {
        let staging = self.staging.as_ref().unwrap();
        assert_eq!(staging.size(), self.raw.size());
        assert_eq!(staging.usage(), wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC);
        assert!(!self.raw.usage().contains(wgpu::BufferUsages::MAP_WRITE));
        encoder.copy_buffer_to_buffer(&self.raw, 0, target, 0, self.raw.size());
    }
    /// One-shot staging never becomes a permanent mutable page.
    pub(super) fn read_immutable_into(&self, encoder: &mut wgpu::CommandEncoder, target: &wgpu::Buffer) {
        assert!(self.staging.is_none());
        assert!(self.raw.usage().contains(wgpu::BufferUsages::COPY_DST));
        assert!(!self.raw.usage().contains(wgpu::BufferUsages::MAP_WRITE));
        encoder.copy_buffer_to_buffer(&self.raw, 0, target, 0, self.raw.size());
    }
}
/// Sender-free native executable/layout owner; only opaque definition/shader receipts are retained.
pub struct PipelineAllocation {
    /// Physical device lifetime only, with no driver or channel endpoint.
    _core: Rc<Core>,
    /// Clamped post-clip range used with each dynamic viewport.
    range: [f32; 2],
    /// An empty scissor preserves vertex work while suppressing fragments.
    discard: bool,
    /// Dynamic constant restored for every use of this executable.
    constant: wgpu::Color,
    /// wgpu sets the shared face reference dynamically at draw time.
    reference: Option<u32>,
    /// Complete target-compatible native executable.
    raw: wgpu::RenderPipeline,
    /// Stage-separated layouts remain with the matching executable.
    groups: [wgpu::BindGroupLayout; 4],
    /// Shared definition/shader reservations have no parent-version back-reference.
    _charges: [BackingCharge; 3],
}
/// Target-specific native variant owned by its immutable logical version.
pub struct Pipeline {
    /// Taken exactly once before final executable retirement.
    allocation: Option<PipelineAllocation>,
    /// Producer exists only on this native backing; disconnected sends recover ownership.
    retired: Sender<Retirement>,
}
impl Deref for Pipeline {
    type Target = PipelineAllocation;
    fn deref(&self) -> &PipelineAllocation {
        self.allocation.as_ref().expect("live native pipeline")
    }
}
impl Drop for Pipeline {
    fn drop(&mut self) {
        if let Some(allocation) = self.allocation.take()
            && let Err(SendError(packet)) = self.retired.send(Retirement::Pipeline(allocation))
        {
            packet.discard();
        }
    }
}
/// Fixed-function state for each kind of clipped replacement. The
/// reference is dynamic, but changing the write mask requires a pipeline.
#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum ClearKind {
    /// Replace location zero.
    Color,
    /// Replace depth without color writes.
    Depth,
    /// Replace the selected stencil bits without color or depth writes.
    Stencil(u8),
}

/// One existing driver owns completion and retirement. Only tiny host clear variants are cached here;
/// application realizations live in their returned versions and are never indexed globally.
pub(in crate::gpu::backends::wgpu) struct Executor {
    /// Set at an actual upload or queue call. The exclusive transfer entry
    /// resets this before each operation and consumes it even on failure.
    pub(super) upload_state: crate::gpu::native::IssueState,
    /// Actual physical device identity/lifetime, independent from the driver facade.
    pub(super) core: Rc<Core>,
    /// Only actual native construction clones this producer.
    retired_tx: Sender<Retirement>,
    /// The existing driver is the sole receiver and drains after safe completion.
    retired_rx: Receiver<Retirement>,
    /// Small host clear variants have no application resource/source keys.
    clears: HashMap<(Signature, ClearKind), Rc<ClearPipeline>>,
    /// Private creation work has its own bounded capacity and completion proof.
    initializations: Vec<creation::Initialization>,
    /// Count initialization copies separately from render submissions.
    #[cfg(test)]
    pub(super) creation_probe: CreationProbe,
    /// Actual native owners follow their real queue completion signals.
    submitted: Vec<Submitted>,
    /// One ordered issue retains preflight capacity even on a partial upload.
    batch: Option<Vec<PendingCharge>>,
    /// Unpublished storage is retained before its first queued initialization use.
    uploads: Vec<Upload>,
    /// Inject one real mapped-buffer submission error after valid initialization has been issued.
    #[cfg(test)]
    pub(super) submit_failure: bool,
}
/// A host-created exact replacement pipeline; private to this renderer.
struct ClearPipeline {
    /// Color writes or depth writes are selected at creation, independently of draw masks.
    raw: wgpu::RenderPipeline,
    /// One initialized vec4 color and one vec4 containing normalized depth.
    layout: wgpu::BindGroupLayout,
}

/// Opaque native block can be retained for submission without retaining logical domain authority.
#[derive(Clone)]
pub struct PreparedBlock(Rc<PreparedData>);
#[cfg(test)]
impl PreparedBlock {
    /// Observe actual native reuse, without adding a production registry or performance counter.
    pub(in crate::gpu::backends::wgpu) fn first_pipeline(&self) -> Rc<Pipeline> {
        self.0
            .commands
            .iter()
            .find_map(|cmd| match cmd {
                PreparedCommand::Draw(draw) => Some(draw.pipeline.clone()),
                PreparedCommand::Clear { .. } => None,
            })
            .expect("a prepared draw")
    }
}
/// Concrete native lowering and original metadata receipts share one completion lifetime.
struct PreparedData {
    /// Pass-specific query storage, retained as long as the submitted commands.
    queries: Option<crate::gpu::query::Binding<super::QueryPool>>,
    /// Exact physical device and target signature are checked before replay.
    core: Rc<Core>,
    /// Host color format and depth presence required by this prepared data.
    signature: Signature,
    /// Only native draw/clear operations, in exact painter order.
    commands: Vec<PreparedCommand>,
    /// Original recording capacity remains charged through native completion.
    _capacity: PendingCharge,
}
/// Fully prepared native operations require no allocation or foreign reads in a pass.
enum PreparedCommand {
    /// All consumed graphics bindings and their immutable native owners.
    Draw(PreparedDraw),
    /// Private full-screen triangle is restricted by the authoritative regional scissor.
    Clear {
        /// Host pipeline ignores previous draw depth/blend/write state.
        pipeline: Rc<ClearPipeline>,
        /// Low byte for masked stencil clears.
        reference: Option<u8>,
        /// Exact initialized replacement value, retained by this group and native buffer.
        group: wgpu::BindGroup,
        /// Native uniform storage survives submission with the prepared command.
        _buffer: wgpu::Buffer,
        /// Host-bounded logical write rectangle.
        clip: Rect,
    },
}
/// Native descriptor namespace/slot, exact image/sampler owners and this import's independent charge.
type SampledBinding = (u32, u32, Rc<Image>, Rc<Sampler>, BackingCharge);
/// Complete draw state; bind-group ownership alone does not refund logical bytes early.
struct PreparedDraw {
    /// Executable/layout plus device-free pipeline/shader accounting.
    pipeline: Rc<Pipeline>,
    /// Bound stream slot, immutable native version and checked byte base.
    vertices: Vec<(u32, Rc<Buffer>, u64)>,
    /// Whole geometry index allocation and its physical element format.
    index: Option<(Rc<Buffer>, wgpu::IndexFormat)>,
    /// Exactly four explicit groups, including empty groups where a stage has no resources.
    groups: Vec<wgpu::BindGroup>,
    /// Retains actual image/sampler charges through completion, not merely native bind-group handles.
    _textures: Vec<SampledBinding>,
    /// Retains persistent uniform allocations and their charges through completion.
    _uniforms: Vec<(u32, u32, Rc<Buffer>, u64, u64)>,
    /// Checked direct triangle ranges.
    range: DrawRange,
    /// Viewport mapping is independent of its raster clip.
    viewport: Rect,
    /// Effective host-bounded raster write rectangle.
    clip: Rect,
}
/// Native success permits signal-based collection; uncertain submission requires final idle/loss.
enum Completion {
    /// One queue signal and one signal per outstanding remap. Native owners stay on the UI thread.
    Pending(Arc<AtomicUsize>),
    /// An error after submit does not establish which native work ran; callbacks cannot refund it.
    Uncertain,
}
/// UI-thread resources are released only after the queue's ordered completion callback fires.
struct Submitted {
    /// Actual submission outcome controls when its native owners may be collected.
    completion: Completion,
    /// Exact snapshots/accounting used by the submitted encoder.
    _blocks: Vec<PreparedBlock>,
    /// Native initialization is submitted separately from attachment rendering on the same queue.
    _uploads: Vec<Upload>,
    /// Partial preparation retains original capacity without retaining domain authority.
    _capacity: Vec<PendingCharge>,
    /// Includes offscreen clear-only attachments until actual submission completion.
    _attachments: Vec<Rc<Image>>,
}

/// Exact typed backing references for asynchronous initialization; none owns a public registration.
enum Upload {
    /// Vertex/index logical bytes remain charged while the native upload is in flight.
    Buffer { _resource: Rc<Buffer> },
    /// A staging map has been closed. Hold both allocations until the
    /// destination copy completes and the write mapping has returned.
    Copy {
        /// Owns both the unmapped source and the primary buffer.
        buffer: Rc<Buffer>,
        /// Complete initialized word interval, including the final zero tail.
        span: std::ops::Range<u64>,
    },
    /// Image bytes remain charged independently from later frame acquisition.
    Image { _resource: Rc<Image>, _receipt: Option<BackingCharge> },
    /// Private clear values use the containing command's retained capacity receipt.
    Clear { _buffer: wgpu::Buffer },
}

impl Executor {
    /// Native regression construction retains the same exclusive executor borrow.
    #[cfg(test)]
    pub(in crate::gpu::backends::wgpu) fn test_preparation(&mut self) -> Preparation<'_> {
        Preparation { executor: self }
    }

    /// Existing driver receives owned packets; the shared physical core owns neither endpoint.
    pub(in crate::gpu::backends::wgpu) fn new(core: Rc<Core>) -> Self {
        let (retired_tx, retired_rx) = mpsc::channel();
        Self {
            core,
            upload_state: Default::default(),
            retired_tx,
            retired_rx,
            clears: HashMap::new(),
            initializations: Vec::new(),
            #[cfg(test)]
            creation_probe: CreationProbe::default(),
            submitted: Vec::new(),
            uploads: Vec::new(),
            batch: None,
            #[cfg(test)]
            submit_failure: false,
        }
    }
    /// Poll actual completion, drop completed owners, then drain even when polling reports failure.
    pub(in crate::gpu::backends::wgpu) fn collect(&mut self) -> Result<(), String> {
        let result = self.core.device.poll(wgpu::PollType::Poll).map_err(|e| e.to_string());
        self.submitted.retain(|entry| match &entry.completion {
            Completion::Pending(done) => done.load(Ordering::Acquire) != 0,
            Completion::Uncertain => true,
        });
        self.collect_initializations();
        self.drain();
        result?;
        self.core.check()
    }
    /// Destruction of safe queued packets never traverses a logical version or producer back-edge.
    pub(super) fn drain(&mut self) {
        while let Ok(packet) = self.retired_rx.try_recv() {
            packet.discard();
        }
    }
    /// Authenticate the core before any native operation, including a clear-only block.
    pub(in crate::gpu::backends::wgpu) fn prepare(&mut self, block: &Block, format: wgpu::TextureFormat, depth: bool) -> Result<PreparedBlock, String> {
        self.prepare_for(block, Signature::single(format, depth))
    }
    /// Use the destination signature for all pipelines, including regional clears.
    pub(super) fn prepare_for(&mut self, block: &Block, signature: Signature) -> Result<PreparedBlock, String> {
        self.prepare_inputs(block, signature, &[])
    }
    /// Resolve each dependency against this invocation before lowering the draw.
    pub(super) fn prepare_inputs(
        &mut self,
        block: &Block,
        signature: Signature,
        outputs: &[crate::gpu::blit::PassImages<Image>],
    ) -> Result<PreparedBlock, String> {
        block.admit_on(&self.core).map_err(|e| e.to_string())?;
        self.preflight(Some(block.retain_capacity()), |executor| executor.prepare_inner(block, signature, outputs))
    }
    /// A fresh copy destination follows the normal native upload path.
    pub(in crate::gpu::backends::wgpu) fn prepare_transfer_buffer(&mut self, source: &BufferVersion) -> Result<(), String> {
        self.preflight(None, |executor| source.native(&mut Preparation { executor }).map(|_| ()))
    }
    /// A second read can start only after the previous mapping has been
    /// consumed and unmapped. The page snapshot retains the primary and charge.
    pub(super) fn read_linear_page(&mut self, source: &BufferVersion, offset: usize) -> Result<Option<super::CompletionFence>, String> {
        self.preflight(None, |executor| {
            let native = source.native(&mut Preparation { executor })?;
            let staging = native.readback.as_ref().ok_or("missing dedicated readback storage")?;
            if Rc::strong_count(staging) != 1 {
                return Ok(None);
            }
            let staging = staging.clone();
            let core = executor.core.clone();
            let command = core.scoped(|| {
                let mut encoder = core.device.create_command_encoder(&Default::default());
                encoder.copy_buffer_to_buffer(&native.raw, 0, &staging, 0, staging.size());
                Ok(encoder.finish())
            })?;
            // Register a strong native owner even for a resident page. This
            // retains its staging on an uncertain submit, before any receipt.
            executor.uploads.try_reserve(1).map_err(|err| err.to_string())?;
            executor.uploads.push(Upload::Buffer { _resource: native });
            let index = executor.submit(Some(command), Vec::new(), Vec::new(), Vec::new())?;
            Ok(Some(super::CompletionFence::read_linear(core, index, staging, offset)))
        })
    }
    /// Native slots resolve all constructor scopes before publishing Ready; no global rollback exists.
    pub(in crate::gpu::backends::wgpu) fn prepare_texture(&mut self, source: Rc<TextureVersion>) -> Result<(), String> {
        self.preflight(None, |executor| source.native(&mut Preparation { executor }).map(|_| ()))
    }
    /// Begin after acquiring the only surface image. Queue writes and
    /// staging copies now belong to the same submit as every render pass.
    pub(super) fn begin_batch(&mut self) -> Result<(), String> {
        self.reserve_submission()?;
        self.batch = Some(Vec::new());
        Ok(())
    }
    /// Seal queued initializations even if compilation or encoding failed.
    /// Return the actual submission index so no marker submit is needed.
    pub(super) fn end_batch(
        &mut self,
        command: Option<wgpu::CommandBuffer>,
        blocks: Vec<PreparedBlock>,
        attachments: Vec<Rc<Image>>,
    ) -> Result<Option<wgpu::SubmissionIndex>, String> {
        let capacity = self.batch.take().expect("paired batch");
        if command.is_none() && self.uploads.is_empty() {
            return Ok(None);
        }
        self.submit(command, blocks, attachments, capacity).map(Some)
    }
    /// Even failed preparation seals queued initialization and retains its exact owners/receipts.
    fn preflight<T>(&mut self, capacity: Option<PendingCharge>, operation: impl FnOnce(&mut Self) -> Result<T, String>) -> Result<T, String> {
        if let Some(held) = &mut self.batch {
            if let Some(charge) = capacity {
                held.try_reserve(1).map_err(|e| e.to_string())?;
                held.push(charge);
            }
            return self.core.clone().scoped(|| operation(self));
        }
        self.collect()?;
        self.reserve_submission()?;
        let mut held = Vec::new();
        if let Some(charge) = capacity {
            held.try_reserve_exact(1).map_err(|e| e.to_string())?;
            held.push(charge);
        }
        let core = self.core.clone();
        let result = core.scoped(|| operation(self));
        let submission = self.finish_uploads(held);
        match result {
            Err(first) => Err(first),
            Ok(value) => {
                submission?;
                Ok(value)
            }
        }
    }
    /// Reserve before uncertain submission so registering already-used native owners is infallible.
    pub(in crate::gpu::backends::wgpu) fn reserve_submission(&mut self) -> Result<(), String> {
        self.submitted.try_reserve(1).map_err(|e| e.to_string())
    }
    /// Makes queued uploads progress even after preparation/acquisition failure or abandonment.
    /// This uses the same device queue and emits no attachment commands or presentation.
    fn finish_uploads(&mut self, capacity: Vec<PendingCharge>) -> Result<(), String> {
        if self.uploads.is_empty() {
            return Ok(());
        }
        self.submit(None, Vec::new(), Vec::new(), capacity).map(|_| ())
    }
    /// One fallible queue boundary owns every actual resource before submit, including queued writes.
    /// A scoped submit failure is terminal for this compatible core, without evicting version slots.
    pub(in crate::gpu::backends::wgpu) fn submit(
        &mut self,
        command: Option<wgpu::CommandBuffer>,
        blocks: Vec<PreparedBlock>,
        attachments: Vec<Rc<Image>>,
        capacity: Vec<PendingCharge>,
    ) -> Result<wgpu::SubmissionIndex, String> {
        self.core.check()?;
        self.reserve_submission()?;
        let done = Arc::new(AtomicUsize::new(1));
        let callback = done.clone();
        let index = self.submitted.len();
        self.submitted.push(Submitted {
            completion: Completion::Pending(done),
            _blocks: blocks,
            _uploads: std::mem::take(&mut self.uploads),
            _capacity: capacity,
            _attachments: attachments,
        });
        let core = self.core.clone();
        #[cfg(test)]
        let failure = std::mem::take(&mut self.submit_failure);
        let result = core.scoped(|| {
            // One queue submission for any number of linear copies and
            // the optional render command buffer, in that order.
            let mut copies = None;
            for upload in &self.submitted[index]._uploads {
                let Upload::Copy { buffer, span } = upload else { continue };
                let staging = buffer.staging.as_ref().expect("copy requires staging");
                let encoder = copies.get_or_insert_with(|| {
                    core.device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("neocogi.page.uploads") })
                });
                encoder.copy_buffer_to_buffer(staging, span.start, &buffer.raw, span.start, span.end - span.start);
                let remaining = callback.clone();
                let lost = core.unavailable.clone();
                remaining.fetch_add(1, Ordering::Relaxed);
                // Mapping a subrange still excludes *all* GPU uses of this
                // buffer. Defer the request until the copy is enqueued.
                encoder.map_buffer_on_submit(staging, wgpu::MapMode::Write, .., move |result| {
                    if result.is_err() {
                        lost.store(true, Ordering::Release);
                    }
                    remaining.fetch_sub(1, Ordering::Release);
                });
            }
            #[cfg(feature = "test-support")]
            crate::gpu::testing::submitting();
            let commands = copies.map(wgpu::CommandEncoder::finish).into_iter().chain(command);
            self.upload_state.begin();
            let submission = core.queue.submit(commands);
            #[cfg(test)]
            if failure {
                // This reaches WGPU's actual queue-submit validation, after valid native work.
                // Capturing this error proves the submission itself remains inside its scopes.
                let source = core.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("injected mapped submit source"),
                    size: 4,
                    usage: wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: true,
                });
                let target = core.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("injected submit destination"),
                    size: 4,
                    usage: wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let mut encoder = core.device.create_command_encoder(&Default::default());
                encoder.copy_buffer_to_buffer(&source, 0, &target, 0, 4);
                #[cfg(feature = "test-support")]
                crate::gpu::testing::submitting();
                core.queue.submit(Some(encoder.finish()));
            }
            core.queue.on_submitted_work_done(move || {
                callback.fetch_sub(1, Ordering::Release);
            });
            Ok(submission)
        });
        if result.is_err() {
            self.submitted[index].completion = Completion::Uncertain;
            core.fail_submission();
        }
        result
    }

    /// Explicit creation and scoped queue writes propagate native failures without mapped-range
    /// convenience helpers that panic when creation returns an invalid/OOM buffer.
    fn upload_buffer(&self, bytes: &[u8], usage: wgpu::BufferUsages, label: &'static str) -> wgpu::Buffer {
        let padded = bytes.len().div_ceil(4) * 4;
        let raw = self.core.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: padded as u64,
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        if padded == bytes.len() {
            self.core.queue.write_buffer(&raw, 0, bytes);
        } else {
            let mut data = bytes.to_vec();
            data.resize(padded, 0);
            self.core.queue.write_buffer(&raw, 0, &data);
        }
        raw
    }

    /// Converts only authenticated immutable CPU snapshots, without entering a native pass.
    fn prepare_inner(&mut self, block: &Block, signature: Signature, outputs: &[crate::gpu::blit::PassImages<Image>]) -> Result<PreparedBlock, String> {
        let mut commands = Vec::new();
        commands.try_reserve_exact(block.commands().len()).map_err(|error| error.to_string())?;
        for (position, command) in block.commands().iter().enumerate() {
            commands.push(match command {
                Command::Draw(_) => PreparedCommand::Draw(self.draw(&block.draw_at(position).ok_or("invalid draw ranges")?, signature, outputs)?),
                Command::ClearColor { rgba, clip, .. } => self.clear(
                    signature,
                    ClearKind::Color,
                    rgba.to_le_bytes().map(|byte| f32::from(byte) / 255.),
                    0.,
                    None,
                    *clip,
                )?,
                Command::ClearDepth { depth: value, clip, .. } => {
                    if signature.depth.is_none() {
                        return Err("depth commands require a host depth attachment".into());
                    }
                    self.clear(signature, ClearKind::Depth, [0.; 4], *value, None, *clip)?
                }
                Command::ClearStencil { value, mask, clip, .. } => {
                    if !signature.depth.is_some_and(|f| f.has_stencil_aspect()) {
                        return Err("missing stencil attachment".into());
                    }
                    self.clear(signature, ClearKind::Stencil(*mask), [0.; 4], 0., Some(*value), *clip)?
                }
            });
        }
        Ok(PreparedBlock(Rc::new(PreparedData {
            queries: None,
            core: self.core.clone(),
            signature,
            commands,
            _capacity: block.retain_capacity(),
        })))
    }

    /// Reserve a checked destination without queueing any initialization.
    /// The first consumer uploads a complete image, including the tail word.
    pub(super) fn reserve_buffer(&mut self, source: &BufferVersion) -> Result<(), String> {
        let core = self.core.clone();
        source.native.realize(|| core.scoped(|| self.allocate_buffer(source, None)))?;
        source.mark_dirty(0..source.bytes().len());
        Ok(())
    }

    /// Ephemeral converted inputs and ordered transfer candidates arrive initialized.
    fn buffer(&mut self, source: &BufferVersion) -> Result<Rc<Buffer>, String> {
        self.allocate_buffer(source, Some(source.bytes().as_slice()))
    }

    /// Reserve the same physical usage for both eager and internal allocations.
    fn allocate_buffer(&mut self, source: &BufferVersion, bytes: Option<&[u8]>) -> Result<Rc<Buffer>, String> {
        let (value, _) = self.storage(source, false)?;
        if let Some(bytes) = bytes {
            self.fill_buffer(&value, bytes, 0..bytes.len())?;
        }
        Ok(value)
    }

    /// An immutable creation has a separate one-use staging owner. A
    /// reusable page instead keeps its staging allocation across epochs.
    fn storage(&self, source: &BufferVersion, initialize: bool) -> Result<(Rc<Buffer>, Option<wgpu::Buffer>), String> {
        let usage = match source.role() {
            LinearRole::Index => wgpu::BufferUsages::INDEX,
            // Internal COPY_SRC only. Public readback never grants a copy capability.
            LinearRole::Readback => wgpu::BufferUsages::COPY_SRC,
            LinearRole::Buffer(mask) => {
                let mut flags = wgpu::BufferUsages::empty();
                if mask.contains(GpuBufferUsage::VERTEX) {
                    flags |= wgpu::BufferUsages::VERTEX;
                }
                if mask.contains(GpuBufferUsage::UNIFORM) {
                    flags |= wgpu::BufferUsages::UNIFORM;
                }
                if mask.contains(GpuBufferUsage::COPY_SRC) {
                    flags |= wgpu::BufferUsages::COPY_SRC;
                }
                if mask.contains(GpuBufferUsage::COPY_DST) {
                    flags |= wgpu::BufferUsages::COPY_DST;
                }
                flags
            }
        };
        let size = source.bytes().len().checked_next_multiple_of(4).ok_or("linear size overflow")? as u64;
        let reusable = source.reusable();
        let staged = initialize || reusable;
        // Resolve validation/OOM scopes before touching mapped memory.
        // A failed create_buffer may return a placeholder handle.
        let (raw, mut staging, readback) = self.core.scoped(|| {
            let readback = matches!(source.role(), LinearRole::Readback).then(|| {
                Rc::new(self.core.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("neocogi.readback.page"),
                    size,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                }))
            });
            let staging = staged.then(|| {
                self.core.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("neocogi.staging"),
                    size,
                    usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: true,
                })
            });
            let raw = self.core.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("neocogi.storage"),
                size,
                usage: if staged { usage | wgpu::BufferUsages::COPY_DST } else { usage },
                mapped_at_creation: !staged,
            });
            Ok((raw, staging, readback))
        })?;
        let one_use = if initialize { staging.take() } else { None };
        let value = Rc::new(Buffer {
            allocation: Some(BufferAllocation {
                _core: self.core.clone(),
                raw,
                staging,
                readback,
                _charge: source.receipt(),
            }),
            retired: self.retired_tx.clone(),
        });
        Ok((value, one_use))
    }

    /// Queue a mutable page copy or an internal render-time upload.
    fn fill_buffer(&mut self, buffer: &Rc<Buffer>, bytes: &[u8], dirty: std::ops::Range<usize>) -> Result<(), String> {
        self.uploads.try_reserve(1).map_err(|e| e.to_string())?;
        let target = buffer.staging.as_ref().unwrap_or(&buffer.raw);
        let span = Self::write_mapped(target, bytes, dirty)?;
        self.uploads.push(if buffer.staging.is_some() {
            Upload::Copy { buffer: buffer.clone(), span }
        } else {
            Upload::Buffer { _resource: buffer.clone() }
        });
        Ok(())
    }

    /// Map from zero to satisfy native alignment. Only the word-aligned
    /// initialized interval, including the zeroed tail, may be copied.
    fn write_mapped(target: &wgpu::Buffer, bytes: &[u8], dirty: std::ops::Range<usize>) -> Result<std::ops::Range<u64>, String> {
        let end = dirty.end.next_multiple_of(4) as u64;
        if dirty.is_empty() || dirty.end > bytes.len() || end > target.size() {
            return Err("invalid mapped upload interval".into());
        }
        let span = (dirty.start & !3) as u64..end;
        {
            let mut mapped = target.get_mapped_range_mut(0..end).map_err(|e| e.to_string())?;
            write_aligned(bytes, dirty, |offset, chunk| {
                let start = offset as usize;
                mapped.slice(start..start + chunk.len()).copy_from_slice(chunk);
            });
        }
        target.unmap();
        Ok(span)
    }
    /// Scope validation before a sampler can become the version's native Ready value.
    fn sampler(&mut self, source: &SamplerVersion) -> Result<Rc<Sampler>, String> {
        let [min_lod, max_lod] = source.lod_bounds();
        let raw = self.core.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("neocogi.sampler"),
            address_mode_u: address(source.desc().address_u),
            address_mode_v: address(source.desc().address_v),
            address_mode_w: address(source.desc().address_w),
            mipmap_filter: if source.desc().mipmap_filter == GpuMipmapFilter::Linear {
                wgpu::MipmapFilterMode::Linear
            } else {
                wgpu::MipmapFilterMode::Nearest
            },
            lod_min_clamp: min_lod,
            lod_max_clamp: max_lod,
            mag_filter: filter(source.desc().mag_filter),
            min_filter: filter(source.desc().min_filter),
            compare: match source.desc().compare {
                neocogi_com_sdk::ComOption::Some(function) => Some(compare(function)),
                neocogi_com_sdk::ComOption::None => None,
            },
            ..Default::default()
        });
        Ok(Rc::new(Sampler {
            allocation: Some(SamplerAllocation {
                _core: self.core.clone(),
                raw,
                _charge: source.receipt(),
            }),
            retired: self.retired_tx.clone(),
        }))
    }
    /// Use the same validated format for the native view and later exports.
    pub(super) fn color_image(&mut self, size: Size, format: GpuTextureFormat, samples: u32) -> Result<Rc<Image>, String> {
        let desc = GpuTextureDesc::sampled_2d(size, format, GpuTextureUpdate::Device);
        let native = attachment_format(format).ok_or("unsupported wgpu attachment format")?;
        self.preflight(None, |executor| executor.create_image(desc, 0, native, None, None, Some(samples)))
    }

    /// Standalone ordinary/output construction owns initialization progress without a later frame.
    pub(in crate::gpu::backends::wgpu) fn image(
        &mut self,
        size: Size,
        format: wgpu::TextureFormat,
        pixels: Option<&[u8]>,
        charge: Option<BackingCharge>,
        target: bool,
    ) -> Result<Rc<Image>, String> {
        let desc = GpuTextureDesc::sampled_2d(size, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static);
        self.preflight(None, |executor| executor.create_image(desc, 0, format, pixels, charge, target.then_some(1)))
    }
    /// Generic textures, ordinary images and private outputs use exactly
    /// one owned native allocation. A nonzero base hides earlier mips
    /// needed for compressed alignment from the shader-visible view.
    fn create_image(
        &mut self,
        desc: GpuTextureDesc,
        base_mip: u32,
        format: wgpu::TextureFormat,
        pixels: Option<&[u8]>,
        charge: Option<BackingCharge>,
        target: Option<u32>,
    ) -> Result<Rc<Image>, String> {
        let size = desc.size();
        self.core.extent(size.width as u32, size.height as u32)?;
        // A private output has no queue write until the render pass.
        // Its target and then the frame packet retain the storage.
        let upload = target.is_none() || pixels.is_some();
        if upload {
            self.uploads.try_reserve(1).map_err(|e| e.to_string())?;
            self.reserve_submission()?;
        }
        let core = self.core.clone();
        let result = core.scoped(|| {
            let extent = wgpu::Extent3d {
                width: size.width as u32,
                height: size.height as u32,
                depth_or_array_layers: desc.depth_or_layers,
            };
            let raw = core.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("neocogi.image"),
                size: extent,
                mip_level_count: desc.mip_count,
                sample_count: target.unwrap_or(1),
                dimension: if desc.dimension == GpuTextureDimension::D3 {
                    wgpu::TextureDimension::D3
                } else {
                    wgpu::TextureDimension::D2
                },
                format,
                usage: {
                    use wgpu::TextureUsages as U;
                    let transfer = U::TEXTURE_BINDING | U::COPY_DST | U::COPY_SRC;
                    match target {
                        None => transfer,
                        Some(1) => transfer | U::RENDER_ATTACHMENT,
                        Some(_) => U::RENDER_ATTACHMENT,
                    }
                },
                view_formats: &[],
            });
            let view = raw.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: base_mip,
                dimension: Some(view_dimension(desc.dimension)),
                ..Default::default()
            });
            let size = if base_mip == 0 {
                size
            } else {
                let [width, height, _] = desc.level_extent(base_mip).map_err(|e| e.to_string())?;
                Size {
                    width: width as i32,
                    height: height as i32,
                }
            };
            let image = Rc::new(Image {
                allocation: Some(ImageAllocation {
                    core: core.clone(),
                    _texture: raw,
                    format: desc.format,
                    view,
                    size,
                    _charge: charge,
                }),
                retired: self.retired_tx.clone(),
            });
            if upload {
                self.uploads.push(Upload::Image { _resource: image.clone(), _receipt: None });
            }
            if let Some(bytes) = pixels {
                write_levels(&mut self.upload_state, &core.queue, &image._texture, desc, bytes)?;
            }
            Ok(image)
        });
        // The enclosing preflight seals uploads with the original source capacity receipt.
        result
    }

    /// Captures every binding owner before constructing borrowed bind-group descriptors.
    fn draw(&mut self, draw: &Draw<'_>, signature: Signature, outputs: &[crate::gpu::blit::PassImages<Image>]) -> Result<PreparedDraw, String> {
        let mut preparation = Preparation { executor: self };
        let pipeline = draw.pipeline.native(PipelineKey::new(signature, draw), &mut preparation)?;
        let textures: Vec<_> = draw
            .textures
            .iter()
            .map(|binding| {
                Ok((
                    texture_group(binding.stage),
                    binding.slot,
                    binding.texture.native(&mut preparation, outputs)?,
                    binding.sampler.native(&mut preparation)?,
                    binding.texture.receipt(),
                ))
            })
            .collect::<Result<_, String>>()?;
        let uniforms: Vec<_> = draw
            .uniforms
            .iter()
            .map(|binding| {
                Ok((
                    uniform_group(binding.stage),
                    binding.slot,
                    binding.data.native(&mut preparation)?,
                    binding.data.offset(),
                    binding.data.byte_len(),
                ))
            })
            .collect::<Result<_, String>>()?;
        let vertices = draw
            .vertex_buffers
            .iter()
            .map(|binding| Ok((binding.slot, binding.buffer.native(&mut preparation)?, binding.offset)))
            .collect::<Result<_, String>>()?;
        let index = draw
            .index
            .as_ref()
            .map(|binding| {
                Ok::<_, String>((
                    binding.buffer.native(&mut preparation)?,
                    if binding.format == IndexFormat::U16 {
                        wgpu::IndexFormat::Uint16
                    } else {
                        wgpu::IndexFormat::Uint32
                    },
                ))
            })
            .transpose()?;
        let groups = (0..4)
            .map(|group| {
                let mut entries = Vec::new();
                for (stage, slot, texture, sampler, _) in &textures {
                    if *stage == group {
                        entries.push(wgpu::BindGroupEntry {
                            binding: slot * 2,
                            resource: wgpu::BindingResource::TextureView(&texture.view),
                        });
                        entries.push(wgpu::BindGroupEntry {
                            binding: slot * 2 + 1,
                            resource: wgpu::BindingResource::Sampler(&sampler.raw),
                        });
                    }
                }
                for (stage, slot, uniform, offset, len) in &uniforms {
                    if *stage == group {
                        entries.push(wgpu::BindGroupEntry {
                            binding: *slot,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: &uniform.raw,
                                offset: *offset,
                                size: NonZeroU64::new(*len),
                            }),
                        });
                    }
                }
                self.core.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("neocogi.gpu.bindings"),
                    layout: &pipeline.groups[group as usize],
                    entries: &entries,
                })
            })
            .collect();
        Ok(PreparedDraw {
            pipeline,
            vertices,
            index,
            groups,
            _textures: textures,
            _uniforms: uniforms,
            range: draw.range,
            viewport: draw.viewport,
            clip: draw.clip,
        })
    }

    /// Creates an exact reflected layout and complete fixed-state variant for the host target.
    fn pipeline(&mut self, source: &PipelineVersion, key: PipelineKey) -> Result<Rc<Pipeline>, String> {
        let depth = key.signature.depth;
        if depth.is_none() && (source.info().depth.write || source.info().depth.compare != GpuCompare::Always) {
            return Err("graphics pipeline requires a host depth attachment".into());
        }
        let groups = std::array::from_fn(|group| {
            let mut entries = Vec::new();
            for binding in source.native_bindings() {
                let visibility = if binding.stage == GpuShaderStage::Vertex {
                    wgpu::ShaderStages::VERTEX
                } else {
                    wgpu::ShaderStages::FRAGMENT
                };
                if let GpuBindingKind::Uniform(byte_len) = binding.kind
                    && uniform_group(binding.stage) == group as u32
                {
                    entries.push(wgpu::BindGroupLayoutEntry {
                        binding: binding.slot,
                        visibility,
                        count: None,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: NonZeroU64::new(u64::from(byte_len)),
                        },
                    });
                } else if let GpuBindingKind::SampledTexture(_sampled) = binding.kind
                    && texture_group(binding.stage) == group as u32
                {
                    let filterable = key.filterable(binding.stage, binding.slot);
                    entries.push(wgpu::BindGroupLayoutEntry {
                        binding: binding.slot * 2,
                        visibility,
                        count: None,
                        ty: wgpu::BindingType::Texture {
                            sample_type: match _sampled.sample {
                                GpuSampleType::Sint => wgpu::TextureSampleType::Sint,
                                GpuSampleType::Uint => wgpu::TextureSampleType::Uint,
                                GpuSampleType::Depth | GpuSampleType::Shadow => wgpu::TextureSampleType::Depth,
                                _ => wgpu::TextureSampleType::Float { filterable },
                            },
                            view_dimension: view_dimension(_sampled.dimension),
                            multisampled: false,
                        },
                    });
                    entries.push(wgpu::BindGroupLayoutEntry {
                        binding: binding.slot * 2 + 1,
                        visibility,
                        count: None,
                        ty: wgpu::BindingType::Sampler(if _sampled.sample == GpuSampleType::Shadow {
                            wgpu::SamplerBindingType::Comparison
                        } else if filterable {
                            wgpu::SamplerBindingType::Filtering
                        } else {
                            wgpu::SamplerBindingType::NonFiltering
                        }),
                    });
                }
            }
            self.core.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("neocogi.gpu.layout"),
                entries: &entries,
            })
        });
        let layout = self.core.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("neocogi.gpu.pipeline.layout"),
            bind_group_layouts: &groups.each_ref().map(Some),
            immediate_size: 0,
        });
        let vertex = self.core.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("neocogi.gpu.vertex"),
            source: wgpu::ShaderSource::Wgsl(source.vertex_code().wgsl().ok_or("WGPU requires validated WGSL")?.to_owned().into()),
        });
        let fragment = self.core.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("neocogi.gpu.fragment"),
            source: wgpu::ShaderSource::Wgsl(source.fragment_code().wgsl().ok_or("WGPU requires validated WGSL")?.to_owned().into()),
        });
        let mut attributes: [Vec<wgpu::VertexAttribute>; 16] = std::array::from_fn(|_| Vec::new());
        for attribute in source.attributes() {
            attributes[attribute.slot as usize].push(wgpu::VertexAttribute {
                format: vertex_format(attribute.format),
                offset: u64::from(attribute.offset),
                shader_location: attribute.location,
            });
        }
        let count = source.vertex_buffers().iter().map(|layout| layout.slot + 1).max().unwrap_or(0);
        let buffers: Vec<_> = (0..count)
            .map(|slot| {
                source
                    .vertex_buffers()
                    .iter()
                    .find(|layout| layout.slot == slot)
                    .map(|layout| wgpu::VertexBufferLayout {
                        array_stride: u64::from(layout.stride),
                        step_mode: if matches!(layout.step, GpuStepMode::Instance { .. }) {
                            wgpu::VertexStepMode::Instance
                        } else {
                            wgpu::VertexStepMode::Vertex
                        },
                        attributes: &attributes[slot as usize],
                    })
            })
            .collect();
        let state = source.info();
        let blend = match state.blend.blend {
            neocogi_com_sdk::ComOption::None => None,
            neocogi_com_sdk::ComOption::Some(GpuBlendComponents { color, alpha }) => Some(wgpu::BlendState {
                color: component(color),
                alpha: component(alpha),
            }),
        };
        let raw = self.core.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("neocogi.gpu.pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &vertex,
                // Each compiler module emits one entry for this stage. The report's entry is the source name.
                entry_point: None,
                compilation_options: Default::default(),
                buffers: &buffers,
            },
            primitive: wgpu::PrimitiveState {
                topology: match crate::gpu::resource::primitive_list(state.primitive.topology) {
                    GpuPrimitiveTopology::Points => wgpu::PrimitiveTopology::PointList,
                    GpuPrimitiveTopology::Lines => wgpu::PrimitiveTopology::LineList,
                    _ => wgpu::PrimitiveTopology::TriangleList,
                },
                front_face: if state.rasterization.front_face == GpuFrontFace::Ccw {
                    wgpu::FrontFace::Ccw
                } else {
                    wgpu::FrontFace::Cw
                },
                cull_mode: match state.rasterization.cull {
                    GpuCullMode::None | GpuCullMode::FrontAndBack => None,
                    GpuCullMode::Front => Some(wgpu::Face::Front),
                    _ => Some(wgpu::Face::Back),
                },
                ..Default::default()
            },
            depth_stencil: depth.map(|format| wgpu::DepthStencilState {
                format,
                depth_write_enabled: Some(state.depth.write),
                depth_compare: Some(compare(state.depth.compare)),
                stencil: match state.stencil {
                    neocogi_com_sdk::ComOption::Some(stencil) => stencil_state(stencil),
                    _ => Default::default(),
                },
                bias: match state.depth.bias {
                    neocogi_com_sdk::ComOption::Some(offset) => wgpu::DepthBiasState {
                        constant: offset.units as i32,
                        slope_scale: offset.factor,
                        clamp: 0.,
                    },
                    _ => Default::default(),
                },
            }),
            multisample: wgpu::MultisampleState {
                count: key.signature.samples,
                mask: u64::from(crate::gpu::pipeline::sample_mask(state.multisample, key.signature.samples)),
                alpha_to_coverage_enabled: state.multisample.alpha_to_coverage,
            },
            fragment: Some(wgpu::FragmentState {
                module: &fragment,
                entry_point: None,
                compilation_options: Default::default(),
                targets: &key.signature.targets(
                    state.blend.color_outputs,
                    wgpu::ColorWrites::from_bits_truncate(u32::from(state.blend.color_write)),
                    blend,
                ),
            }),
            multiview_mask: None,
            cache: None,
        });
        let value = Rc::new(Pipeline {
            allocation: Some(PipelineAllocation {
                discard: state.rasterization.discard
                    || (state.rasterization.cull == GpuCullMode::FrontAndBack
                        && crate::gpu::resource::primitive_list(state.primitive.topology) == GpuPrimitiveTopology::Triangles),
                range: [state.depth.near, state.depth.far],
                reference: match state.stencil {
                    neocogi_com_sdk::ComOption::Some(stencil) => Some(stencil.front.reference),
                    _ => None,
                },
                constant: {
                    let [r, g, b, a] = crate::gpu::pipeline::wgpu_constant(state.blend).map(f64::from);
                    wgpu::Color { r, g, b, a }
                },
                _core: self.core.clone(),
                raw,
                groups,
                _charges: source.receipts(),
            }),
            retired: self.retired_tx.clone(),
        });
        Ok(value)
    }

    /// Creates an initialized host-only regional clear independent of any drawing pipeline state.
    fn clear(
        &mut self,
        signature: Signature,
        kind: ClearKind,
        color: [f32; 4],
        value: f32,
        reference: Option<u8>,
        clip: Rect,
    ) -> Result<PreparedCommand, String> {
        let key = (signature, kind);
        let pipeline = if let Some(pipeline) = self.clears.get(&key) {
            pipeline.clone()
        } else {
            let pipeline = self.core.scoped(|| {
                let layout = self.core.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("neocogi.gpu.clear.layout"),
                    entries: &[wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: NonZeroU64::new(32),
                        },
                        count: None,
                    }],
                });
                let module = self.core.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("neocogi.gpu.clear.shader"),
                    source: wgpu::ShaderSource::Wgsl(CLEAR_SHADER.into()),
                });
                let pipeline_layout = self.core.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("neocogi.gpu.clear.pipeline.layout"),
                    bind_group_layouts: &[Some(&layout)],
                    immediate_size: 0,
                });
                let raw = self.core.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("neocogi.gpu.clear.pipeline"),
                    layout: Some(&pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &module,
                        entry_point: Some("vs"),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    primitive: Default::default(),
                    depth_stencil: signature.depth.map(|format| wgpu::DepthStencilState {
                        format,
                        depth_write_enabled: Some(kind == ClearKind::Depth),
                        depth_compare: Some(wgpu::CompareFunction::Always),
                        stencil: match kind {
                            ClearKind::Stencil(mask) => {
                                let face = GpuStencilFace {
                                    write_mask: u32::from(mask),
                                    pass: GpuStencilOp::Replace,
                                    ..Default::default()
                                };
                                stencil_state(GpuStencilState { front: face, back: face })
                            }
                            _ => Default::default(),
                        },
                        bias: Default::default(),
                    }),
                    multisample: wgpu::MultisampleState {
                        count: signature.samples,
                        ..Default::default()
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &module,
                        entry_point: Some(if kind == ClearKind::Color { "fs" } else { "fs_depth" }),
                        compilation_options: Default::default(),
                        targets: &signature.targets(u8::from(kind == ClearKind::Color), wgpu::ColorWrites::ALL, None),
                    }),
                    multiview_mask: None,
                    cache: None,
                });
                Ok(Rc::new(ClearPipeline { raw, layout }))
            })?;
            // Avoid retaining the product of target formats, sparse locations
            // and all 255 nonzero masks. Prepared commands pin in-flight entries.
            if self.clears.len() == 64 {
                self.clears.clear();
            }
            self.clears.insert(key, pipeline.clone());
            pipeline
        };
        let mut bytes = [0u8; 32];
        for (target, number) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(color.into_iter().chain([value, 0., 0., 0.])) {
            target.copy_from_slice(&number.to_le_bytes());
        }
        let buffer = self.upload_buffer(&bytes, wgpu::BufferUsages::UNIFORM, "neocogi.gpu.clear.value");
        self.uploads.push(Upload::Clear { _buffer: buffer.clone() });
        let group = self.core.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("neocogi.gpu.clear.bindings"),
            layout: &pipeline.layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        Ok(PreparedCommand::Clear {
            pipeline,
            group,
            _buffer: buffer,
            clip,
            reference,
        })
    }

    /// Records complete native state into a host-owned load/store pass with no foreign callbacks.
    pub(in crate::gpu::backends::wgpu) fn record<'pass>(
        &'pass self,
        pass: &mut wgpu::RenderPass<'pass>,
        block: &'pass PreparedBlock,
        logical: Size,
        physical: Size,
    ) -> Result<(), String> {
        for (_position, command) in block.0.commands.iter().enumerate() {
            let clip = match command {
                PreparedCommand::Draw(draw) => draw.clip,
                PreparedCommand::Clear { clip, .. } => *clip,
            };
            let Some(clip) = physical_rect(clip, logical, physical).map_err(|error| error.to_string())? else {
                continue;
            };
            pass.set_scissor_rect(clip.x, clip.y, clip.width, clip.height);
            match command {
                PreparedCommand::Clear { pipeline, group, reference, .. } => {
                    pass.set_pipeline(&pipeline.raw);
                    if let Some(value) = reference {
                        pass.set_stencil_reference(u32::from(*value));
                    }
                    pass.set_bind_group(0, group, &[]);
                    pass.set_viewport(0., 0., physical.width as f32, physical.height as f32, 0., 1.);
                    pass.draw(0..3, 0..1);
                }
                PreparedCommand::Draw(draw) => {
                    let Some(view) = physical_rect(draw.viewport, logical, physical).map_err(|error| error.to_string())? else {
                        continue;
                    };
                    pass.set_pipeline(&draw.pipeline.raw);
                    // The next draw or clear restores its own accepted clip.
                    if draw.pipeline.discard {
                        pass.set_scissor_rect(0, 0, 0, 0);
                    }
                    pass.set_blend_constant(draw.pipeline.constant);
                    if let Some(value) = draw.pipeline.reference {
                        pass.set_stencil_reference(value);
                    }
                    pass.set_viewport(
                        view.x as f32,
                        view.y as f32,
                        view.width as f32,
                        view.height as f32,
                        draw.pipeline.range[0],
                        draw.pipeline.range[1],
                    );
                    for (index, group) in draw.groups.iter().enumerate() {
                        pass.set_bind_group(index as u32, group, &[]);
                    }
                    for (slot, buffer, offset) in &draw.vertices {
                        pass.set_vertex_buffer(*slot, buffer.raw.slice(*offset..));
                    }
                    let query = block.0.queries.as_ref().and_then(|q| q.slots.index(_position));
                    if let Some(slot) = query {
                        pass.begin_occlusion_query(slot);
                    }
                    match draw.range {
                        DrawRange::Vertices { first, count, instances } => pass.draw(first..first + count, 0..instances),
                        DrawRange::Indices { first, count, instances } => {
                            let (buffer, format) = draw.index.as_ref().ok_or("missing prepared index binding")?;
                            pass.set_index_buffer(buffer.raw.slice(..), *format);
                            pass.draw_indexed(first..first + count, 0, 0..instances);
                        }
                    }
                    if query.is_some() {
                        pass.end_occlusion_query();
                    }
                }
            }
        }
        Ok(())
    }

    /// Reject foreign-device or incompatible target blocks before attachment recording/submission.
    pub(in crate::gpu::backends::wgpu) fn admit(&self, block: &PreparedBlock, signature: Signature) -> Result<(), String> {
        self.core.check()?;
        if Rc::ptr_eq(&self.core, &block.0.core) && block.0.signature == signature {
            Ok(())
        } else {
            Err("prepared WGPU block belongs to another device or target".into())
        }
    }

    /// Both clear-only attachments and draw resources follow the actual ordered completion signal.
    #[cfg(test)]
    pub(in crate::gpu::backends::wgpu) fn submitted(&mut self, blocks: Vec<PreparedBlock>, attachments: Vec<Rc<Image>>) {
        let done = Arc::new(AtomicUsize::new(1));
        let callback = done.clone();
        self.core.queue.on_submitted_work_done(move || {
            callback.fetch_sub(1, Ordering::Release);
        });
        self.submitted.push(Submitted {
            completion: Completion::Pending(done),
            _blocks: blocks,
            _uploads: Vec::new(),
            _capacity: Vec::new(),
            _attachments: attachments,
        });
    }
}

impl Drop for Executor {
    /// Final native wait precedes the release of byte/capacity receipts and native handle owners.
    fn drop(&mut self) {
        let _ = self.finish_uploads(Vec::new());
        let _ = self.core.device.poll(wgpu::PollType::wait_indefinitely());
        self.uploads.clear();
        self.submitted.clear();
        self.initializations.clear();
        self.clears.clear();
        self.drain();
    }
}

/// Internal shader uses uniform depth in clip space and produces one exact replacement color.
const CLEAR_SHADER: &str = r#"
struct Values { color:vec4<f32>, params:vec4<f32> }
@group(0) @binding(0) var<uniform> values:Values;
@vertex fn vs(@builtin(vertex_index) i:u32) -> @builtin(position) vec4<f32> {
    let p = array<vec2<f32>,3>(vec2(-1.,-1.),vec2(3.,-1.),vec2(-1.,3.));
    return vec4(p[i],values.params.x,1.);
}
@fragment fn fs() -> @location(0) vec4<f32> { return values.color; }
@fragment fn fs_depth() {}
"#;

/// Stage-separated texture groups are fixed by the portable shader profile.
fn texture_group(stage: GpuShaderStage) -> u32 {
    if stage == GpuShaderStage::Vertex { 0 } else { 2 }
}
/// Stage-separated uniform groups are fixed by the portable shader profile.
fn uniform_group(stage: GpuShaderStage) -> u32 {
    texture_group(stage) + 1
}
/// Converts one validated address mode.
fn address(value: GpuAddressMode) -> wgpu::AddressMode {
    match value {
        GpuAddressMode::Clamp => wgpu::AddressMode::ClampToEdge,
        GpuAddressMode::Repeat => wgpu::AddressMode::Repeat,
        _ => wgpu::AddressMode::MirrorRepeat,
    }
}
/// Converts one validated nonmipmapped filter.
fn filter(value: GpuFilter) -> wgpu::FilterMode {
    if value == GpuFilter::Nearest {
        wgpu::FilterMode::Nearest
    } else {
        wgpu::FilterMode::Linear
    }
}
/// Converts every admitted explicit byte format, preserving unsigned integer interpretation.
fn vertex_format(value: crate::gpu::vertex::Format) -> wgpu::VertexFormat {
    match value {
        crate::gpu::vertex::Format::Float32 => wgpu::VertexFormat::Float32,
        crate::gpu::vertex::Format::Float32x2 => wgpu::VertexFormat::Float32x2,
        crate::gpu::vertex::Format::Float32x3 => wgpu::VertexFormat::Float32x3,
        crate::gpu::vertex::Format::Float32x4 => wgpu::VertexFormat::Float32x4,
        crate::gpu::vertex::Format::Uint32 => wgpu::VertexFormat::Uint32,
        crate::gpu::vertex::Format::Uint32x2 => wgpu::VertexFormat::Uint32x2,
        crate::gpu::vertex::Format::Uint32x3 => wgpu::VertexFormat::Uint32x3,
        crate::gpu::vertex::Format::Uint32x4 => wgpu::VertexFormat::Uint32x4,
        crate::gpu::vertex::Format::Sint32 => wgpu::VertexFormat::Sint32,
        crate::gpu::vertex::Format::Sint32x2 => wgpu::VertexFormat::Sint32x2,
        crate::gpu::vertex::Format::Sint32x3 => wgpu::VertexFormat::Sint32x3,
        crate::gpu::vertex::Format::Sint32x4 => wgpu::VertexFormat::Sint32x4,
        crate::gpu::vertex::Format::Unorm8x4 => wgpu::VertexFormat::Unorm8x4,
    }
}
/// Converts the validated complete depth predicate.
fn compare(value: GpuCompare) -> wgpu::CompareFunction {
    match value {
        GpuCompare::Never => wgpu::CompareFunction::Never,
        GpuCompare::Less => wgpu::CompareFunction::Less,
        GpuCompare::Equal => wgpu::CompareFunction::Equal,
        GpuCompare::LessEqual => wgpu::CompareFunction::LessEqual,
        GpuCompare::Greater => wgpu::CompareFunction::Greater,
        GpuCompare::NotEqual => wgpu::CompareFunction::NotEqual,
        GpuCompare::GreaterEqual => wgpu::CompareFunction::GreaterEqual,
        _ => wgpu::CompareFunction::Always,
    }
}
/// Converts one validated source/destination blend factor.
fn factor(value: GpuBlendFactor) -> wgpu::BlendFactor {
    match value {
        GpuBlendFactor::Zero => wgpu::BlendFactor::Zero,
        GpuBlendFactor::One => wgpu::BlendFactor::One,
        GpuBlendFactor::SrcColor => wgpu::BlendFactor::Src,
        GpuBlendFactor::OneMinusSrcColor => wgpu::BlendFactor::OneMinusSrc,
        GpuBlendFactor::DstColor => wgpu::BlendFactor::Dst,
        GpuBlendFactor::OneMinusDstColor => wgpu::BlendFactor::OneMinusDst,
        GpuBlendFactor::SrcAlpha => wgpu::BlendFactor::SrcAlpha,
        GpuBlendFactor::OneMinusSrcAlpha => wgpu::BlendFactor::OneMinusSrcAlpha,
        GpuBlendFactor::DstAlpha => wgpu::BlendFactor::DstAlpha,
        GpuBlendFactor::ConstantColor => wgpu::BlendFactor::Constant,
        GpuBlendFactor::OneMinusConstantColor => wgpu::BlendFactor::OneMinusConstant,
        GpuBlendFactor::ConstantAlpha => wgpu::BlendFactor::Constant,
        GpuBlendFactor::OneMinusConstantAlpha => wgpu::BlendFactor::OneMinusConstant,
        GpuBlendFactor::SrcAlphaSaturate => wgpu::BlendFactor::SrcAlphaSaturated,
        _ => wgpu::BlendFactor::OneMinusDstAlpha,
    }
}
/// Converts the active equation; WebGPU requires One factors for unscaled min/max.
fn component(value: GpuBlendEquation) -> wgpu::BlendComponent {
    let (src_factor, dst_factor, operation) = match value {
        GpuBlendEquation::Add { src, dst } => (factor(src), factor(dst), wgpu::BlendOperation::Add),
        GpuBlendEquation::Subtract { src, dst } => (factor(src), factor(dst), wgpu::BlendOperation::Subtract),
        GpuBlendEquation::ReverseSubtract { src, dst } => (factor(src), factor(dst), wgpu::BlendOperation::ReverseSubtract),
        GpuBlendEquation::Min => (wgpu::BlendFactor::One, wgpu::BlendFactor::One, wgpu::BlendOperation::Min),
        GpuBlendEquation::Max => (wgpu::BlendFactor::One, wgpu::BlendFactor::One, wgpu::BlendOperation::Max),
    };
    wgpu::BlendComponent { src_factor, dst_factor, operation }
}

/// Expose only formats the device can represent exactly. For a stencil-only
/// target the physical depth precision is private and never observed.
fn attachment_format(format: GpuTextureFormat) -> Option<wgpu::TextureFormat> {
    match format {
        GpuTextureFormat::Stencil8 => Some(wgpu::TextureFormat::Depth24PlusStencil8),
        GpuTextureFormat::Depth32FloatStencil8 => Some(wgpu::TextureFormat::Depth32FloatStencil8),
        _ => sampled_format(format),
    }
}

/// Map the validated eight stencil operations without changing saturation or wrap semantics.
fn stencil_op(op: GpuStencilOp) -> wgpu::StencilOperation {
    use GpuStencilOp as Op;
    match op {
        Op::Keep => wgpu::StencilOperation::Keep,
        Op::Zero => wgpu::StencilOperation::Zero,
        Op::Replace => wgpu::StencilOperation::Replace,
        Op::IncrementClamp => wgpu::StencilOperation::IncrementClamp,
        Op::DecrementClamp => wgpu::StencilOperation::DecrementClamp,
        Op::Invert => wgpu::StencilOperation::Invert,
        Op::IncrementWrap => wgpu::StencilOperation::IncrementWrap,
        Op::DecrementWrap => wgpu::StencilOperation::DecrementWrap,
        _ => unreachable!("validated stencil operation"),
    }
}

/// Only the equivalent effective masks reach wgpu pipeline creation.
fn stencil_state(state: GpuStencilState) -> wgpu::StencilState {
    // wgpu disables stencil testing when both masks vanish. The
    // comparison still matters in ES. With both operands masked to zero
    // it is constant, so use that predicate and keep writes disabled.
    let masked = state.front.read_mask == 0 && state.front.write_mask == 0;
    let face = |s: GpuStencilFace| wgpu::StencilFaceState {
        compare: if masked {
            match s.compare {
                GpuCompare::Always | GpuCompare::Equal | GpuCompare::LessEqual | GpuCompare::GreaterEqual => wgpu::CompareFunction::Always,
                _ => wgpu::CompareFunction::Never,
            }
        } else {
            compare(s.compare)
        },
        fail_op: stencil_op(s.fail),
        depth_fail_op: stencil_op(s.depth_fail),
        pass_op: stencil_op(s.pass),
    };
    wgpu::StencilState {
        front: face(state.front),
        back: face(state.back),
        read_mask: if masked { 255 } else { state.front.read_mask },
        write_mask: state.front.write_mask,
    }
}

impl PreparedBlock {
    /// Attach this occurrence's indices once, before any command owner is cloned.
    pub(crate) fn bind_queries(&mut self, binding: crate::gpu::query::Binding<super::QueryPool>) -> Result<(), crate::gpu::abi::RenderError> {
        Rc::get_mut(&mut self.0).ok_or(crate::gpu::abi::RENDER_E_STATE)?.queries = Some(binding);
        Ok(())
    }
    /// All blocks in an issued pass reference the same native set.
    pub(super) fn query_pool(&self) -> Option<&super::QueryPool> {
        self.0.queries.as_ref().map(|queries| queries.pool.as_ref())
    }
}

/// Buffer copies require four-byte offsets and lengths. Recover neighboring
/// bytes from this exact snapshot and zero only the final allocation padding.
/// All input lengths are bounded by the renderer's linear resource limit.
fn write_aligned(bytes: &[u8], dirty: std::ops::Range<usize>, mut write: impl FnMut(u64, &[u8])) {
    if dirty.start == dirty.end {
        return;
    }
    let start = dirty.start & !3;
    let end = dirty.end.next_multiple_of(4);
    let full = end.min(bytes.len() & !3);
    if start < full {
        write(start as u64, &bytes[start..full]);
    }
    if full < end {
        let mut tail = [0; 4];
        tail[..bytes.len() - full].copy_from_slice(&bytes[full..]);
        write(full as u64, &tail);
    }
}

/// Every misaligned prefix and suffix must preserve neighboring logical bytes.
#[test]
fn aligned_updates_preserve_neighbors_and_only_pad_the_last_word() {
    for len in 1usize..=17 {
        let bytes: Vec<u8> = (1..=len as u8).collect();
        for start in 0..=len {
            for end in start..=len {
                let mut actual = [0xff; 20];
                let mut expected = actual;
                if start < end {
                    let low = start & !3;
                    let high = end.next_multiple_of(4);
                    expected[low..high].fill(0);
                    expected[low..high.min(len)].copy_from_slice(&bytes[low..high.min(len)]);
                }
                write_aligned(&bytes, start..end, |offset, data| {
                    assert!(offset.is_multiple_of(4) && data.len().is_multiple_of(4));
                    actual[offset as usize..][..data.len()].copy_from_slice(data);
                });
                assert_eq!(actual, expected);
            }
        }
    }
}
