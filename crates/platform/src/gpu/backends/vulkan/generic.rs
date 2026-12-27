//! Direct Vulkan realization of the shared immutable graphics vocabulary.
//! Native allocations retain a narrow device core and opaque accounting, without source versions.
use crate::gpu::{command::IndexFormat, resource::LinearRole};
use ash::{Entry, vk};
#[cfg(feature = "extended-rendering")]
pub(super) mod feedback;
#[cfg(feature = "extended-rendering")]
pub(super) mod readback;
#[cfg(feature = "extended-rendering")]
mod stencil;
use crate::gpu::{
    abi::*,
    command::{DrawRange, CommandCharge},
    resource::BackingCharge,
    native::NativeResources,
    scope::physical_rect,
};
use crate::gpu::resource_guard::ResourceGuard;
use std::{
    cell::Cell,
    ops::Deref,
    ptr::NonNull,
    sync::mpsc::{self, Sender, Receiver, SendError},
    ffi::CString,
    rc::Rc,
};

/// Exact native storage for a canonical color payload.
pub(super) fn sampled_format(format: GpuTextureFormat) -> Option<vk::Format> {
    Some(match format {
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgb8Unorm => vk::Format::R8G8B8_UNORM,
        GpuTextureFormat::Rgba8Unorm => vk::Format::R8G8B8A8_UNORM,
        GpuTextureFormat::Rgba8Srgb => vk::Format::R8G8B8A8_SRGB,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::EacR11Unorm => vk::Format::EAC_R11_UNORM_BLOCK,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::EacR11Snorm => vk::Format::EAC_R11_SNORM_BLOCK,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::EacRg11Unorm => vk::Format::EAC_R11G11_UNORM_BLOCK,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::EacRg11Snorm => vk::Format::EAC_R11G11_SNORM_BLOCK,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Etc2Rgb8Unorm => vk::Format::ETC2_R8G8B8_UNORM_BLOCK,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Etc2Rgb8Srgb => vk::Format::ETC2_R8G8B8_SRGB_BLOCK,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Etc2Rgb8A1Unorm => vk::Format::ETC2_R8G8B8A1_UNORM_BLOCK,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Etc2Rgb8A1Srgb => vk::Format::ETC2_R8G8B8A1_SRGB_BLOCK,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Etc2Rgba8Unorm => vk::Format::ETC2_R8G8B8A8_UNORM_BLOCK,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Etc2Rgba8Srgb => vk::Format::ETC2_R8G8B8A8_SRGB_BLOCK,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::R8Sint => vk::Format::R8_SINT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::R8Uint => vk::Format::R8_UINT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::R16Sint => vk::Format::R16_SINT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::R16Uint => vk::Format::R16_UINT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::R32Sint => vk::Format::R32_SINT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::R32Uint => vk::Format::R32_UINT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rg8Sint => vk::Format::R8G8_SINT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rg8Uint => vk::Format::R8G8_UINT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rg16Sint => vk::Format::R16G16_SINT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rg16Uint => vk::Format::R16G16_UINT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rg32Sint => vk::Format::R32G32_SINT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rg32Uint => vk::Format::R32G32_UINT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgba8Sint => vk::Format::R8G8B8A8_SINT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgba8Uint => vk::Format::R8G8B8A8_UINT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgba16Sint => vk::Format::R16G16B16A16_SINT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgba16Uint => vk::Format::R16G16B16A16_UINT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgba32Sint => vk::Format::R32G32B32A32_SINT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgba32Uint => vk::Format::R32G32B32A32_UINT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgb10A2Uint => vk::Format::A2B10G10R10_UINT_PACK32,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Depth16Unorm => vk::Format::D16_UNORM,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Depth24Unorm => vk::Format::X8_D24_UNORM_PACK32,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Depth32Float => vk::Format::D32_SFLOAT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Depth24Stencil8 | GpuTextureFormat::Stencil8 => vk::Format::D24_UNORM_S8_UINT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Depth32FloatStencil8 => vk::Format::D32_SFLOAT_S8_UINT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::R8Unorm => vk::Format::R8_UNORM,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rg8Unorm => vk::Format::R8G8_UNORM,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::R8Snorm => vk::Format::R8_SNORM,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rg8Snorm => vk::Format::R8G8_SNORM,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgba8Snorm => vk::Format::R8G8B8A8_SNORM,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::R16Float => vk::Format::R16_SFLOAT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rg16Float => vk::Format::R16G16_SFLOAT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgba16Float => vk::Format::R16G16B16A16_SFLOAT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::R32Float => vk::Format::R32_SFLOAT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rg32Float => vk::Format::R32G32_SFLOAT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgba32Float => vk::Format::R32G32B32A32_SFLOAT,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgb565Unorm => vk::Format::R5G6B5_UNORM_PACK16,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgba4Unorm => vk::Format::R4G4B4A4_UNORM_PACK16,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgb5A1Unorm => vk::Format::R5G5B5A1_UNORM_PACK16,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgb10A2Unorm => vk::Format::A2B10G10R10_UNORM_PACK32,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::R11G11B10Float => vk::Format::B10G11R11_UFLOAT_PACK32,
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgb9E5Float => vk::Format::E5B9G9R9_UFLOAT_PACK32,
        _ => return None,
    })
}

type Block = crate::gpu::record::Block<Backend>;
type Command = crate::gpu::command::Command<Backend>;
type Draw = crate::gpu::command::Draw<Backend>;
type BufferVersion = crate::gpu::resource::BufferVersion<Backend>;
type TextureVersion = crate::gpu::resource::TextureVersion<Backend>;
type SamplerVersion = crate::gpu::resource::SamplerVersion<Backend>;
type PipelineVersion = crate::gpu::resource::PipelineVersion<Backend>;
/// Statically selected concrete Vulkan resource family.
pub struct Backend;
/// Exclusive native construction capability; render-pass compatibility comes only from the host.
pub struct Preparation<'a> {
    /// Exclusive existing driver; native construction never borrows a foreign capability.
    executor: &'a mut Executor,
    /// Host-selected compatible render pass, borrowed only for native pipeline construction.
    pass: vk::RenderPass,
}
/// Each texture consumes two descriptors. Reserve four color outputs
/// against the fragment resource budget and one private block per stage.
#[cfg(feature = "extended-rendering")]
fn descriptor_limits(l: &vk::PhysicalDeviceLimits) -> crate::render::shader::BindingLimits {
    let profile = crate::render::shader::BindingLimits::profile(true);
    let stage = l.max_per_stage_resources.saturating_sub(4);
    let uniforms = l
        .max_per_stage_descriptor_uniform_buffers
        .min(l.max_descriptor_set_uniform_buffers / 2)
        .min(stage)
        .saturating_sub(1)
        .min(profile.uniforms);
    let textures = l
        .max_per_stage_descriptor_samplers
        .min(l.max_per_stage_descriptor_sampled_images)
        .min(l.max_descriptor_set_samplers / 2)
        .min(l.max_descriptor_set_sampled_images / 2)
        .min(stage.saturating_sub(uniforms + 1) / 2)
        .min(profile.textures);
    crate::render::shader::BindingLimits { textures, uniforms }
}

/// Request only features used by the active rendering profile. Keep
/// the selected bits with the device so limits reflect what was enabled.
pub(super) fn device_features(_instance: &ash::Instance, _physical: vk::PhysicalDevice) -> vk::PhysicalDeviceFeatures {
    let features = vk::PhysicalDeviceFeatures::default();
    #[cfg(feature = "extended-rendering")]
    // SAFETY: bootstrap selected this physical device on the live instance.
    let supported = unsafe { _instance.get_physical_device_features(_physical) };
    #[cfg(feature = "extended-rendering")]
    let features = features
        .independent_blend(supported.independent_blend == vk::TRUE)
        .wide_lines(supported.wide_lines == vk::TRUE)
        .large_points(supported.large_points == vk::TRUE)
        .texture_compression_etc2(supported.texture_compression_etc2 == vk::TRUE);
    features
}

/// Depth-stencil sampling always exposes only depth. Barriers still
/// cover both aspects on Vulkan 1.1, even during a depth-only read.
fn image_aspects(_format: GpuTextureFormat) -> (vk::ImageAspectFlags, vk::ImageAspectFlags) {
    use vk::ImageAspectFlags as A;
    #[cfg(feature = "extended-rendering")]
    match _format.info().expect("validated image encoding").class {
        GpuTextureClass::Depth => return (A::DEPTH, A::DEPTH),
        GpuTextureClass::DepthStencil => return (A::DEPTH, A::DEPTH | A::STENCIL),
        _ => {}
    }
    (A::COLOR, A::COLOR)
}

/// Vulkan addresses volume slices through depth and array or cube
/// slices through layers. Derive both the view and allocation from the
/// same shape used for probing and recording transitions.
#[derive(Clone, Copy)]
struct ImageShape {
    /// Sample count of the physical allocation.
    samples: vk::SampleCountFlags,
    /// Logical target selected by the declaration.
    dimension: GpuTextureDimension,
    /// Width, height and spatial depth at the base level.
    extent: vk::Extent3D,
    /// Physical layer count, including all six faces of a cube.
    layers: u32,
    /// Allocated levels, shared by the image and its full view.
    mips: u32,
}

impl ImageShape {
    /// Single-layer render targets, imported images and surface probes.
    fn planar(width: u32, height: u32) -> Self {
        Self {
            samples: vk::SampleCountFlags::TYPE_1,
            dimension: GpuTextureDimension::D2,
            extent: vk::Extent3D { width, height, depth: 1 },
            layers: 1,
            mips: 1,
        }
    }

    /// Split spatial and array dimensions once for an entire chain.
    fn from_desc(desc: GpuTextureDesc) -> Self {
        let mut shape = Self::planar(desc.width, desc.height);
        shape.mips = desc.mip_count;
        if cfg!(feature = "extended-rendering") {
            shape.dimension = desc.dimension;
            if desc.dimension == GpuTextureDimension::D3 {
                shape.extent.depth = desc.depth_or_layers;
            } else {
                shape.layers = desc.depth_or_layers;
            }
        }
        shape
    }

    /// A cube is a 2D image with six layers and an explicit creation flag.
    fn layout(dimension: GpuTextureDimension) -> (vk::ImageType, vk::ImageViewType, vk::ImageCreateFlags) {
        use GpuTextureDimension as D;
        use vk::{ImageType as Image, ImageViewType as View, ImageCreateFlags as Flags};
        match dimension {
            D::Cube => (Image::TYPE_2D, View::CUBE, Flags::CUBE_COMPATIBLE),
            D::D2Array => (Image::TYPE_2D, View::TYPE_2D_ARRAY, Flags::empty()),
            D::D3 => (Image::TYPE_3D, View::TYPE_3D, Flags::empty()),
            _ => (Image::TYPE_2D, View::TYPE_2D, Flags::empty()),
        }
    }
}

impl NativeResources for Backend {
    #[cfg(feature = "extended-rendering")]
    fn render_extent(core: &Self::Core) -> [u32; 2] {
        Self::attachment_limits(core, GpuTextureFormat::Rgba8Unorm).map_or([0; 2], |color| color.extent)
    }

    #[cfg(feature = "extended-rendering")]
    fn attachment_limits(core: &Self::Core, format: GpuTextureFormat) -> Option<crate::gpu::native::AttachmentLimits> {
        let mut color = crate::gpu::native::AttachmentLimits::new(format, core.framebuffer_extent())?;
        let native = sampled_format(format)?;
        let depth = !format.info().ok()?.color_renderable;
        let mut required = if depth {
            vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT
        } else {
            vk::FormatFeatureFlags::COLOR_ATTACHMENT
        } | vk::FormatFeatureFlags::SAMPLED_IMAGE
            | vk::FormatFeatureFlags::TRANSFER_SRC
            | vk::FormatFeatureFlags::TRANSFER_DST;
        if color.blend {
            required |= vk::FormatFeatureFlags::COLOR_ATTACHMENT_BLEND | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR;
        }
        // SAFETY: both queries target the live instance's selected physical
        // device and use the exact flags required by the private destinations.
        let properties = unsafe {
            let flags = core
                .instance
                .get_physical_device_format_properties(core.physical, native)
                .optimal_tiling_features;
            if !flags.contains(required) {
                return None;
            }
            color.depth_blit_regions = depth && flags.contains(vk::FormatFeatureFlags::BLIT_SRC | vk::FormatFeatureFlags::BLIT_DST);
            core.instance.get_physical_device_image_format_properties(
                core.physical,
                native,
                vk::ImageType::TYPE_2D,
                vk::ImageTiling::OPTIMAL,
                if depth { super::depth_usage() } else { super::output_usage() },
                vk::ImageCreateFlags::empty(),
            )
        };
        let properties = properties.ok()?;
        if properties.max_array_layers == 0
            || properties.max_mip_levels == 0
            || properties.max_extent.depth == 0
            || !properties.sample_counts.contains(vk::SampleCountFlags::TYPE_1)
        {
            return None;
        }
        let [w, h] = color.extent;
        color.extent = [w.min(properties.max_extent.width), h.min(properties.max_extent.height)];
        let limits = &core.limits;
        let samples = match format.info().ok()?.class {
            GpuTextureClass::Depth => limits.framebuffer_depth_sample_counts,
            GpuTextureClass::DepthStencil | GpuTextureClass::Stencil => limits.framebuffer_depth_sample_counts & limits.framebuffer_stencil_sample_counts,
            GpuTextureClass::Float => limits.framebuffer_color_sample_counts,
            _ => vk::SampleCountFlags::empty(),
        };
        if samples.contains(vk::SampleCountFlags::TYPE_4) {
            // SAFETY: this read-only query uses exactly the usage of the
            // transient color or depth allocation, without sampling or copies.
            let properties = unsafe {
                core.instance.get_physical_device_image_format_properties(
                    core.physical,
                    native,
                    vk::ImageType::TYPE_2D,
                    vk::ImageTiling::OPTIMAL,
                    if depth {
                        vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT
                    } else {
                        vk::ImageUsageFlags::COLOR_ATTACHMENT
                    },
                    vk::ImageCreateFlags::empty(),
                )
            };
            if let Ok(ms) = properties
                && ms.sample_counts.contains(vk::SampleCountFlags::TYPE_4)
            {
                color.multisample_extent = [color.extent[0].min(ms.max_extent.width), color.extent[1].min(ms.max_extent.height)];
            }
        }
        Some(color)
    }

    #[cfg(feature = "extended-rendering")]
    fn texture_limits(core: &Self::Core) -> [u32; 3] {
        [
            core.limits.max_image_dimension_cube,
            core.limits.max_image_dimension3_d,
            core.limits.max_image_array_layers,
        ]
    }

    #[cfg(feature = "extended-rendering")]
    fn sampled_limits(core: &Self::Core, format: GpuTextureFormat, dimension: GpuTextureDimension) -> Option<[u32; 4]> {
        let (image, _, create) = ImageShape::layout(dimension);
        let info = format.info().ok()?;
        if info.compressed() && !core.etc2 {
            return None;
        }
        let linear = info.filterable;
        let format = sampled_format(format)?;
        let usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST;
        // SAFETY: Both read-only queries use the physical device of
        // the live instance. Probe exactly the flags used for allocation.
        let (flags, properties) = unsafe {
            let flags = core
                .instance
                .get_physical_device_format_properties(core.physical, format)
                .optimal_tiling_features;
            let properties = core
                .instance
                .get_physical_device_image_format_properties(core.physical, format, image, vk::ImageTiling::OPTIMAL, usage, create)
                .ok()?;
            (flags, properties)
        };
        if !flags.contains(vk::FormatFeatureFlags::SAMPLED_IMAGE | vk::FormatFeatureFlags::TRANSFER_DST)
            || (linear && !flags.contains(vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR))
            || !properties.sample_counts.contains(vk::SampleCountFlags::TYPE_1)
        {
            return None;
        }
        let slices = if dimension == GpuTextureDimension::D3 {
            properties.max_extent.depth
        } else {
            properties.max_array_layers
        };
        Some([properties.max_extent.width, properties.max_extent.height, slices, properties.max_mip_levels])
    }

    #[cfg(feature = "extended-rendering")]
    fn binding_limits(core: &Self::Core) -> crate::render::shader::BindingLimits {
        descriptor_limits(&core.limits)
    }
    #[cfg(feature = "extended-rendering")]
    fn color_targets(core: &Self::Core) -> u32 {
        if core.independent_blend {
            core.limits.max_color_attachments.min(core.limits.max_fragment_output_attachments)
        } else {
            1
        }
    }
    #[cfg(feature = "extended-rendering")]
    fn line_widths(core: &Self::Core) -> [f32; 2] {
        if !core.wide_lines {
            return [1.; 2];
        }
        // Some drivers include zero. Report the first positive hardware
        // step so every advertised width passes the public admission check.
        let [min, max] = core.limits.line_width_range;
        let step = core.limits.line_width_granularity;
        [
            if min > 0. {
                min
            } else if step > 0. {
                step.min(1.)
            } else {
                1.
            },
            max,
        ]
    }
    #[cfg(feature = "extended-rendering")]
    fn point_sizes(core: &Self::Core) -> [f32; 2] {
        if core.large_points { core.limits.point_size_range } else { [1.0; 2] }
    }
    fn interstage_components(core: &Self::Core) -> (u32, u32) {
        (core.limits.max_vertex_output_components, core.limits.max_fragment_input_components)
    }
    #[cfg(feature = "extended-rendering")]
    fn first_provoking(_core: &Self::Core) -> bool {
        true
    }
    fn shader_target(_core: &Self::Core) -> crate::render::shader::ShaderTarget {
        crate::render::shader::ShaderTarget::SpirV
    }
    type Core = Core;
    type Buffer = Buffer;
    type Image = Texture;
    type Sampler = Sampler;
    type Pipeline = Pipeline;
    type PipelineKey = Signature;
    type Preparation<'a> = Preparation<'a>;
    #[cfg(feature = "extended-rendering")]
    fn transform_feedback(core: &Core) -> bool {
        core.feedback.is_some()
    }
    fn storage_available(core: &Core) -> Result<(), String> {
        core.check()
    }
    fn core<'a>(preparation: &'a Preparation<'_>) -> &'a Rc<Core> {
        &preparation.executor.core
    }
    fn check(preparation: &mut Preparation<'_>) -> Result<(), String> {
        if preparation.executor.unusable() {
            Err("Vulkan executor is unavailable".into())
        } else {
            preparation.executor.core.check()
        }
    }
    fn image_core(image: &Texture) -> &Rc<Core> {
        &image.native.core
    }
    #[cfg(feature = "extended-rendering")]
    fn image_format(image: &Texture) -> GpuTextureFormat {
        image.format
    }
    fn image_size(image: &Texture) -> Size {
        image.size
    }
    fn buffer(source: &BufferVersion, preparation: &mut Preparation<'_>) -> Result<Rc<Buffer>, String> {
        preparation.executor.buffer(source)
    }
    /// Exclusive logical/native slot admission permits updating this mapped capacity.
    fn update_buffer(source: &BufferVersion, native: &Rc<Buffer>, preparation: &mut Preparation<'_>) -> Result<(), String> {
        Self::check(preparation)?;
        let range = source.dirty_range();
        native.allocation.patch(range.start, &source.bytes().as_slice()[range])
    }
    /// Images retain their actual handle and reusable upload allocation.
    fn update_image(source: &TextureVersion, native: &Rc<Texture>, preparation: &mut Preparation<'_>) -> Result<(), String> {
        preparation.executor.update_image(source, native)
    }
    fn sampler(source: &SamplerVersion, preparation: &mut Preparation<'_>) -> Result<Rc<Sampler>, String> {
        preparation.executor.sampler(source)
    }
    fn pipeline(source: &PipelineVersion, key: &Signature, preparation: &mut Preparation<'_>) -> Result<Rc<Pipeline>, String> {
        preparation.executor.pipeline(source, preparation.pass, *key)
    }
    fn image(source: &TextureVersion, preparation: &mut Preparation<'_>) -> Result<Rc<Texture>, String> {
        if let Some(image) = source.imported_image() {
            return Ok(image.clone());
        }
        let (desc, bytes) = source.upload_pixels()?;
        preparation.executor.create_buffer_image(
            desc,
            sampled_format(desc.format).ok_or("unsupported sampled texture encoding")?,
            &bytes,
            Some(source.receipt()),
        )
    }
}
/// Complete owned packets contain no logical source, domain, driver or producer endpoint.
pub(in crate::gpu::backends::vulkan) enum Retirement {
    /// Vertex/index/uniform storage and its opaque receipt.
    Buffer(BufferAllocation),
    /// Exclusive descriptor capacity after its final prepared/completion owner ends.
    Pool(PoolAllocation),
    /// Independent native sampling state.
    Sampler(SamplerAllocation),
    /// One target-compatible executable and dependency receipts.
    Pipeline(PipelineAllocation),
    /// Shared immutable native pixels and original allocation charge.
    Texture(TextureAllocation),
    /// Native framebuffer and its sender-free raw image owner.
    Framebuffer(super::FramebufferAllocation),
}
impl Retirement {
    /// Exhaustively destroy the returned/drained owned packet; payloads contain no producer.
    pub(in crate::gpu::backends::vulkan) fn discard(self) {
        match self {
            Self::Buffer(value) => drop(value),
            Self::Pool(value) => drop(value),
            Self::Sampler(value) => drop(value),
            Self::Pipeline(value) => drop(value),
            Self::Texture(value) => drop(value),
            Self::Framebuffer(value) => drop(value),
        }
    }
}
macro_rules! notifying {
    ($name:ident,$allocation:ident) => {
        /// Native last-owner notification; the owned packet itself contains no producer back-edge.
        pub struct $name {
            /// Taken once; the notifying wrapper and producer never enter the packet.
            owner: Option<$allocation>,
            /// Producer exists only on this native backing; disconnected sends recover ownership.
            retired: Sender<Retirement>,
        }
        impl Deref for $name {
            type Target = $allocation;
            fn deref(&self) -> &$allocation {
                self.owner.as_ref().expect("live native backing")
            }
        }
        impl Drop for $name {
            fn drop(&mut self) {
                if let Some(owner) = self.owner.take()
                    && let Err(SendError(packet)) = self.retired.send(Retirement::$name(owner))
                {
                    packet.discard();
                }
            }
        }
    };
}

/// Raw device/instance ownership is independent of presentation, caches and resource groups.
pub struct Core {
    /// A native device-loss observation permanently invalidates every old slot.
    lost: Cell<bool>,
    /// Extension dispatch exists only after feature and property checks.
    #[cfg(feature = "extended-rendering")]
    feedback: Option<feedback::Dispatch>,
    /// Loader must remain live until instance and device destruction completes.
    _entry: Entry,
    /// Parent of the logical device; no swapchain or cache is owned here.
    instance: ash::Instance,
    /// Shared native dispatch and allocation owner, never a drawing capability.
    pub(in crate::gpu::backends::vulkan) device: ash::Device,
    /// Query handle and immutable native limits belong to this exact logical device.
    physical: vk::PhysicalDevice,
    /// Logical byte/resource budgets cannot replace Vulkan's per-device validity limits.
    limits: vk::PhysicalDeviceLimits,
    /// Distinct write masks preserve active slots without a shader output.
    #[cfg(feature = "extended-rendering")]
    independent_blend: bool,
    /// Whether device creation enabled widths other than one.
    #[cfg(feature = "extended-rendering")]
    wide_lines: bool,
    /// Large points were explicitly enabled at logical device creation.
    #[cfg(feature = "extended-rendering")]
    large_points: bool,
    /// Enabled at logical device creation, independently of per-format flags.
    #[cfg(feature = "extended-rendering")]
    etc2: bool,
    /// Counts every allocation on this device, including host UI and ordinary images.
    memory_count: Cell<u32>,
    /// Count is conservative if the driver interns identical sampler descriptors.
    sampler_count: Cell<u32>,
    /// Physical memory types used for explicit host/device allocations.
    memory: vk::PhysicalDeviceMemoryProperties,
    /// Preparation uploads and final graphics use this same queue.
    pub(super) queue: vk::Queue,
    /// Graphics family determines the executor's transient upload command pool.
    pub(super) family: u32,
}
impl Core {
    /// Authoritative device-loss observation shared with every immutable resource slot.
    pub(super) fn check(&self) -> Result<(), String> {
        if self.lost.get() { Err("Vulkan device is lost".into()) } else { Ok(()) }
    }
    /// Preserve the original native failure while making actual device loss terminal.
    pub(super) fn failure(&self, context: &str, error: vk::Result) -> String {
        if error == vk::Result::ERROR_DEVICE_LOST {
            self.lost.set(true);
        }
        format!("{context}: {error:?}")
    }
    /// Observe production allocation accounting without exposing mutable counters to tests.
    #[cfg(test)]
    pub(super) fn live_allocations(&self) -> u32 {
        self.memory_count.get()
    }

    /// Teardown cannot free children while completion is uncertain. Device loss permits native
    /// destruction; other wait failures retry rather than pretending that queue use has ended.
    pub(in crate::gpu::backends::vulkan) fn wait_idle(&self) {
        loop {
            match unsafe { self.device.device_wait_idle() } {
                Ok(()) => return,
                Err(vk::Result::ERROR_DEVICE_LOST) => {
                    self.lost.set(true);
                    return;
                }
                Err(_) => std::thread::yield_now(),
            }
        }
    }
    /// Takes native ownership after bootstrap has transferred every handle successfully.
    pub(in crate::gpu::backends::vulkan) fn new(
        entry: Entry,
        instance: ash::Instance,
        physical: vk::PhysicalDevice,
        device: ash::Device,
        family: u32,
        _features: &vk::PhysicalDeviceFeatures,
        #[cfg(feature = "extended-rendering")] feedback: feedback::Support,
    ) -> Rc<Self> {
        // SAFETY: Bootstrap owns a live physical/logical device and requested queue zero.
        let memory = unsafe { instance.get_physical_device_memory_properties(physical) };
        let properties = unsafe { instance.get_physical_device_properties(physical) };
        // Identify the selected physical device, which may differ from the first enumerated GPU.
        #[cfg(any(test, feature = "test-support"))]
        if std::env::var_os("NEOCOGI_REPORT_GPU").is_some() {
            let name = properties.device_name_as_c_str().unwrap_or_default().to_string_lossy();
            eprintln!(
                "Vulkan device={name} vendor={:#x} id={:#x} driver={:#x} api={:#x}",
                properties.vendor_id, properties.device_id, properties.driver_version, properties.api_version
            );
        }
        let limits = properties.limits;
        let queue = unsafe { device.get_device_queue(family, 0) };
        Rc::new(Self {
            lost: Cell::new(false),
            #[cfg(feature = "extended-rendering")]
            feedback: feedback.load(&instance, &device),
            _entry: entry,
            instance,
            device,
            physical,
            limits,
            #[cfg(feature = "extended-rendering")]
            independent_blend: _features.independent_blend == vk::TRUE,
            #[cfg(feature = "extended-rendering")]
            wide_lines: _features.wide_lines == vk::TRUE,
            #[cfg(feature = "extended-rendering")]
            large_points: _features.large_points == vk::TRUE,
            #[cfg(feature = "extended-rendering")]
            etc2: _features.texture_compression_etc2 == vk::TRUE,
            memory_count: Cell::new(0),
            sampler_count: Cell::new(0),
            memory,
            queue,
            family,
        })
    }

    /// The per-format and usage checks at image allocation can impose a smaller bound.
    pub(crate) fn max_texture_side(&self) -> u32 {
        self.limits.max_image_dimension2_d
    }
    /// Finds a compatible heap with the requested properties; no caller-provided type index is used.
    fn memory_type(&self, bits: u32, properties: vk::MemoryPropertyFlags) -> Result<u32, String> {
        (0..self.memory.memory_type_count)
            .find(|index| bits & (1 << index) != 0 && self.memory.memory_types[*index as usize].property_flags.contains(properties))
            .ok_or_else(|| format!("no compatible Vulkan memory type for flags 0x{:x}", properties.as_raw()))
    }

    /// Reserve a native object slot before calling Vulkan; failure publishes neither owner nor count.
    pub(in crate::gpu::backends::vulkan) fn allocate(self: &Rc<Self>, info: &vk::MemoryAllocateInfo<'_>) -> Result<Memory, String> {
        let count = self.memory_count.get();
        if count >= self.limits.max_memory_allocation_count {
            return Err("Vulkan device memory allocation count exhausted".into());
        }
        // SAFETY: All callers supply a queried memory type and actual bound-object requirements.
        let raw = unsafe { self.device.allocate_memory(info, None) }.map_err(|error| self.failure("allocate Vulkan memory", error))?;
        self.memory_count.set(count + 1);
        Ok(Memory { core: self.clone(), raw })
    }

    /// Native sampler counts are shared across generic and host-owned graphics resources.
    pub(in crate::gpu::backends::vulkan) fn sampler(self: &Rc<Self>, info: &vk::SamplerCreateInfo<'_>) -> Result<NativeSampler, String> {
        let count = self.sampler_count.get();
        if count >= self.limits.max_sampler_allocation_count {
            return Err("Vulkan sampler allocation count exhausted".into());
        }
        // SAFETY: Callers use normalized descriptors without unenabled optional features.
        let raw = unsafe { self.device.create_sampler(info, None) }.map_err(|error| self.failure("create Vulkan sampler", error))?;
        self.sampler_count.set(count + 1);
        Ok(NativeSampler { core: self.clone(), raw })
    }

    /// Check the exact format and usage and return the supported mip count.
    pub(in crate::gpu::backends::vulkan) fn image_extent(
        &self,
        format: vk::Format,
        width: u32,
        height: u32,
        usage: vk::ImageUsageFlags,
    ) -> Result<u32, String> {
        self.image_levels(format, ImageShape::planar(width, height), usage)
    }

    /// The transfer bit must be supported for optimal swapchain images.
    #[cfg(feature = "extended-rendering")]
    pub(super) fn copy_source(&self, format: vk::Format) -> bool {
        // SAFETY: read-only format query on this core's physical device.
        let props = unsafe { self.instance.get_physical_device_format_properties(self.physical, format) };
        props.optimal_tiling_features.contains(vk::FormatFeatureFlags::TRANSFER_SRC)
    }

    /// Intersect the framebuffer with a full-extent viewport at origin.
    fn framebuffer_extent(&self) -> [u32; 2] {
        let upper = self.limits.viewport_bounds_range[1] as u32;
        let [w, h] = self.limits.max_viewport_dimensions;
        [
            w.min(upper).min(self.limits.max_framebuffer_width),
            h.min(upper).min(self.limits.max_framebuffer_height),
        ]
    }
    /// Recheck the exact image flags and extent at physical allocation.
    fn image_levels(&self, format: vk::Format, shape: ImageShape, usage: vk::ImageUsageFlags) -> Result<u32, String> {
        let (image, _, create) = ImageShape::layout(shape.dimension);
        let vk::Extent3D { width, height, depth } = shape.extent;
        let side = match shape.dimension {
            GpuTextureDimension::D3 => self.limits.max_image_dimension3_d,
            GpuTextureDimension::Cube => self.limits.max_image_dimension_cube,
            _ => self.limits.max_image_dimension2_d,
        };
        if width == 0 || height == 0 || depth == 0 || width.max(height).max(depth) > side || shape.layers > self.limits.max_image_array_layers {
            return Err("Vulkan image dimensions exceed device limits".into());
        }
        let [max_width, max_height] = self.framebuffer_extent();
        if usage.intersects(vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT) && (width > max_width || height > max_height)
        {
            return Err("Vulkan render target exceeds framebuffer or viewport limits".into());
        }
        // SAFETY: This is a read-only capability query for the physical device owning this core.
        let properties = unsafe {
            self.instance
                .get_physical_device_image_format_properties(self.physical, format, image, vk::ImageTiling::OPTIMAL, usage, create)
        }
        .map_err(|error| self.failure("unsupported Vulkan image format/usage", error))?;
        if width > properties.max_extent.width
            || height > properties.max_extent.height
            || depth > properties.max_extent.depth
            || shape.layers > properties.max_array_layers
            || !properties.sample_counts.contains(shape.samples)
        {
            return Err("Vulkan image dimensions or samples exceed format capabilities".into());
        }
        Ok(properties.max_mip_levels)
    }
}

/// A device allocation owns its exact count until actual native memory release.
pub(in crate::gpu::backends::vulkan) struct Memory {
    /// No presentation/cache/domain edge; an escaped native allocation keeps only its device alive.
    core: Rc<Core>,
    /// Bound memory handle, released after the associated buffer/image is destroyed.
    pub(in crate::gpu::backends::vulkan) raw: vk::DeviceMemory,
}
impl Drop for Memory {
    /// Completion owners establish quiescence before the bound resource is destroyed.
    fn drop(&mut self) {
        unsafe { self.core.device.free_memory(self.raw, None) };
        self.core.memory_count.set(self.core.memory_count.get() - 1);
    }
}

/// Shared native sampler owner enforces the physical count independently of group quotas.
pub(in crate::gpu::backends::vulkan) struct NativeSampler {
    /// Cache-free device remains live for destruction.
    core: Rc<Core>,
    /// Normalized sampler used by immutable descriptors.
    pub(in crate::gpu::backends::vulkan) raw: vk::Sampler,
}
impl Drop for NativeSampler {
    /// Cache and submission owners release only after the final native sampling use completes.
    fn drop(&mut self) {
        unsafe { self.core.device.destroy_sampler(self.raw, None) };
        self.core.sampler_count.set(self.core.sampler_count.get() - 1);
    }
}
impl Drop for Core {
    /// Remaining allocation owners keep this core alive; presentation has already released its objects.
    fn drop(&mut self) {
        // SAFETY: This is the unique final native owner, with no cache/domain reverse edge.
        self.wait_idle();
        unsafe {
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

/// One host-visible mapping stays valid until its allocation is destroyed.
/// The pointer is used only behind exclusive Allocation access after completion.
struct MappedMemory {
    /// Native memory and physical allocation count outlive the mapping.
    memory: Memory,
    /// Vulkan guarantees a non-null pointer for a successful nonempty mapping.
    pointer: NonNull<u8>,
}
impl MappedMemory {
    /// Maps the complete owned allocation once; coherent visibility is handled by Allocation.
    fn new(memory: Memory) -> Result<Self, String> {
        // SAFETY: This newly allocated memory is host-visible and not already mapped.
        let mapped = unsafe { memory.core.device.map_memory(memory.raw, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty()) }
            .map_err(|error| memory.core.failure("map graphics buffer", error))?;
        let Some(pointer) = NonNull::new(mapped.cast()) else {
            // SAFETY: The native mapping succeeded; release it before rejecting its null address.
            unsafe { memory.core.device.unmap_memory(memory.raw) };
            return Err("map graphics buffer returned a null address".into());
        };
        Ok(Self { memory, pointer })
    }
}
impl Drop for MappedMemory {
    /// Unmapping precedes Memory's counted native destruction.
    fn drop(&mut self) {
        // SAFETY: This aggregate exclusively owns the successful mapping and its live device.
        unsafe { self.memory.core.device.unmap_memory(self.memory.raw) };
    }
}

/// Fully bound, persistently mapped native storage with one exclusive initialization owner.
struct Allocation {
    /// Native allocation destruction remains valid after the renderer facade disappears.
    core: Rc<Core>,
    /// Exactly one buffer, destroyed before its mapping and memory.
    raw: vk::Buffer,
    /// Complete host-visible mapping; no pointer escapes this allocation.
    memory: MappedMemory,
    /// Current initialized binding range, including required 16-byte padding.
    size: u64,
    /// Native buffer capacity may exceed the next immutable version's logical range.
    capacity: u64,
    /// Host-coherent memory needs no explicit flush before submission.
    coherent: bool,
}
impl Allocation {
    /// Rounds nonempty native binding storage without overflowing its integer representation.
    fn padded_size(len: usize) -> Result<u64, String> {
        let len = u64::try_from(len).map_err(|_| "native buffer size overflow")?.max(1);
        let size = len.checked_add(15).map(|size| size & !15).ok_or("native buffer size overflow")?;
        usize::try_from(size).map_err(|_| "native buffer size overflow")?;
        Ok(size)
    }

    /// Creates and maps host-visible storage before its first immutable initialization.
    fn new(core: &Rc<Core>, len: usize, bytes: Option<&[u8]>, usage: vk::BufferUsageFlags) -> Result<Self, String> {
        let size = Self::padded_size(len)?;
        if bytes.is_some_and(|bytes| bytes.len() != len) {
            return Err("native buffer extent mismatch".into());
        }
        let device = &core.device;
        // SAFETY: All descriptors reference call-local initialized values; guards own failures.
        unsafe {
            let raw = ResourceGuard::new(
                device
                    .create_buffer(
                        &vk::BufferCreateInfo::default().size(size).usage(usage).sharing_mode(vk::SharingMode::EXCLUSIVE),
                        None,
                    )
                    .map_err(|error| core.failure("create graphics buffer", error))?,
                |value| device.destroy_buffer(value, None),
            );
            let requirements = device.get_buffer_memory_requirements(*raw.get());
            let host = vk::MemoryPropertyFlags::HOST_VISIBLE;
            let coherent = vk::MemoryPropertyFlags::HOST_COHERENT;
            let kind = core
                .memory_type(requirements.memory_type_bits, host | coherent)
                .or_else(|_| core.memory_type(requirements.memory_type_bits, host))?;
            let memory = core.allocate(&vk::MemoryAllocateInfo::default().allocation_size(requirements.size).memory_type_index(kind))?;
            device
                .bind_buffer_memory(*raw.get(), memory.raw, 0)
                .map_err(|error| core.failure("bind graphics buffer", error))?;
            let memory = MappedMemory::new(memory)?;
            let mut value = Self {
                core: core.clone(),
                raw: raw.into_inner(),
                memory,
                size,
                capacity: size,
                coherent: core.memory.memory_types[kind as usize].property_flags.contains(coherent),
            };
            value.initialize(len, bytes)?;
            Ok(value)
        }
    }

    /// Reinitializes storage only after every previous native owner and queue use has ended.
    /// Clearing the entire capacity prevents a later shorter version from exposing old bytes.
    fn initialize(&mut self, len: usize, bytes: Option<&[u8]>) -> Result<(), String> {
        self.overwrite(len, bytes)?;
        self.size = Self::padded_size(len)?;
        Ok(())
    }

    /// Refresh just the pending interval. Bytes outside it, including native
    /// alignment padding, were initialized when this slot was reserved.
    fn patch(&self, offset: usize, bytes: &[u8]) -> Result<(), String> {
        if offset.checked_add(bytes.len()).is_none_or(|end| end > self.size as usize) {
            return Err("native buffer extent mismatch".into());
        }
        // SAFETY: The interval lies within the full persistent mapping.
        // Exclusive slot admission excludes all other CPU and GPU readers.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.memory.pointer.as_ptr().add(offset), bytes.len());
        }
        self.flush()
    }

    /// Writes fixed physical capacity after common logical/native exclusivity
    /// admission. No Rust reference to mapped data escapes this allocation.
    fn overwrite(&self, len: usize, bytes: Option<&[u8]>) -> Result<(), String> {
        let size = Self::padded_size(len)?;
        if size > self.capacity || bytes.is_some_and(|bytes| bytes.len() != len) {
            return Err("native buffer extent mismatch".into());
        }
        // SAFETY: Exclusive ownership proves no captured version or submitted command can access
        // this allocation. The permanent mapping covers capacity, and input bytes are borrowed.
        unsafe {
            std::ptr::write_bytes(self.memory.pointer.as_ptr(), 0, self.capacity as usize);
            if let Some(bytes) = bytes {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.memory.pointer.as_ptr(), bytes.len());
            }
        }
        self.flush()
    }

    /// The entire allocation is mapped. Flushing it satisfies the device's
    /// non-coherent atom alignment even for a single-byte change.
    fn flush(&self) -> Result<(), String> {
        if !self.coherent {
            // SAFETY: This live mapping covers the complete device allocation.
            unsafe {
                self.core
                    .device
                    .flush_mapped_memory_ranges(&[vk::MappedMemoryRange::default().memory(self.memory.memory.raw).offset(0).size(vk::WHOLE_SIZE)])
                    .map_err(|error| self.core.failure("flush graphics buffer", error))?;
            }
        }
        Ok(())
    }
}
impl Drop for Allocation {
    /// Completion owners end all native use before destruction and subsequent unmapping/freeing.
    fn drop(&mut self) {
        // SAFETY: Allocation owns the handle; its mapped memory remains live through this call.
        unsafe { self.core.device.destroy_buffer(self.raw, None) };
    }
}

/// Sender-free packet retains immutable initialized storage until every native use ends.
pub struct BufferAllocation {
    /// Persistent initialized storage is destroyed after its final native owner retires.
    allocation: Allocation,
    /// Shared original reservation, with no source-version or domain reference.
    _charge: BackingCharge,
}
notifying!(Buffer, BufferAllocation);
/// Cache-free native image can be shared by ordinary UI images and generic sampled bindings.
pub(in crate::gpu::backends::vulkan) struct Image {
    /// Bound storage drops after this owner's view and image destruction.
    _memory: Memory,
    /// Parent dispatch has no renderer/cache/domain reverse edge.
    core: Rc<Core>,
    /// Fixed image allocation containing every selected mip.
    pub(in crate::gpu::backends::vulkan) raw: vk::Image,
    /// Native storage encoding, including imported host images.
    #[cfg(feature = "extended-rendering")]
    format: vk::Format,
    /// Read-only sampling or host-owned attachment view.
    pub(in crate::gpu::backends::vulkan) view: vk::ImageView,
}
impl Image {
    /// Transfers fully initialized same-device handles from an armed creation transaction.
    /// Allocate one native image/view with device-limit checks and counted memory ownership.
    /// Both initialized uploads and host color/depth attachments use this same transaction.
    pub(in crate::gpu::backends::vulkan) fn allocate(
        core: &Rc<Core>,
        size: Size,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
        aspect: vk::ImageAspectFlags,
    ) -> Result<Rc<Self>, String> {
        Self::allocate_levels(core, ImageShape::planar(size.width as u32, size.height as u32), format, usage, aspect)
    }

    /// A multisample target is never bound as a shader input or a transfer source.
    #[cfg(feature = "extended-rendering")]
    pub(super) fn multisample(core: &Rc<Core>, size: Size, format: vk::Format, aspect: vk::ImageAspectFlags) -> Result<Rc<Self>, String> {
        let mut shape = ImageShape::planar(size.width as u32, size.height as u32);
        shape.samples = vk::SampleCountFlags::TYPE_4;
        let usage = if aspect == vk::ImageAspectFlags::COLOR {
            vk::ImageUsageFlags::COLOR_ATTACHMENT
        } else {
            vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT
        };
        Self::allocate_levels(core, shape, format, usage, aspect)
    }

    /// Publish one view of the entire allocation. No level can be
    /// sampled until its upload and the final layout transition finish.
    fn allocate_levels(
        core: &Rc<Core>,
        shape: ImageShape,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
        aspect: vk::ImageAspectFlags,
    ) -> Result<Rc<Self>, String> {
        let core = core.clone();
        let device = &core.device;
        let ImageShape { dimension, extent, layers, mips, samples } = shape;
        let (kind, view_type, flags) = ImageShape::layout(dimension);
        if mips == 0 || mips > core.image_levels(format, shape, usage)? {
            return Err("unsupported Vulkan mip count".into());
        }
        let image = ResourceGuard::new(
            unsafe {
                device.create_image(
                    &vk::ImageCreateInfo::default()
                        .image_type(kind)
                        .flags(flags)
                        .format(format)
                        .extent(extent)
                        .mip_levels(mips)
                        .array_layers(layers)
                        .samples(samples)
                        .tiling(vk::ImageTiling::OPTIMAL)
                        .usage(usage)
                        .sharing_mode(vk::SharingMode::EXCLUSIVE)
                        .initial_layout(vk::ImageLayout::UNDEFINED),
                    None,
                )
            }
            .map_err(|error| core.failure("create graphics image", error))?,
            |value| unsafe { device.destroy_image(value, None) },
        );
        let requirements = unsafe { device.get_image_memory_requirements(*image.get()) };
        let kind = core
            .memory_type(requirements.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)
            .or_else(|_| core.memory_type(requirements.memory_type_bits, vk::MemoryPropertyFlags::empty()))?;
        let memory = core.allocate(&vk::MemoryAllocateInfo::default().allocation_size(requirements.size).memory_type_index(kind))?;
        unsafe { device.bind_image_memory(*image.get(), memory.raw, 0) }.map_err(|error| core.failure("bind graphics image", error))?;
        let range = vk::ImageSubresourceRange::default().aspect_mask(aspect).level_count(mips).layer_count(layers);
        let view = ResourceGuard::new(
            unsafe {
                device.create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(*image.get())
                        .view_type(view_type)
                        .format(format)
                        .subresource_range(range),
                    None,
                )
            }
            .map_err(|error| core.failure("create graphics image view", error))?,
            |view| unsafe { device.destroy_image_view(view, None) },
        );
        Ok(Rc::new(Self {
            _memory: memory,
            core: core.clone(),
            raw: image.into_inner(),
            #[cfg(feature = "extended-rendering")]
            format,
            view: view.into_inner(),
        }))
    }

    /// Reuse the image's own view unless the binding changes its component
    /// mapping or hides mips. The selected texture version already starts
    /// at relative level zero and retains all its layers.
    #[cfg(feature = "extended-rendering")]
    fn sampled_view(&self, desc: GpuTextureDesc, mip: GpuMipmapFilter, lanes: [GpuSwizzle; 4]) -> Result<Option<vk::ImageView>, String> {
        let levels = if mip == GpuMipmapFilter::None { 1 } else { desc.mip_count };
        if levels == desc.mip_count && lanes == GpuTextureView::IDENTITY {
            return Ok(None);
        }
        let [r, g, b, a] = lanes.map(|lane| {
            use vk::ComponentSwizzle as V;
            match lane {
                GpuSwizzle::R => V::R,
                GpuSwizzle::G => V::G,
                GpuSwizzle::B => V::B,
                GpuSwizzle::A => V::A,
                GpuSwizzle::Zero => V::ZERO,
                GpuSwizzle::One => V::ONE,
                _ => unreachable!("validated texture view"),
            }
        });
        let shape = ImageShape::from_desc(desc);
        let range = vk::ImageSubresourceRange::default()
            .aspect_mask(image_aspects(desc.format).0)
            .level_count(levels)
            .layer_count(shape.layers);
        let info = vk::ImageViewCreateInfo::default()
            .image(self.raw)
            .view_type(ImageShape::layout(shape.dimension).1)
            .format(self.format)
            .components(vk::ComponentMapping { r, g, b, a })
            .subresource_range(range);
        // SAFETY: matching immutable storage, validated range and sampled
        // usage. The binding owns this view and keeps the image alive.
        unsafe { self.core.device.create_image_view(&info, None) }
            .map(Some)
            .map_err(|e| self.core.failure("create sampled image view", e))
    }
}
impl Drop for Image {
    /// Last native use is protected by upload/draw completion owners before this final release.
    fn drop(&mut self) {
        unsafe {
            self.core.device.destroy_image_view(self.view, None);
            self.core.device.destroy_image(self.raw, None);
        }
    }
}

/// Sender-free image packet shares raw storage without retaining a source version or public image.
pub struct TextureAllocation {
    /// Canonical host encoding for snapshots and immutable group imports.
    #[cfg(feature = "extended-rendering")]
    format: GpuTextureFormat,
    /// Shared raw image owner contains neither a sender nor a logical source.
    pub(in crate::gpu::backends::vulkan) native: Rc<Image>,
    /// Immutable admitted extent of this exact native allocation.
    size: Size,
    /// Generic allocation charge; per-import use reservations stay outside this image.
    _charge: Option<BackingCharge>,
    /// Dynamic/streamed images retain one mapped native upload allocation per slot.
    upload: Option<Rc<Allocation>>,
}
notifying!(Texture, TextureAllocation);
/// Native sampling packet owns physical-count accounting and an opaque logical reservation.
pub struct SamplerAllocation {
    /// The native owner also accounts for the physical device sampler limit.
    native: NativeSampler,
    /// Shared original reservation, with no source-version or domain reference.
    _charge: BackingCharge,
}
notifying!(Sampler, SamplerAllocation);

/// Target compatibility is independent of swapchain geometry or descriptor-pool generations.
#[derive(Clone, Copy, Eq, PartialEq, Hash)]
pub struct Signature {
    /// Every active raster attachment has the same sample count.
    pub(super) samples: vk::SampleCountFlags,
    /// Active output locations. Subpass references include interior holes.
    pub(in crate::gpu::backends::vulkan) mask: u8,
    /// Physical encodings in fragment location order.
    pub(super) colors: [vk::Format; 4],
    /// Integer attachments always disable blending, even in a mixed pass.
    #[cfg(feature = "extended-rendering")]
    integers: u8,
    /// Optional host depth attachment; callers cannot add one.
    pub(in crate::gpu::backends::vulkan) depth: Option<vk::Format>,
}
impl Signature {
    /// One normalized color for ordinary images and window rendering.
    pub(super) fn single(color: vk::Format, depth: Option<vk::Format>) -> Self {
        Self {
            samples: vk::SampleCountFlags::TYPE_1,
            mask: 1,
            colors: [color, vk::Format::UNDEFINED, vk::Format::UNDEFINED, vk::Format::UNDEFINED],
            depth,
            #[cfg(feature = "extended-rendering")]
            integers: 0,
        }
    }
    /// Native images and attachment references use exactly this format map.
    #[cfg(feature = "extended-rendering")]
    pub(super) fn colors(set: &crate::gpu::blit::AttachmentSet<Texture>) -> Self {
        let mut integers = 0u8;
        let colors = std::array::from_fn(|i| {
            let Some(init) = &set.init[i] else {
                return vk::Format::UNDEFINED;
            };
            if !matches!(init.clear, GpuClearColor::Float(_)) {
                integers |= 1 << i;
            }
            sampled_format(init.format).expect("allocated output format")
        });
        Self {
            samples: vk::SampleCountFlags::from_raw(set.samples),
            mask: set.mask(),
            colors,
            depth: set.depth.as_ref().map(|d| sampled_format(d.init.format).expect("allocated depth format")),
            integers,
        }
    }
    /// Pipeline attachment state has the same span as the subpass references.
    pub(super) fn slots(self) -> usize {
        (u8::BITS - self.mask.leading_zeros()) as usize
    }
}
/// Pipeline layouts/descriptors are owned independently of the presentation render pass.
pub struct PipelineAllocation {
    /// Opaque definition/shader reservations contain no authority or version back-reference.
    _charges: [BackingCharge; 3],
    /// Native core, without renderer/cache/domain authority.
    core: Rc<Core>,
    /// Clamped post-clip range used with each dynamic viewport.
    range: [f32; 2],
    /// Exact target-compatible graphics executable.
    raw: vk::Pipeline,
    /// Four stage-separated descriptor namespaces.
    groups: [vk::DescriptorSetLayout; 4],
    /// Graphics pipeline layout has no push constants and grants callers no direct native access.
    layout: vk::PipelineLayout,
}
impl Drop for PipelineAllocation {
    /// All command buffers referencing this pipeline have completed before final release.
    fn drop(&mut self) {
        unsafe {
            self.core.device.destroy_pipeline(self.raw, None);
            self.core.device.destroy_pipeline_layout(self.layout, None);
            for group in self.groups {
                self.core.device.destroy_descriptor_set_layout(group, None);
            }
        }
    }
}
notifying!(Pipeline, PipelineAllocation);
/// Exact capacity of the four descriptor namespaces allocated for one prepared block.
#[derive(Clone, Copy)]
struct PoolCapacity {
    /// Every draw allocates four stage-separated sets, including empty namespaces.
    sets: u32,
    /// Uniform-buffer descriptors consumed across all draws.
    uniforms: u32,
    /// Each sampled binding consumes one image and one sampler descriptor.
    images: u32,
}
impl PoolCapacity {
    /// Layout identity is irrelevant after reset; every descriptor category must fit.
    fn fits(self, requested: Self) -> bool {
        self.sets >= requested.sets && self.uniforms >= requested.uniforms && self.images >= requested.images
    }
}
/// Sender-free descriptor storage never retains the resources referenced by stale sets.
pub struct PoolAllocation {
    /// Keeps descriptor destruction valid after presentation teardown.
    core: Rc<Core>,
    /// Only exclusive checkout resets and reallocates this pool's sets.
    raw: vk::DescriptorPool,
    /// Bounds opaque driver storage independently of application resource identity.
    capacity: PoolCapacity,
}
impl Drop for PoolAllocation {
    /// Final ownership proves no queued command can still consume any set in this pool.
    fn drop(&mut self) {
        // SAFETY: All prepared/completion owners ended before this exclusive packet was returned.
        unsafe { self.core.device.destroy_descriptor_pool(self.raw, None) };
    }
}
notifying!(Pool, PoolAllocation);
/// Reuse must bound the number of native pools even when their descriptor namespaces are small.
const IDLE_DESCRIPTOR_POOLS: usize = 32;
/// A set-count bound limits retained driver capacity; Vulkan owns its opaque physical layout.
const IDLE_DESCRIPTOR_SETS: u32 = 8192;
/// Each descriptor category has its own retained-capacity bound, independently of set count.
const IDLE_DESCRIPTOR_BINDINGS: u32 = 8192;
/// Only final-owner packets enter this executor-owned descriptor allocator.
#[derive(Default)]
struct DescriptorPools {
    /// Exclusive pools are reset on checkout before any new set handle is published.
    idle: Vec<PoolAllocation>,
    /// Total retained set capacity, independent of logical recording charges.
    sets: u32,
    /// Total cached uniform-buffer descriptors, not current draw bindings.
    uniforms: u32,
    /// Total cached descriptors of each sampled-image/sampler category.
    images: u32,
}
impl DescriptorPools {
    /// Finds a compatible capacity without retaining any earlier pipeline/layout identity.
    fn take(&mut self, requested: PoolCapacity) -> Option<PoolAllocation> {
        let index = self
            .idle
            .iter()
            .enumerate()
            .filter(|(_, pool)| pool.capacity.fits(requested))
            .min_by_key(|(_, pool)| pool.capacity.sets)
            .map(|(index, _)| index)?;
        let pool = self.idle.swap_remove(index);
        self.sets -= pool.capacity.sets;
        self.uniforms -= pool.capacity.uniforms;
        self.images -= pool.capacity.images;
        Some(pool)
    }
    /// Excess or uncacheable storage is destroyed rather than making retirement fail.
    fn put(&mut self, pool: PoolAllocation) {
        if self.idle.len() == IDLE_DESCRIPTOR_POOLS
            || pool.capacity.sets > IDLE_DESCRIPTOR_SETS - self.sets
            || pool.capacity.uniforms > IDLE_DESCRIPTOR_BINDINGS - self.uniforms
            || pool.capacity.images > IDLE_DESCRIPTOR_BINDINGS - self.images
            || self.idle.try_reserve(1).is_err()
        {
            return;
        }
        self.sets += pool.capacity.sets;
        self.uniforms += pool.capacity.uniforms;
        self.images += pool.capacity.images;
        self.idle.push(pool);
    }
    /// Failure, shutdown and an allocation miss release retained driver capacity.
    fn clear(&mut self) {
        self.idle.clear();
        self.sets = 0;
        self.uniforms = 0;
        self.images = 0;
    }
}

/// Native blocks retain no domain/COM authority and can survive CPU/public owner expiry.
#[derive(Clone)]
pub struct PreparedBlock(Rc<PreparedData>);
#[cfg(test)]
impl PreparedBlock {
    /// Counts real owners of this exact prepared snapshot for submission-lifetime assertions.
    pub(super) fn owners(&self) -> usize {
        Rc::strong_count(&self.0)
    }
}
/// Exact native snapshots and original logical capacity receipts share a completion lifetime.
struct PreparedData {
    /// Pass-specific query storage, retained as long as the submitted commands.
    #[cfg(feature = "extended-rendering")]
    queries: Option<crate::gpu::query::Binding<super::QueryPool>>,
    /// Native core also identifies the device for checked host-side replay.
    core: Rc<Core>,
    /// Reject incompatible attachment changes before emitting native target commands.
    signature: Signature,
    /// Ordered native primitive and regional clear operations.
    commands: Vec<PreparedCommand>,
    /// Descriptor storage is reclaimed only after the same submission completes.
    _pool: Option<Pool>,
    /// Device-free logical recording capacity remains charged through actual native use.
    _capacity: Vec<CommandCharge>,
}
/// Fully realized native operations require no drawing callbacks or allocations during replay.
enum PreparedCommand {
    /// Complete direct draw state.
    Draw(PreparedDraw),
    /// Exact unblended regional color replacement.
    Color(u32, Rect),
    /// Exact regional normalized depth replacement.
    Depth(f32, Rect),
    /// Independent write mask, value and clip retained across queue submission.
    #[cfg(feature = "extended-rendering")]
    Stencil(Rc<stencil::Pipeline>, u8, u8, Rect),
}
/// The descriptor's exact view and resource owners live together until
/// cancellation or fence retirement. The original view belongs to the image.
struct SampledBinding {
    /// Stage-specific descriptor set.
    group: u32,
    /// Pair index within the set.
    slot: u32,
    /// Image backing the selected view.
    texture: Rc<Texture>,
    /// Optional private view. Absent when the image's full view suffices.
    #[cfg(feature = "extended-rendering")]
    view: Option<vk::ImageView>,
    /// Immutable sampler owner.
    sampler: Rc<Sampler>,
    /// Independent logical charge, including for imported images.
    _charge: BackingCharge,
}

#[cfg(feature = "extended-rendering")]
impl Drop for SampledBinding {
    /// Release only custom views, before dropping the last image reference.
    fn drop(&mut self) {
        let image = &self.texture.native;
        if let Some(view) = self.view {
            // SAFETY: only this binding owns the custom handle. All uses have retired.
            unsafe { image.core.device.destroy_image_view(view, None) };
        }
    }
}
/// Consumed native binding owners are explicit; descriptor handles alone do not retain accounting.
struct PreparedDraw {
    /// Native pipeline and immutable shader/layout dependencies.
    pipeline: Rc<Pipeline>,
    /// Stream slot, native buffer and checked byte base.
    vertices: Vec<(u32, Rc<Buffer>, u64)>,
    /// Optional index role/width/base snapshot.
    index: Option<(Rc<Buffer>, vk::IndexType, u64)>,
    /// Four native sets allocated from the containing block pool.
    groups: Vec<vk::DescriptorSet>,
    /// Actual image/sampler accounting stays alive behind sampled descriptors.
    _textures: Vec<SampledBinding>,
    /// Copied uniform payload accounting stays alive behind buffer descriptors.
    _uniforms: Vec<(u32, u32, Rc<Buffer>, u64, u64)>,
    /// Checked primitive/instance ranges.
    range: DrawRange,
    /// Host-bounded mapping and independent raster clip.
    viewport: Rect,
    /// Effective root-bounded raster writes.
    clip: Rect,
}
/// A host-owned fence may be reused only after its native submission has completed.
struct Submitted {
    /// Context-owned fence outlives the executor's completion collection.
    fence: vk::Fence,
    /// Exact device-free native snapshots referenced by that submission.
    _blocks: Vec<PreparedBlock>,
    /// Retain the capture even on a rejected submission or presentation,
    /// when the caller receives no completion proof.
    #[cfg(feature = "extended-rendering")]
    _capture: Option<Rc<readback::Readback>>,
}

/// Upload failure after submission prevents further native frame work on this executor.
#[derive(Clone, Copy)]
enum Health {
    /// Resource preparation and frame recording may proceed.
    Active,
    /// Submission/completion failed; pending owners remain until proven idle or device loss.
    Failed,
}
/// One deterministic observation failure at the real upload submission boundary.
/// Native work is valid and submitted normally; only its reported status is replaced.
#[cfg(test)]
#[derive(Clone, Copy)]
enum UploadFailure {
    /// Submission may have reached the queue even though its caller receives failure.
    Submit,
    /// Submission succeeded but completion could not be established by the caller.
    Wait,
}
/// A failed upload wait retains every referenced object until final native synchronization.
struct Transfer {
    /// Native destruction owner has no renderer/cache/drawing-code back-reference.
    core: Rc<Core>,
    /// The executor destroys this pool only after retiring every transfer.
    pool: vk::CommandPool,
    /// Recorded upload command cannot be freed while submission completion is uncertain.
    command: vk::CommandBuffer,
    /// Fence remains owned even if the first wait returns an error.
    fence: vk::Fence,
    /// Host-visible upload source must outlive its queued copy.
    _staging: Rc<Allocation>,
    /// Destination survives any failed preparation without a COM/device-facade back-reference.
    _image: Rc<Image>,
    /// Rewrites retain the published slot owner as well as its raw image. This
    /// blocks another compatible executor from refreshing the same staging or
    /// destination while submission/completion remains uncertain.
    _published: Option<Rc<Texture>>,
    /// Generic allocations retain accounting; ordinary native images have no group charge.
    _receipt: Option<BackingCharge>,
    /// Original block capacity follows a failed preparatory upload through uncertain completion.
    _capacity: Vec<CommandCharge>,
}
impl Drop for Transfer {
    /// Successful wait or final device-idle/loss is required before this aggregate is released.
    fn drop(&mut self) {
        unsafe {
            self.core.device.destroy_fence(self.fence, None);
            self.core.device.free_command_buffers(self.pool, &[self.command]);
        }
    }
}

/// One direct Vulkan executor realizes exactly the same CPU command vocabulary as other backends.
pub(in crate::gpu::backends::vulkan) struct Executor {
    /// Cache-free raw instance/device lifetime.
    core: Rc<Core>,
    /// Dedicated upload command pool never selects or acquires presentation targets.
    uploads: vk::CommandPool,
    /// Receiver remains on the existing executor; only actual native backings clone the producer.
    retired_tx: Sender<Retirement>,
    /// Drained after completion, failures, maintenance and shutdown, never owned by Core.
    retired_rx: Receiver<Retirement>,
    /// Native completion retains private backing/receipts without retaining resource group authority.
    submitted: Vec<Submitted>,
    /// Descriptor capacity follows the same final-owner and completion boundary as buffers.
    pools: DescriptorPools,
    /// Bounded compatible passes for partial stencil replacement.
    #[cfg(feature = "extended-rendering")]
    stencil: std::collections::HashMap<Signature, Rc<stencil::Pipeline>>,
    /// Usually empty because initialization waits before returning; errors retain uncertain use.
    transfers: Vec<Transfer>,
    /// A native submit/wait failure is not a panel-local recoverable recording error.
    health: Health,
    /// Test-only status substitution, consumed once after installing all completion owners.
    #[cfg(test)]
    upload_failure: Option<UploadFailure>,
}

impl Executor {
    /// Creates only a private transient command pool; resource realization is lazy and fallible.
    pub(in crate::gpu::backends::vulkan) fn new(core: Rc<Core>) -> Result<Self, String> {
        let uploads = unsafe {
            core.device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(core.family)
                    .flags(vk::CommandPoolCreateFlags::TRANSIENT),
                None,
            )
        }
        .map_err(|error| core.failure("create graphics upload pool", error))?;
        let (retired_tx, retired_rx) = mpsc::channel();
        Ok(Self {
            core,
            uploads,
            retired_tx,
            retired_rx,
            submitted: Vec::new(),
            pools: DescriptorPools::default(),
            #[cfg(feature = "extended-rendering")]
            stencil: Default::default(),
            transfers: Vec::new(),
            health: Health::Active,
            #[cfg(test)]
            upload_failure: None,
        })
    }

    /// Polls context-owned fences, releases completed native owners and drains owned retirement packets.
    pub(in crate::gpu::backends::vulkan) fn collect(&mut self) -> Result<(), String> {
        let mut failure = None;
        self.submitted.retain(|entry| {
            // SAFETY: Each submitted record refers to this context's live slot fence.
            let status = unsafe { self.core.device.get_fence_status(entry.fence) };
            #[cfg(test)]
            let status = super::surface_tests::fence_result(entry.fence, status);
            match status {
                Ok(true) => false,
                Ok(false) => true,
                Err(error) => {
                    failure.get_or_insert(error);
                    true
                }
            }
        });
        self.drain();
        match failure {
            Some(error) => Err(self.core.failure("observe graphics completion", error)),
            None => self.core.check(),
        }
    }

    /// Realizes immutable native snapshots against a compatible host-selected render pass.
    pub(in crate::gpu::backends::vulkan) fn prepare(&mut self, block: &Block, pass: vk::RenderPass, signature: Signature) -> Result<PreparedBlock, String> {
        block.admit_on(&self.core).map_err(|error| error.to_string())?;
        let first = self.transfers.len();
        let result = self.prepare_inner(block, pass, signature);
        if result.is_err() {
            for transfer in &mut self.transfers[first..] {
                transfer._capacity = block.retain_capacity();
            }
        }
        result
    }
    /// Converts authenticated CPU captures, publishing no partial prepared block on failure.
    fn prepare_inner(&mut self, block: &Block, pass: vk::RenderPass, signature: Signature) -> Result<PreparedBlock, String> {
        if self.unusable() {
            return Err("Vulkan graphics executor is unavailable after a native submission failure".into());
        }
        self.collect()?;
        let pool = self.pool(block)?;
        let mut commands = Vec::new();
        commands.try_reserve_exact(block.commands().len()).map_err(|error| error.to_string())?;
        for command in block.commands() {
            commands.push(match command {
                Command::Draw(draw) => PreparedCommand::Draw(self.draw(draw, pass, signature, pool.as_ref().ok_or("missing graphics descriptor pool")?)?),
                Command::ClearColor { rgba, clip, .. } => PreparedCommand::Color(*rgba, *clip),
                #[cfg(feature = "extended-rendering")]
                Command::ClearStencil { value, mask, clip, .. } => PreparedCommand::Stencil(self.stencil_pipeline(signature, pass)?, *value, *mask, *clip),
                Command::ClearDepth { depth, clip, .. } => {
                    if signature.depth.is_none() {
                        return Err("depth commands require a host depth attachment".into());
                    }
                    PreparedCommand::Depth(*depth, *clip)
                }
            });
        }
        Ok(PreparedBlock(Rc::new(PreparedData {
            #[cfg(feature = "extended-rendering")]
            queries: None,
            core: self.core.clone(),
            signature,
            commands,
            _pool: pool,
            _capacity: block.retain_capacity(),
        })))
    }

    /// Descriptor storage is sized from exact consumed bindings, never caller-claimed counts.
    fn pool(&mut self, block: &Block) -> Result<Option<Pool>, String> {
        let mut draws = 0u32;
        let mut uniforms = 0u32;
        let mut images = 0u32;
        for command in block.commands() {
            if let Command::Draw(draw) = command {
                draws = draws.checked_add(1).ok_or("descriptor draw count overflow")?;
                uniforms = uniforms.checked_add(draw.uniforms.len() as u32).ok_or("uniform descriptor count overflow")?;
                images = images.checked_add(draw.textures.len() as u32).ok_or("image descriptor count overflow")?;
            }
        }
        if draws == 0 {
            return Ok(None);
        }
        let capacity = PoolCapacity {
            sets: draws.checked_mul(4).ok_or("descriptor set count overflow")?,
            uniforms,
            images,
        };
        if let Some(pool) = self.pools.take(capacity) {
            // SAFETY: Final prepared/completion ownership ended before the pool entered idle.
            // Reset invalidates only dead set handles and precedes all new descriptor writes.
            unsafe { self.core.device.reset_descriptor_pool(pool.raw, vk::DescriptorPoolResetFlags::empty()) }
                .map_err(|error| self.core.failure("reset graphics descriptor pool", error))?;
            return Ok(Some(Pool {
                owner: Some(pool),
                retired: self.retired_tx.clone(),
            }));
        }
        // Do not retain idle driver capacity while requesting a pool it cannot serve.
        self.pools.clear();
        let mut sizes = Vec::new();
        for (kind, count) in [
            (vk::DescriptorType::UNIFORM_BUFFER, uniforms),
            (vk::DescriptorType::SAMPLED_IMAGE, images),
            (vk::DescriptorType::SAMPLER, images),
        ] {
            if count > 0 {
                sizes.push(vk::DescriptorPoolSize { ty: kind, descriptor_count: count });
            }
        }
        let raw = unsafe {
            self.core
                .device
                .create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(capacity.sets).pool_sizes(&sizes), None)
        }
        .map_err(|error| self.core.failure("create graphics descriptor pool", error))?;
        Ok(Some(Pool {
            owner: Some(PoolAllocation { core: self.core.clone(), raw, capacity }),
            retired: self.retired_tx.clone(),
        }))
    }

    /// Captures concrete native owners before constructing descriptor writes into the private pool.
    fn draw(&mut self, draw: &Draw, pass: vk::RenderPass, signature: Signature, pool: &Pool) -> Result<PreparedDraw, String> {
        let mut preparation = Preparation { executor: self, pass };
        let pipeline = draw.pipeline.native(signature, &mut preparation)?;
        let mut vertices = Vec::new();
        for binding in &draw.vertex_buffers {
            vertices.push((binding.slot, binding.buffer.native(&mut preparation)?, binding.offset));
        }
        let index = draw
            .index
            .as_ref()
            .map(|binding| {
                binding.buffer.native(&mut preparation).map(|buffer| {
                    (
                        buffer,
                        if binding.format == IndexFormat::U16 {
                            vk::IndexType::UINT16
                        } else {
                            vk::IndexType::UINT32
                        },
                        binding.offset,
                    )
                })
            })
            .transpose()?;
        let mut textures = Vec::new();
        for binding in &draw.textures {
            let texture = binding.texture.native(&mut preparation)?;
            let sampler = binding.sampler.native(&mut preparation)?;
            textures.push(SampledBinding {
                group: texture_group(binding.stage),
                slot: binding.slot,
                #[cfg(feature = "extended-rendering")]
                view: texture
                    .native
                    .sampled_view(binding.texture.desc(), binding.sampler.desc().mipmap_filter, binding.swizzle)?,
                texture,
                sampler,
                _charge: binding.texture.receipt(),
            });
        }
        let mut uniforms = Vec::new();
        for binding in &draw.uniforms {
            uniforms.push((
                uniform_group(binding.stage),
                binding.slot,
                binding.data.native(&mut preparation)?,
                binding.data.offset(),
                binding.data.byte_len(),
            ));
        }
        let groups = unsafe {
            self.core
                .device
                .allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(pool.raw).set_layouts(&pipeline.groups))
        }
        .map_err(|error| self.core.failure("allocate graphics descriptor sets", error))?;
        // Descriptor arrays remain live for the synchronous update call. The prepared draw keeps
        // every referenced resource owner; Vulkan descriptor sets do not retain logical receipts.
        for pair in &textures {
            let SampledBinding { group, slot, sampler, .. } = pair;
            #[cfg(feature = "extended-rendering")]
            let view = pair.view.unwrap_or(pair.texture.native.view);
            #[cfg(not(feature = "extended-rendering"))]
            let view = pair.texture.native.view;
            let image = [vk::DescriptorImageInfo::default()
                .image_view(view)
                .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
            let sampled = [vk::DescriptorImageInfo::default().sampler(sampler.native.raw)];
            let writes = [
                vk::WriteDescriptorSet::default()
                    .dst_set(groups[*group as usize])
                    .dst_binding(slot * 2)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(&image),
                vk::WriteDescriptorSet::default()
                    .dst_set(groups[*group as usize])
                    .dst_binding(slot * 2 + 1)
                    .descriptor_type(vk::DescriptorType::SAMPLER)
                    .image_info(&sampled),
            ];
            unsafe {
                self.core.device.update_descriptor_sets(&writes, &[]);
            }
        }
        for (group, slot, uniform, offset, len) in &uniforms {
            let buffer = [vk::DescriptorBufferInfo::default().buffer(uniform.allocation.raw).offset(*offset).range(*len)];
            unsafe {
                self.core.device.update_descriptor_sets(
                    &[vk::WriteDescriptorSet::default()
                        .dst_set(groups[*group as usize])
                        .dst_binding(*slot)
                        .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                        .buffer_info(&buffer)],
                    &[],
                );
            }
        }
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

    /// Vulkan initializes each mapped slot synchronously with no queue pins.
    pub(super) fn reserve_buffer(&mut self, source: &BufferVersion) -> Result<(), String> {
        source.native.realize(|| self.buffer(source)).map(drop)
    }

    /// Host-visible initialization has no queued transfer, while its opaque receipt follows storage.
    fn buffer(&mut self, source: &BufferVersion) -> Result<Rc<Buffer>, String> {
        let usage = match source.role() {
            LinearRole::Index => vk::BufferUsageFlags::INDEX_BUFFER,
            LinearRole::Buffer(mask) => {
                let mut flags = vk::BufferUsageFlags::empty();
                if mask.contains(GpuBufferUsage::VERTEX) {
                    flags |= vk::BufferUsageFlags::VERTEX_BUFFER;
                }
                if mask.contains(GpuBufferUsage::UNIFORM) {
                    flags |= vk::BufferUsageFlags::UNIFORM_BUFFER;
                }
                if mask.contains(GpuBufferUsage::COPY_SRC) {
                    flags |= vk::BufferUsageFlags::TRANSFER_SRC;
                }
                // Completed capture stores use a private transfer destination.
                // Ordinary copies still require COPY_DST on the public descriptor.
                if mask.contains(GpuBufferUsage::COPY_DST) || (cfg!(feature = "extended-rendering") && mask.contains(GpuBufferUsage::TRANSFORM_FEEDBACK)) {
                    flags |= vk::BufferUsageFlags::TRANSFER_DST;
                }
                flags
            }
        };
        let allocation = self.buffer_allocation(source.bytes().len(), Some(source.bytes().as_slice()), usage)?;
        Ok(Rc::new(Buffer {
            owner: Some(BufferAllocation { allocation, _charge: source.receipt() }),
            retired: self.retired_tx.clone(),
        }))
    }
    /// Reuses only exclusive last-owner storage. A miss releases idle capacity before allocation
    /// so the cache cannot manufacture a device-allocation-count failure for an otherwise valid request.
    fn buffer_allocation(&mut self, len: usize, bytes: Option<&[u8]>, usage: vk::BufferUsageFlags) -> Result<Allocation, String> {
        Allocation::new(&self.core, len, bytes, usage)
    }

    /// One normalized native sampler owns its exact physical count until packet destruction.
    fn sampler(&mut self, source: &SamplerVersion) -> Result<Rc<Sampler>, String> {
        let desc = source.desc();
        let [min_lod, max_lod] = source.lod_bounds();
        let info = vk::SamplerCreateInfo::default()
            .mag_filter(filter(desc.mag_filter))
            .min_filter(filter(desc.min_filter))
            .mipmap_mode(if desc.mipmap_filter == GpuMipmapFilter::Linear {
                vk::SamplerMipmapMode::LINEAR
            } else {
                vk::SamplerMipmapMode::NEAREST
            })
            .address_mode_u(address(desc.address_u))
            .address_mode_v(address(desc.address_v))
            .address_mode_w(address(desc.address_w))
            .min_lod(min_lod)
            .max_lod(max_lod);
        #[cfg(feature = "extended-rendering")]
        let info = if let neocogi_com_sdk::ComOption::Some(function) = desc.compare {
            info.compare_enable(true).compare_op(compare(function))
        } else {
            info
        };
        let native = self.core.sampler(&info)?;
        Ok(Rc::new(Sampler {
            owner: Some(SamplerAllocation { native, _charge: source.receipt() }),
            retired: self.retired_tx.clone(),
        }))
    }
    /// A fresh copy destination follows the normal native upload path.
    #[cfg(feature = "extended-rendering")]
    pub(in crate::gpu::backends::vulkan) fn prepare_transfer_buffer(&mut self, source: &BufferVersion) -> Result<(), String> {
        self.collect()?;
        source
            .native(&mut Preparation {
                executor: self,
                pass: vk::RenderPass::null(),
            })
            .map(|_| ())
    }
    /// Private UI uploads share the exact same immutable version-owned slot and completion path.
    pub(in crate::gpu::backends::vulkan) fn prepare_texture(&mut self, source: Rc<TextureVersion>) -> Result<(), String> {
        self.collect()?;
        source
            .native(&mut Preparation {
                executor: self,
                pass: vk::RenderPass::null(),
            })
            .map(|_| ())
    }
    /// Wrap actual same-core native pixels without retaining any public COM image or source version.
    pub(in crate::gpu::backends::vulkan) fn own_image(&self, native: Rc<Image>, size: Size, charge: Option<BackingCharge>) -> Rc<Texture> {
        self.own_color(native, size, charge, GpuTextureFormat::Rgba8Unorm)
    }
    /// Host snapshots retain their logical encoding across native ownership changes.
    pub(super) fn own_color(&self, native: Rc<Image>, size: Size, charge: Option<BackingCharge>, _format: GpuTextureFormat) -> Rc<Texture> {
        Rc::new(Texture {
            owner: Some(TextureAllocation {
                #[cfg(feature = "extended-rendering")]
                format: _format,
                native,
                size,
                _charge: charge,
                upload: None,
            }),
            retired: self.retired_tx.clone(),
        })
    }
    /// Ordinary and generic images share explicit initialized uploads with no renderer-global map.
    pub(in crate::gpu::backends::vulkan) fn create_image(
        &mut self,
        size: Size,
        format: vk::Format,
        pixels: Option<&[u8]>,
        charge: Option<BackingCharge>,
    ) -> Result<Rc<Texture>, String> {
        let native = self.upload_image(size, format, pixels, charge.clone())?;
        Ok(self.own_image(native, size, charge))
    }
    /// Fixed texture-buffer storage retains a reusable native upload allocation
    /// only for writable resources; immutable uploads release it after completion.
    fn create_buffer_image(&mut self, desc: GpuTextureDesc, format: vk::Format, pixels: &[u8], charge: Option<BackingCharge>) -> Result<Rc<Texture>, String> {
        if self.unusable() {
            return Err("Vulkan graphics executor is unavailable".into());
        }
        self.collect()?;
        let size = desc.size();
        let native = Image::allocate_levels(
            &self.core,
            ImageShape::from_desc(desc),
            format,
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            image_aspects(desc.format).0,
        )?;
        let staging = Rc::new(Allocation::new(&self.core, pixels.len(), Some(pixels), vk::BufferUsageFlags::TRANSFER_SRC)?);
        self.upload_image_storage(native.clone(), staging.clone(), desc, false, charge.clone(), None)?;
        Ok(Rc::new(Texture {
            owner: Some(TextureAllocation {
                #[cfg(feature = "extended-rendering")]
                format: desc.format,
                native,
                size,
                _charge: charge,
                // The pending upload owns staging until the fence. Only
                // CPU-patched slots reuse it after the initial transfer.
                upload: matches!(desc.update, GpuBufferUpdate::Dynamic | GpuBufferUpdate::Streamed).then_some(staging),
            }),
            retired: self.retired_tx.clone(),
        }))
    }

    /// Reuses both the sampled image and its mapped upload capacity after every
    /// previous capture/prepared/fence owner ends. A failure retains uncertain use.
    fn update_image(&mut self, source: &TextureVersion, native: &Rc<Texture>) -> Result<(), String> {
        if self.unusable() {
            return Err("Vulkan graphics executor is unavailable".into());
        }
        let upload = native.upload.as_ref().ok_or("immutable texture has no writable upload storage")?;
        let (desc, pixels) = source.upload_pixels()?;
        upload.overwrite(pixels.len(), Some(&pixels))?;
        self.upload_image_storage(native.native.clone(), upload.clone(), desc, true, Some(source.receipt()), Some(native.clone()))
    }

    /// Only actual native backings clone a producer; source versions and Core own none.
    pub(in crate::gpu::backends::vulkan) fn sender(&self) -> Sender<Retirement> {
        self.retired_tx.clone()
    }
    /// Final-owner packets have no remaining captured or submitted use. Destroy resource
    /// storage before refunding its reservation; only descriptor pools retain idle capacity.
    /// Failed executors destroy every packet and idle descriptor pool.
    pub(super) fn drain(&mut self) {
        let reuse = !self.unusable();
        if !reuse {
            self.pools.clear();
        }
        while let Ok(packet) = self.retired_rx.try_recv() {
            match packet {
                Retirement::Pool(pool) if reuse => self.pools.put(pool),
                packet => packet.discard(),
            }
        }
    }

    /// Shared ordinary/generic initialization retains commands, source and destination before
    /// submitting. A failed wait is terminal and keeps every referenced owner until idle/loss.
    pub(in crate::gpu::backends::vulkan) fn upload_image(
        &mut self,
        size: Size,
        format: vk::Format,
        pixels: Option<&[u8]>,
        receipt: Option<BackingCharge>,
    ) -> Result<Rc<Image>, String> {
        if self.unusable() {
            return Err("Vulkan graphics executor is unavailable".into());
        }
        self.collect()?;
        let native = Image::allocate(
            &self.core,
            size,
            format,
            vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_DST
                | if cfg!(feature = "extended-rendering") {
                    vk::ImageUsageFlags::TRANSFER_SRC
                } else {
                    vk::ImageUsageFlags::empty()
                },
            vk::ImageAspectFlags::COLOR,
        )?;
        let staging = Rc::new(Allocation::new(
            &self.core,
            rgba_bytes(size).map_err(|error| error.to_string())?,
            pixels,
            vk::BufferUsageFlags::TRANSFER_SRC,
        )?);
        let desc = GpuTextureDesc::sampled_2d(size, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Static);
        self.upload_image_storage(native.clone(), staging, desc, false, receipt, None)?;
        Ok(native)
    }

    /// Copies from already initialized reusable upload capacity. The transfer
    /// owns concrete source/destination memory before submission can become uncertain.
    fn upload_image_storage(
        &mut self,
        native: Rc<Image>,
        staging: Rc<Allocation>,
        desc: GpuTextureDesc,
        initialized: bool,
        receipt: Option<BackingCharge>,
        published: Option<Rc<Texture>>,
    ) -> Result<(), String> {
        if self.unusable() {
            return Err("Vulkan graphics executor is unavailable".into());
        }
        self.collect()?;
        let core = self.core.clone();
        let device = &core.device;
        let (aspect, transition) = image_aspects(desc.format);
        #[cfg(feature = "extended-rendering")]
        let levels = crate::gpu::resource::planes(desc)
            .map_err(|e| e.to_string())?
            .map(|(level, p)| (level, p.first, p.stencil));
        #[cfg(not(feature = "extended-rendering"))]
        let levels = desc.levels().map_err(|e| e.to_string())?.map(|level| (level, level.offset, None));
        let layers = ImageShape::from_desc(desc).layers;
        let range = vk::ImageSubresourceRange::default()
            .aspect_mask(transition)
            .level_count(desc.mip_count)
            .layer_count(layers);
        let command = unsafe {
            device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(self.uploads)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(1),
            )
        }
        .map_err(|error| core.failure("allocate image upload command", error))?[0];
        let pool = self.uploads;
        let command = ResourceGuard::new(command, |value| unsafe { device.free_command_buffers(pool, &[value]) });
        let fence = ResourceGuard::new(
            unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) }.map_err(|error| core.failure("create image upload fence", error))?,
            |value| unsafe { device.destroy_fence(value, None) },
        );
        unsafe {
            device
                .begin_command_buffer(
                    *command.get(),
                    &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )
                .map_err(|error| core.failure("begin image upload", error))?;
            let transition = |old, new, src, dst| {
                vk::ImageMemoryBarrier::default()
                    .old_layout(old)
                    .new_layout(new)
                    .src_access_mask(src)
                    .dst_access_mask(dst)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .image(native.raw)
                    .subresource_range(range)
            };
            device.cmd_pipeline_barrier(
                *command.get(),
                if initialized {
                    vk::PipelineStageFlags::VERTEX_SHADER | vk::PipelineStageFlags::FRAGMENT_SHADER
                } else {
                    vk::PipelineStageFlags::TOP_OF_PIPE
                },
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[transition(
                    if initialized {
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
                    } else {
                        vk::ImageLayout::UNDEFINED
                    },
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    if initialized {
                        vk::AccessFlags::SHADER_READ
                    } else {
                        vk::AccessFlags::empty()
                    },
                    vk::AccessFlags::TRANSFER_WRITE,
                )],
            );
            // SAFETY: The staging allocation uses these exact offsets.
            // Color regions start on a whole texel or block. Depth and
            // stencil transfers each start on a four-byte boundary and
            // specify exactly one aspect of the transitioned image.
            for (mip, (level, first, stencil)) in levels.enumerate() {
                let [width, height, slices] = level.extent;
                let depth = if desc.dimension == GpuTextureDimension::D3 { slices } else { 1 };
                for (offset, plane) in std::iter::once((first, aspect)).chain(stencil.map(|offset| (offset, vk::ImageAspectFlags::STENCIL))) {
                    let region = vk::BufferImageCopy::default()
                        .buffer_offset(offset)
                        .image_subresource(
                            vk::ImageSubresourceLayers::default()
                                .aspect_mask(plane)
                                .mip_level(mip as u32)
                                .layer_count(layers),
                        )
                        .image_extent(vk::Extent3D { width, height, depth });
                    device.cmd_copy_buffer_to_image(*command.get(), staging.raw, native.raw, vk::ImageLayout::TRANSFER_DST_OPTIMAL, &[region]);
                }
            }
            device.cmd_pipeline_barrier(
                *command.get(),
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::VERTEX_SHADER | vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[transition(
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    vk::AccessFlags::TRANSFER_WRITE,
                    vk::AccessFlags::SHADER_READ,
                )],
            );
            device
                .end_command_buffer(*command.get())
                .map_err(|error| core.failure("end image upload", error))?;
        }
        self.transfers.try_reserve(1).map_err(|error| error.to_string())?;
        let command = command.into_inner();
        let fence = fence.into_inner();
        self.transfers.push(Transfer {
            core: core.clone(),
            pool,
            command,
            fence,
            _staging: staging,
            _image: native.clone(),
            _published: published,
            _receipt: receipt,
            _capacity: Vec::new(),
        });
        // The aggregate is installed before submission: neither an error nor a failed wait can
        // release queued source/destination objects while native completion remains uncertain.
        // SAFETY: Transfer owns the recorded command, fence, staging and destination
        // before the queue can observe them, including an uncertain failure result.
        let submission = unsafe { device.queue_submit(core.queue, &[vk::SubmitInfo::default().command_buffers(&[command])], fence) };
        #[cfg(test)]
        let failure = self.upload_failure.take();
        #[cfg(test)]
        let submission = submission.and(match failure {
            Some(UploadFailure::Submit) => Err(vk::Result::ERROR_UNKNOWN),
            _ => Ok(()),
        });
        let completion = submission.and_then(|()| {
            #[cfg(test)]
            if matches!(failure, Some(UploadFailure::Wait)) {
                return Err(vk::Result::TIMEOUT);
            }
            // SAFETY: The installed transfer retains its fence until synchronization.
            unsafe { device.wait_for_fences(&[fence], true, u64::MAX) }
        });
        if let Err(error) = completion {
            self.health = Health::Failed;
            return Err(self.core.failure("complete graphics image upload", error));
        }
        self.transfers.pop();
        Ok(())
    }

    /// Host acquisition must also reject a failed executor, including frames without recorded blocks.
    pub(in crate::gpu::backends::vulkan) fn unusable(&self) -> bool {
        matches!(self.health, Health::Failed) || self.core.lost.get()
    }
}

impl Executor {
    /// Creates one exact layout/fixed-state executable for the compatible attachment signature.
    fn pipeline(&mut self, source: &PipelineVersion, pass: vk::RenderPass, signature: Signature) -> Result<Rc<Pipeline>, String> {
        if signature.depth.is_none() && (source.info().depth.write || source.info().depth.compare != GpuCompare::Always) {
            return Err("graphics pipeline requires a host depth attachment".into());
        }
        let core = self.core.clone();
        let device = &core.device;
        let mut groups = Vec::new();
        for group in 0..4 {
            let mut bindings = Vec::new();
            for binding in source.native_bindings() {
                let stage = if binding.stage == GpuShaderStage::Vertex {
                    vk::ShaderStageFlags::VERTEX
                } else {
                    vk::ShaderStageFlags::FRAGMENT
                };
                if matches!(binding.kind, GpuBindingKind::Uniform(_)) && uniform_group(binding.stage) == group {
                    bindings.push(
                        vk::DescriptorSetLayoutBinding::default()
                            .binding(binding.slot)
                            .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                            .descriptor_count(1)
                            .stage_flags(stage),
                    );
                } else if matches!(binding.kind, GpuBindingKind::SampledTexture(_)) && texture_group(binding.stage) == group {
                    bindings.push(
                        vk::DescriptorSetLayoutBinding::default()
                            .binding(binding.slot * 2)
                            .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                            .descriptor_count(1)
                            .stage_flags(stage),
                    );
                    bindings.push(
                        vk::DescriptorSetLayoutBinding::default()
                            .binding(binding.slot * 2 + 1)
                            .descriptor_type(vk::DescriptorType::SAMPLER)
                            .descriptor_count(1)
                            .stage_flags(stage),
                    );
                }
            }
            let raw = unsafe { device.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None) }
                .map_err(|error| core.failure("create graphics binding layout", error))?;
            groups.push(ResourceGuard::new(raw, |value| unsafe { device.destroy_descriptor_set_layout(value, None) }));
        }
        let raw_groups: Vec<_> = groups.iter().map(|value| *value.get()).collect();
        let layout = ResourceGuard::new(
            unsafe { device.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&raw_groups), None) }
                .map_err(|error| core.failure("create graphics pipeline layout", error))?,
            |value| unsafe { device.destroy_pipeline_layout(value, None) },
        );
        let vertex = ResourceGuard::new(
            unsafe {
                device.create_shader_module(
                    &vk::ShaderModuleCreateInfo::default().code(source.vertex_code().spirv().ok_or("Vulkan requires SPIR-V")?),
                    None,
                )
            }
            .map_err(|error| core.failure("create vertex shader", error))?,
            |value| unsafe { device.destroy_shader_module(value, None) },
        );
        let fragment = ResourceGuard::new(
            unsafe {
                device.create_shader_module(
                    &vk::ShaderModuleCreateInfo::default().code(source.fragment_code().spirv().ok_or("Vulkan requires SPIR-V")?),
                    None,
                )
            }
            .map_err(|error| core.failure("create fragment shader", error))?,
            |value| unsafe { device.destroy_shader_module(value, None) },
        );
        let vertex_entry = CString::new(source.vertex().artifact().entry.as_bytes()).map_err(|_| "invalid vertex entry name")?;
        let fragment_entry = CString::new(source.fragment().artifact().entry.as_bytes()).map_err(|_| "invalid fragment entry name")?;
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(*vertex.get())
                .name(&vertex_entry),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(*fragment.get())
                .name(&fragment_entry),
        ];
        let streams: Vec<_> = source
            .vertex_buffers()
            .iter()
            .map(|value| vk::VertexInputBindingDescription {
                binding: value.slot,
                stride: value.stride,
                input_rate: if matches!(value.step, GpuStepMode::Instance { .. }) {
                    vk::VertexInputRate::INSTANCE
                } else {
                    vk::VertexInputRate::VERTEX
                },
            })
            .collect();
        let attributes: Vec<_> = source
            .attributes()
            .iter()
            .map(|value| vk::VertexInputAttributeDescription {
                location: value.location,
                binding: value.slot,
                format: vertex_format(value.format),
                offset: value.offset,
            })
            .collect();
        let input = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(&streams)
            .vertex_attribute_descriptions(&attributes);
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(match crate::gpu::resource::primitive_list(source.info().primitive.topology) {
                GpuPrimitiveTopology::Points => vk::PrimitiveTopology::POINT_LIST,
                GpuPrimitiveTopology::Lines => vk::PrimitiveTopology::LINE_LIST,
                _ => vk::PrimitiveTopology::TRIANGLE_LIST,
            })
            .primitive_restart_enable(false);
        let viewport = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
        let state = source.info();
        let raster = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .line_width(state.rasterization.line_width)
            .rasterizer_discard_enable(state.rasterization.discard)
            .cull_mode(match state.rasterization.cull {
                GpuCullMode::FrontAndBack => vk::CullModeFlags::FRONT_AND_BACK,
                GpuCullMode::None => vk::CullModeFlags::NONE,
                GpuCullMode::Front => vk::CullModeFlags::FRONT,
                _ => vk::CullModeFlags::BACK,
            })
            .front_face(if state.rasterization.front_face == GpuFrontFace::Ccw {
                vk::FrontFace::COUNTER_CLOCKWISE
            } else {
                vk::FrontFace::CLOCKWISE
            });
        #[cfg(feature = "extended-rendering")]
        let raster = if let neocogi_com_sdk::ComOption::Some(bias) = state.depth.bias {
            raster
                .depth_bias_enable(true)
                .depth_bias_constant_factor(bias.units)
                .depth_bias_slope_factor(bias.factor)
        } else {
            raster
        };
        let mask = [crate::gpu::pipeline::sample_mask(state.multisample, signature.samples.as_raw())];
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(signature.samples)
            .sample_mask(&mask)
            .alpha_to_coverage_enable(state.multisample.alpha_to_coverage);
        let depth = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(signature.depth.is_some())
            .depth_write_enable(state.depth.write)
            .depth_compare_op(compare(state.depth.compare));
        #[cfg(feature = "extended-rendering")]
        let depth = if let neocogi_com_sdk::ComOption::Some(stencil) = state.stencil {
            depth
                .stencil_test_enable(true)
                .front(stencil::face(stencil.front))
                .back(stencil::face(stencil.back))
        } else {
            depth
        };
        let color = vk::PipelineColorBlendAttachmentState::default().color_write_mask(vk::ColorComponentFlags::from_raw(u32::from(state.blend.color_write)));
        let color = [match state.blend.blend {
            neocogi_com_sdk::ComOption::None => color.blend_enable(false),
            neocogi_com_sdk::ComOption::Some(GpuBlendComponents { color: rgb, alpha }) => {
                let (src_color, dst_color, color_op) = blend_equation(rgb);
                let (src_alpha, dst_alpha, alpha_op) = blend_equation(alpha);
                color
                    .blend_enable(true)
                    .src_color_blend_factor(src_color)
                    .dst_color_blend_factor(dst_color)
                    .color_blend_op(color_op)
                    .src_alpha_blend_factor(src_alpha)
                    .dst_alpha_blend_factor(dst_alpha)
                    .alpha_blend_op(alpha_op)
            }
        }];
        #[cfg(feature = "extended-rendering")]
        let colors: [_; 4] = std::array::from_fn(|i| {
            let color = if signature.integers & (1 << i) != 0 {
                color[0].blend_enable(false)
            } else {
                color[0]
            };
            if state.blend.color_outputs & signature.mask & (1 << i) == 0 {
                color.color_write_mask(vk::ColorComponentFlags::empty())
            } else {
                color
            }
        });
        #[cfg(feature = "extended-rendering")]
        let color = &colors[..signature.slots()];
        #[cfg(not(feature = "extended-rendering"))]
        let color = &color;
        let color = vk::PipelineColorBlendStateCreateInfo::default().attachments(color);
        #[cfg(feature = "extended-rendering")]
        let color = color.blend_constants(state.blend.constant);
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&[vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR]);
        // Static rasterizer discard omits fragment shader state. Vulkan
        // forbids listing the fragment stage in this case (VUID 06894).
        let active = if cfg!(feature = "extended-rendering") && state.rasterization.discard {
            &stages[..1]
        } else {
            &stages[..]
        };
        let descriptor = vk::GraphicsPipelineCreateInfo::default()
            .stages(active)
            .vertex_input_state(&input)
            .input_assembly_state(&assembly)
            .viewport_state(&viewport)
            .rasterization_state(&raster)
            .multisample_state(&multisample)
            .depth_stencil_state(&depth)
            .color_blend_state(&color)
            .dynamic_state(&dynamic)
            .layout(*layout.get())
            .render_pass(pass)
            .subpass(0);
        let raw = match unsafe { device.create_graphics_pipelines(vk::PipelineCache::null(), &[descriptor], None) } {
            Ok(values) => values[0],
            Err((values, error)) => {
                for value in values {
                    unsafe {
                        device.destroy_pipeline(value, None);
                    }
                }
                return Err(core.failure("create graphics pipeline", error));
            }
        };
        let groups: Vec<_> = groups.into_iter().map(ResourceGuard::into_inner).collect();
        // Exactly four layouts were created above, without foreign callbacks or count inputs.
        let groups: [vk::DescriptorSetLayout; 4] = groups.try_into().map_err(|_| "internal graphics layout count")?;
        let owner = PipelineAllocation {
            range: [state.depth.near, state.depth.far],
            _charges: source.receipts(),
            core: core.clone(),
            raw,
            groups,
            layout: layout.into_inner(),
        };
        let value = Rc::new(Pipeline {
            owner: Some(owner),
            retired: self.retired_tx.clone(),
        });
        Ok(value)
    }

    /// The actual acquired target must remain compatible, even after an asynchronous WSI rebuild.
    /// This local check runs before beginning the target render pass, including clear-only blocks.
    pub(in crate::gpu::backends::vulkan) fn admit(&self, block: &PreparedBlock, signature: Signature) -> Result<(), String> {
        if self.unusable() {
            return Err("Vulkan graphics executor is unavailable".into());
        }
        if !Rc::ptr_eq(&self.core, &block.0.core) || block.0.signature != signature {
            return Err("prepared graphics block belongs to another device or attachment signature".into());
        }
        Ok(())
    }

    /// Replays only native snapshots inside a host-owned pass; no recorded operation can select attachments.
    pub(in crate::gpu::backends::vulkan) fn record(
        &self,
        command: vk::CommandBuffer,
        block: &PreparedBlock,
        logical: Size,
        physical: Size,
        signature: Signature,
    ) -> Result<(), String> {
        self.admit(block, signature)?;
        let device = &self.core.device;
        #[cfg_attr(
            not(feature = "extended-rendering"),
            expect(clippy::unused_enumerate_index, reason = "only query slots use command positions")
        )]
        for (_position, operation) in block.0.commands.iter().enumerate() {
            let clip = match operation {
                PreparedCommand::Draw(draw) => draw.clip,
                PreparedCommand::Color(_, clip) | PreparedCommand::Depth(_, clip) => *clip,
                #[cfg(feature = "extended-rendering")]
                PreparedCommand::Stencil(_, _, _, clip) => *clip,
            };
            let Some(clip) = physical_rect(clip, logical, physical).map_err(|error| error.to_string())? else {
                continue;
            };
            let region = vk::Rect2D {
                offset: vk::Offset2D { x: clip.x as i32, y: clip.y as i32 },
                extent: vk::Extent2D { width: clip.width, height: clip.height },
            };
            // SAFETY: The host owns the active pass and every referenced native allocation.
            // All byte ranges, clip bounds, formats and draw counts came from checked snapshots.
            unsafe {
                match operation {
                    PreparedCommand::Color(rgba, _) => {
                        let value = rgba.to_le_bytes().map(|byte| f32::from(byte) / 255.);
                        device.cmd_clear_attachments(
                            command,
                            &[vk::ClearAttachment {
                                aspect_mask: vk::ImageAspectFlags::COLOR,
                                color_attachment: 0,
                                clear_value: vk::ClearValue {
                                    color: vk::ClearColorValue { float32: value },
                                },
                            }],
                            &[vk::ClearRect {
                                rect: region,
                                base_array_layer: 0,
                                layer_count: 1,
                            }],
                        );
                    }
                    #[cfg(feature = "extended-rendering")]
                    PreparedCommand::Stencil(pipeline, value, mask, _) => pipeline.record(command, region, *value, *mask),
                    PreparedCommand::Depth(value, _) => device.cmd_clear_attachments(
                        command,
                        &[vk::ClearAttachment {
                            aspect_mask: vk::ImageAspectFlags::DEPTH,
                            color_attachment: 0,
                            clear_value: vk::ClearValue {
                                depth_stencil: vk::ClearDepthStencilValue { depth: *value, stencil: 0 },
                            },
                        }],
                        &[vk::ClearRect {
                            rect: region,
                            base_array_layer: 0,
                            layer_count: 1,
                        }],
                    ),
                    PreparedCommand::Draw(draw) => {
                        let Some(view) = physical_rect(draw.viewport, logical, physical).map_err(|error| error.to_string())? else {
                            continue;
                        };
                        device.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, draw.pipeline.raw);
                        device.cmd_set_viewport(
                            command,
                            0,
                            &[vk::Viewport {
                                x: view.x as f32,
                                y: view.y as f32,
                                width: view.width as f32,
                                height: view.height as f32,
                                min_depth: draw.pipeline.range[0],
                                max_depth: draw.pipeline.range[1],
                            }],
                        );
                        device.cmd_set_scissor(command, 0, &[region]);
                        device.cmd_bind_descriptor_sets(command, vk::PipelineBindPoint::GRAPHICS, draw.pipeline.layout, 0, &draw.groups, &[]);
                        for (slot, buffer, offset) in &draw.vertices {
                            device.cmd_bind_vertex_buffers(command, *slot, &[buffer.allocation.raw], &[*offset]);
                        }
                        #[cfg(feature = "extended-rendering")]
                        let query = block.0.queries.as_ref().and_then(|q| q.slots.index(_position).map(|slot| (q.pool.raw, slot)));
                        #[cfg(feature = "extended-rendering")]
                        if let Some((pool, slot)) = query {
                            device.cmd_begin_query(command, pool, slot, vk::QueryControlFlags::empty());
                        }
                        match draw.range {
                            DrawRange::Vertices { first, count, instances } => {
                                #[cfg(feature = "extended-rendering")]
                                if let Some(binding) = &block.0.queries
                                    && let Some(index) = binding.slots.capture(_position)
                                {
                                    binding
                                        .pool
                                        .feedback
                                        .draw(command, index, || device.cmd_draw(command, count, instances, first, 0))?;
                                    continue;
                                }
                                device.cmd_draw(command, count, instances, first, 0)
                            }
                            DrawRange::Indices { first, count, instances } => {
                                let (buffer, format, offset) = draw.index.as_ref().ok_or("missing prepared index binding")?;
                                device.cmd_bind_index_buffer(command, buffer.allocation.raw, *offset, *format);
                                device.cmd_draw_indexed(command, count, instances, first, 0, 0);
                            }
                        }
                        #[cfg(feature = "extended-rendering")]
                        if let Some((pool, slot)) = query {
                            device.cmd_end_query(command, pool, slot);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Reserves a submission entry for a nonempty batch before acquiring a swapchain image.
    pub(in crate::gpu::backends::vulkan) fn reserve_submission(&mut self) -> Result<(), String> {
        self.submitted.try_reserve(1).map_err(|error| error.to_string())
    }

    /// Moves the recorded owners into previously reserved storage before native submission.
    /// The caller has retired any earlier entry for this same context-owned fence.
    pub(in crate::gpu::backends::vulkan) fn submitted(
        &mut self,
        fence: vk::Fence,
        blocks: Vec<PreparedBlock>,
        #[cfg(feature = "extended-rendering")] capture: Option<Rc<readback::Readback>>,
    ) {
        let retain = !blocks.is_empty();
        #[cfg(feature = "extended-rendering")]
        let retain = retain || capture.is_some();
        if retain {
            debug_assert!(self.submitted.len() < self.submitted.capacity());
            debug_assert!(self.submitted.iter().all(|entry| entry.fence != fence));
            self.submitted.push(Submitted {
                fence,
                _blocks: blocks,
                #[cfg(feature = "extended-rendering")]
                _capture: capture,
            });
        }
    }
}
impl Drop for Executor {
    /// All pending native uses end before descriptors, retirement packets and the upload pool are released.
    fn drop(&mut self) {
        self.core.wait_idle();
        self.health = Health::Failed;
        self.submitted.clear();
        self.transfers.clear();
        self.drain();
        unsafe {
            self.core.device.destroy_command_pool(self.uploads, None);
        }
    }
}

/// Stage-separated texture groups match the canonical shader profile.
fn texture_group(stage: GpuShaderStage) -> u32 {
    if stage == GpuShaderStage::Vertex { 0 } else { 2 }
}
/// Uniform groups are separate from sampled bindings within each stage.
fn uniform_group(stage: GpuShaderStage) -> u32 {
    texture_group(stage) + 1
}
/// Explicit source bytes retain their integer/normalized interpretation.
fn vertex_format(value: crate::gpu::vertex::Format) -> vk::Format {
    match value {
        crate::gpu::vertex::Format::Float32 => vk::Format::R32_SFLOAT,
        crate::gpu::vertex::Format::Float32x2 => vk::Format::R32G32_SFLOAT,
        crate::gpu::vertex::Format::Float32x3 => vk::Format::R32G32B32_SFLOAT,
        crate::gpu::vertex::Format::Float32x4 => vk::Format::R32G32B32A32_SFLOAT,
        crate::gpu::vertex::Format::Uint32 => vk::Format::R32_UINT,
        crate::gpu::vertex::Format::Uint32x2 => vk::Format::R32G32_UINT,
        crate::gpu::vertex::Format::Uint32x3 => vk::Format::R32G32B32_UINT,
        crate::gpu::vertex::Format::Uint32x4 => vk::Format::R32G32B32A32_UINT,
        crate::gpu::vertex::Format::Sint32 => vk::Format::R32_SINT,
        crate::gpu::vertex::Format::Sint32x2 => vk::Format::R32G32_SINT,
        crate::gpu::vertex::Format::Sint32x3 => vk::Format::R32G32B32_SINT,
        crate::gpu::vertex::Format::Sint32x4 => vk::Format::R32G32B32A32_SINT,
        crate::gpu::vertex::Format::Unorm8x4 => vk::Format::R8G8B8A8_UNORM,
    }
}
/// Converts one validated nonmipmapped filter.
fn filter(value: GpuFilter) -> vk::Filter {
    if value == GpuFilter::Nearest {
        vk::Filter::NEAREST
    } else {
        vk::Filter::LINEAR
    }
}
/// Converts one validated texture coordinate policy.
fn address(value: GpuAddressMode) -> vk::SamplerAddressMode {
    match value {
        GpuAddressMode::Clamp => vk::SamplerAddressMode::CLAMP_TO_EDGE,
        GpuAddressMode::Repeat => vk::SamplerAddressMode::REPEAT,
        _ => vk::SamplerAddressMode::MIRRORED_REPEAT,
    }
}
/// Converts one complete depth predicate.
fn compare(value: GpuCompare) -> vk::CompareOp {
    match value {
        GpuCompare::Never => vk::CompareOp::NEVER,
        GpuCompare::Less => vk::CompareOp::LESS,
        GpuCompare::Equal => vk::CompareOp::EQUAL,
        GpuCompare::LessEqual => vk::CompareOp::LESS_OR_EQUAL,
        GpuCompare::Greater => vk::CompareOp::GREATER,
        GpuCompare::NotEqual => vk::CompareOp::NOT_EQUAL,
        GpuCompare::GreaterEqual => vk::CompareOp::GREATER_OR_EQUAL,
        _ => vk::CompareOp::ALWAYS,
    }
}
/// Converts independent source/destination scaling factors.
fn factor(value: GpuBlendFactor) -> vk::BlendFactor {
    match value {
        GpuBlendFactor::Zero => vk::BlendFactor::ZERO,
        GpuBlendFactor::One => vk::BlendFactor::ONE,
        GpuBlendFactor::SrcColor => vk::BlendFactor::SRC_COLOR,
        GpuBlendFactor::OneMinusSrcColor => vk::BlendFactor::ONE_MINUS_SRC_COLOR,
        GpuBlendFactor::DstColor => vk::BlendFactor::DST_COLOR,
        GpuBlendFactor::OneMinusDstColor => vk::BlendFactor::ONE_MINUS_DST_COLOR,
        GpuBlendFactor::SrcAlpha => vk::BlendFactor::SRC_ALPHA,
        GpuBlendFactor::OneMinusSrcAlpha => vk::BlendFactor::ONE_MINUS_SRC_ALPHA,
        GpuBlendFactor::DstAlpha => vk::BlendFactor::DST_ALPHA,
        #[cfg(feature = "extended-rendering")]
        GpuBlendFactor::ConstantColor => vk::BlendFactor::CONSTANT_COLOR,
        #[cfg(feature = "extended-rendering")]
        GpuBlendFactor::OneMinusConstantColor => vk::BlendFactor::ONE_MINUS_CONSTANT_COLOR,
        #[cfg(feature = "extended-rendering")]
        GpuBlendFactor::ConstantAlpha => vk::BlendFactor::CONSTANT_ALPHA,
        #[cfg(feature = "extended-rendering")]
        GpuBlendFactor::OneMinusConstantAlpha => vk::BlendFactor::ONE_MINUS_CONSTANT_ALPHA,
        #[cfg(feature = "extended-rendering")]
        GpuBlendFactor::SrcAlphaSaturate => vk::BlendFactor::SRC_ALPHA_SATURATE,
        _ => vk::BlendFactor::ONE_MINUS_DST_ALPHA,
    }
}
/// Min/max carry no portable factors; supply canonical unused Vulkan factors privately.
fn blend_equation(value: GpuBlendEquation) -> (vk::BlendFactor, vk::BlendFactor, vk::BlendOp) {
    match value {
        GpuBlendEquation::Add { src, dst } => (factor(src), factor(dst), vk::BlendOp::ADD),
        GpuBlendEquation::Subtract { src, dst } => (factor(src), factor(dst), vk::BlendOp::SUBTRACT),
        GpuBlendEquation::ReverseSubtract { src, dst } => (factor(src), factor(dst), vk::BlendOp::REVERSE_SUBTRACT),
        GpuBlendEquation::Min => (vk::BlendFactor::ONE, vk::BlendFactor::ONE, vk::BlendOp::MIN),
        GpuBlendEquation::Max => (vk::BlendFactor::ONE, vk::BlendFactor::ONE, vk::BlendOp::MAX),
    }
}

#[cfg(test)]
#[path = "generic_tests.rs"]
pub(in crate::gpu::backends::vulkan) mod tests;

#[cfg(feature = "extended-rendering")]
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
