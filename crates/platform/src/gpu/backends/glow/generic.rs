//! Owned native realizations and one driver-local retirement/completion path for GL and WebGL.
use crate::gpu::{command::IndexFormat, resource::LinearRole};
use glow::HasContext;
use crate::gpu::{
    abi::*,
    command::{DrawRange, CommandCharge},
    native::NativeResources,
    resource::BackingCharge,
    scope::physical_rect,
};
use std::{
    ops::Deref,
    rc::Rc,
    sync::mpsc::{self, Sender, Receiver, SendError},
};
use super::{Core, Image, ImageAllocation, OutputState};
type BufferVersion = crate::gpu::resource::BufferVersion<Backend>;
type TextureVersion = crate::gpu::resource::TextureVersion<Backend>;
type SamplerVersion = crate::gpu::resource::SamplerVersion<Backend>;
type PipelineVersion = crate::gpu::resource::PipelineVersion<Backend>;
type Draw = crate::gpu::command::Draw<Backend>;
/// WebGL builds a typed view into the byte slice. Verify alignment and
/// whole element length before glow constructs a borrowed typed slice.
/// Native GL accepts unaligned byte pointers with UNPACK_ALIGNMENT=1.
fn unpack_slice(data: &[u8], _element: u32) -> Result<&[u8], String> {
    #[cfg(target_arch = "wasm32")]
    {
        let alignment = match _element {
            glow::BYTE | glow::UNSIGNED_BYTE => 1,
            glow::SHORT
            | glow::UNSIGNED_SHORT
            | glow::HALF_FLOAT
            | glow::UNSIGNED_SHORT_5_6_5
            | glow::UNSIGNED_SHORT_4_4_4_4
            | glow::UNSIGNED_SHORT_5_5_5_1 => 2,
            _ => 4,
        };
        if !data.as_ptr().addr().is_multiple_of(alignment) || !data.len().is_multiple_of(alignment) {
            return Err("misaligned WebGL texture upload".into());
        }
    }
    Ok(data)
}

/// Compressed uploads consume encoded blocks without external component
/// or scalar arguments. Ordinary images require both for every write.
#[derive(Clone, Copy)]
enum Encoding {
    /// Internal format, input channels and scalar or packed word.
    Texels(u32, u32, u32),
    /// Exact ETC2 or EAC internal format for a 4 by 4 block stream.
    #[cfg(feature = "extended-rendering")]
    Blocks(u32),
}

impl Encoding {
    /// Upload one complete mip. GL addresses a cube face as a separate
    /// 2D target and consumes a layer or volume stack with a single 3D call.
    ///
    /// # Safety
    /// The owning context must be current and its unpack state reset.
    /// The bound immutable image, level footprint and complete slice
    /// must have the same admitted format and dimensions.
    unsafe fn write_level(self, gl: &glow::Context, target: u32, mip: i32, level: GpuTextureLevel, data: &[u8]) -> Result<(), String> {
        let [w, h, _z] = level.extent.map(|v| v as i32);
        #[cfg(feature = "extended-rendering")]
        if matches!(target, glow::TEXTURE_3D | glow::TEXTURE_2D_ARRAY) {
            // SAFETY: the caller supplied the exact tightly packed layer
            // stack. The descriptor excludes compressed volume textures.
            unsafe {
                match self {
                    Self::Texels(_, channels, element) => gl.tex_sub_image_3d(
                        target,
                        mip,
                        0,
                        0,
                        0,
                        w,
                        h,
                        _z,
                        channels,
                        element,
                        glow::PixelUnpackData::Slice(Some(unpack_slice(data, element)?)),
                    ),
                    Self::Blocks(format) => {
                        gl.compressed_tex_sub_image_3d(target, mip, 0, 0, 0, w, h, _z, format, glow::CompressedPixelUnpackData::Slice(data))
                    }
                }
            }
            return Ok(());
        }
        for (index, bytes) in data.chunks_exact(level.slice as usize).enumerate() {
            let face = if target == glow::TEXTURE_CUBE_MAP {
                glow::TEXTURE_CUBE_MAP_POSITIVE_X + index as u32
            } else {
                target
            };
            // SAFETY: one complete face or one 2D level, with no row or
            // slice padding. The six face enums follow canonical upload order.
            unsafe {
                match self {
                    Self::Texels(_, channels, element) => gl.tex_sub_image_2d(
                        face,
                        mip,
                        0,
                        0,
                        w,
                        h,
                        channels,
                        element,
                        glow::PixelUnpackData::Slice(Some(unpack_slice(bytes, element)?)),
                    ),
                    #[cfg(feature = "extended-rendering")]
                    Self::Blocks(format) => gl.compressed_tex_sub_image_2d(face, mip, 0, 0, w, h, format, glow::CompressedPixelUnpackData::Slice(bytes)),
                }
            }
        }
        Ok(())
    }
}

/// Exact native storage for a canonical color payload. The unpack
/// format and element type apply to both creation and replacement.
fn sampled_format(format: GpuTextureFormat) -> Option<Encoding> {
    #[cfg(feature = "extended-rendering")]
    if format.info().ok()?.compressed() {
        return Some(Encoding::Blocks(match format {
            GpuTextureFormat::EacR11Unorm => glow::COMPRESSED_R11_EAC,
            GpuTextureFormat::EacR11Snorm => glow::COMPRESSED_SIGNED_R11_EAC,
            GpuTextureFormat::EacRg11Unorm => glow::COMPRESSED_RG11_EAC,
            GpuTextureFormat::EacRg11Snorm => glow::COMPRESSED_SIGNED_RG11_EAC,
            GpuTextureFormat::Etc2Rgb8Unorm => glow::COMPRESSED_RGB8_ETC2,
            GpuTextureFormat::Etc2Rgb8Srgb => glow::COMPRESSED_SRGB8_ETC2,
            GpuTextureFormat::Etc2Rgb8A1Unorm => glow::COMPRESSED_RGB8_PUNCHTHROUGH_ALPHA1_ETC2,
            GpuTextureFormat::Etc2Rgb8A1Srgb => glow::COMPRESSED_SRGB8_PUNCHTHROUGH_ALPHA1_ETC2,
            GpuTextureFormat::Etc2Rgba8Unorm => glow::COMPRESSED_RGBA8_ETC2_EAC,
            GpuTextureFormat::Etc2Rgba8Srgb => glow::COMPRESSED_SRGB8_ALPHA8_ETC2_EAC,
            _ => return None,
        }));
    }
    let (internal, channels, element) = match format {
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgb8Unorm => (glow::RGB8, glow::RGB, glow::UNSIGNED_BYTE),
        GpuTextureFormat::Rgba8Unorm => (glow::RGBA8, glow::RGBA, glow::UNSIGNED_BYTE),
        GpuTextureFormat::Rgba8Srgb => (glow::SRGB8_ALPHA8, glow::RGBA, glow::UNSIGNED_BYTE),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::R8Sint => (glow::R8I, glow::RED_INTEGER, glow::BYTE),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::R8Uint => (glow::R8UI, glow::RED_INTEGER, glow::UNSIGNED_BYTE),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::R16Sint => (glow::R16I, glow::RED_INTEGER, glow::SHORT),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::R16Uint => (glow::R16UI, glow::RED_INTEGER, glow::UNSIGNED_SHORT),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::R32Sint => (glow::R32I, glow::RED_INTEGER, glow::INT),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::R32Uint => (glow::R32UI, glow::RED_INTEGER, glow::UNSIGNED_INT),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rg8Sint => (glow::RG8I, glow::RG_INTEGER, glow::BYTE),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rg8Uint => (glow::RG8UI, glow::RG_INTEGER, glow::UNSIGNED_BYTE),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rg16Sint => (glow::RG16I, glow::RG_INTEGER, glow::SHORT),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rg16Uint => (glow::RG16UI, glow::RG_INTEGER, glow::UNSIGNED_SHORT),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rg32Sint => (glow::RG32I, glow::RG_INTEGER, glow::INT),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rg32Uint => (glow::RG32UI, glow::RG_INTEGER, glow::UNSIGNED_INT),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgba8Sint => (glow::RGBA8I, glow::RGBA_INTEGER, glow::BYTE),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgba8Uint => (glow::RGBA8UI, glow::RGBA_INTEGER, glow::UNSIGNED_BYTE),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgba16Sint => (glow::RGBA16I, glow::RGBA_INTEGER, glow::SHORT),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgba16Uint => (glow::RGBA16UI, glow::RGBA_INTEGER, glow::UNSIGNED_SHORT),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgba32Sint => (glow::RGBA32I, glow::RGBA_INTEGER, glow::INT),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgba32Uint => (glow::RGBA32UI, glow::RGBA_INTEGER, glow::UNSIGNED_INT),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgb10A2Uint => (glow::RGB10_A2UI, glow::RGBA_INTEGER, glow::UNSIGNED_INT_2_10_10_10_REV),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Depth16Unorm => (glow::DEPTH_COMPONENT16, glow::DEPTH_COMPONENT, glow::UNSIGNED_SHORT),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Depth24Unorm => (glow::DEPTH_COMPONENT24, glow::DEPTH_COMPONENT, glow::UNSIGNED_INT),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Depth32Float => (glow::DEPTH_COMPONENT32F, glow::DEPTH_COMPONENT, glow::FLOAT),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Depth24Stencil8 => (glow::DEPTH24_STENCIL8, glow::DEPTH_STENCIL, glow::UNSIGNED_INT_24_8),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Depth32FloatStencil8 => (glow::DEPTH32F_STENCIL8, glow::DEPTH_STENCIL, glow::FLOAT_32_UNSIGNED_INT_24_8_REV),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::R8Unorm => (glow::R8, glow::RED, glow::UNSIGNED_BYTE),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rg8Unorm => (glow::RG8, glow::RG, glow::UNSIGNED_BYTE),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::R8Snorm => (glow::R8_SNORM, glow::RED, glow::BYTE),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rg8Snorm => (glow::RG8_SNORM, glow::RG, glow::BYTE),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgba8Snorm => (glow::RGBA8_SNORM, glow::RGBA, glow::BYTE),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::R16Float => (glow::R16F, glow::RED, glow::HALF_FLOAT),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rg16Float => (glow::RG16F, glow::RG, glow::HALF_FLOAT),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgba16Float => (glow::RGBA16F, glow::RGBA, glow::HALF_FLOAT),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::R32Float => (glow::R32F, glow::RED, glow::FLOAT),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rg32Float => (glow::RG32F, glow::RG, glow::FLOAT),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgba32Float => (glow::RGBA32F, glow::RGBA, glow::FLOAT),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgb565Unorm => (glow::RGB565, glow::RGB, glow::UNSIGNED_SHORT_5_6_5),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgba4Unorm => (glow::RGBA4, glow::RGBA, glow::UNSIGNED_SHORT_4_4_4_4),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgb5A1Unorm => (glow::RGB5_A1, glow::RGBA, glow::UNSIGNED_SHORT_5_5_5_1),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgb10A2Unorm => (glow::RGB10_A2, glow::RGBA, glow::UNSIGNED_INT_2_10_10_10_REV),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::R11G11B10Float => (glow::R11F_G11F_B10F, glow::RGB, glow::UNSIGNED_INT_10F_11F_11F_REV),
        #[cfg(feature = "extended-rendering")]
        GpuTextureFormat::Rgb9E5Float => (glow::RGB9_E5, glow::RGB, glow::UNSIGNED_INT_5_9_9_9_REV),
        _ => return None,
    };
    Some(Encoding::Texels(internal, channels, element))
}

type Block = crate::gpu::record::Block<Backend>;
type Command = crate::gpu::command::Command<Backend>;

/// GL std140 rounds block ends to sixteen bytes, independently of exact WGSL spans.
/// The same checked extent governs native allocation and selected uniform ranges.
fn uniform_extent(logical_bytes: u64) -> Result<i32, String> {
    logical_bytes
        .checked_next_multiple_of(16)
        .and_then(|bytes| i32::try_from(bytes).ok())
        .ok_or_else(|| "native uniform extent exceeds GL limits".into())
}

/// Select a legal target, usage and native allocation size before any
/// binding changes. Refresh and initial upload use the same admission.
fn buffer_layout(source: &BufferVersion) -> Result<(u32, u32, i32), String> {
    let target = match source.role() {
        LinearRole::Index => glow::ELEMENT_ARRAY_BUFFER,
        // Select the padded store for buffers with both vertex and uniform access.
        LinearRole::Buffer(mask) if mask.contains(GpuBufferUsage::UNIFORM) => glow::UNIFORM_BUFFER,
        LinearRole::Buffer(_) => glow::ARRAY_BUFFER,
    };
    let hint = match source.update() {
        GpuBufferUpdate::Static => glow::STATIC_DRAW,
        GpuBufferUpdate::Dynamic => glow::DYNAMIC_DRAW,
        GpuBufferUpdate::Streamed => glow::STREAM_DRAW,
        #[cfg(feature = "extended-rendering")]
        GpuBufferUpdate::Device => glow::STATIC_DRAW,
        _ => return Err("invalid buffer usage".into()),
    };
    let len = source.bytes().as_slice().len();
    let native_len = if target == glow::UNIFORM_BUFFER {
        uniform_extent(len as u64)?
    } else {
        i32::try_from(len).map_err(|_| "native buffer capacity exceeds GL limits")?
    };
    Ok((target, hint, native_len))
}

/// Statically selected resource family; its native objects are never Rust trait objects over COM.
pub struct Backend;
/// Exclusive native construction capability; only this backend owns an executor reference.
pub struct Preparation<'a> {
    /// The existing driver owns queues and completion tracking, not the shared physical core.
    executor: &'a mut Executor,
}
impl NativeResources for Backend {
    #[cfg(feature = "extended-rendering")]
    fn render_extent(core: &Self::Core) -> [u32; 2] {
        core.render_extent
    }
    #[cfg(feature = "extended-rendering")]
    fn texture_limits(core: &Self::Core) -> [u32; 3] {
        core.texture_limits
    }
    #[cfg(all(feature = "extended-rendering", target_arch = "wasm32"))]
    fn sampled_limits(core: &Self::Core, format: GpuTextureFormat, _dimension: GpuTextureDimension) -> Option<[u32; 4]> {
        // WebGL cannot upload a non-null FLOAT_32_UNSIGNED_INT_24_8_REV source.
        if format == GpuTextureFormat::Depth32FloatStencil8 || (format.info().ok()?.compressed() && !core.etc2) {
            return None;
        }
        Some([u32::MAX; 4])
    }
    #[cfg(feature = "extended-rendering")]
    fn binding_limits(core: &Self::Core) -> crate::render::shader::BindingLimits {
        core.bindings
    }
    #[cfg(feature = "extended-rendering")]
    fn line_widths(core: &Self::Core) -> [f32; 2] {
        core.line_widths
    }
    #[cfg(feature = "extended-rendering")]
    fn point_sizes(core: &Self::Core) -> [f32; 2] {
        core.point_sizes
    }
    fn interstage_components(core: &Self::Core) -> (u32, u32) {
        core.interstage
    }
    fn shader_target(_core: &Self::Core) -> crate::render::shader::ShaderTarget {
        crate::render::shader::ShaderTarget::GlslEs300
    }
    type Core = Core;
    type Buffer = Buffer;
    type Image = Image;
    type Sampler = Sampler;
    type Pipeline = Pipeline;
    type PipelineKey = bool;
    type Preparation<'a> = Preparation<'a>;
    #[cfg(feature = "extended-rendering")]
    fn transform_feedback(core: &Core) -> bool {
        core.feedback
    }
    fn storage_available(core: &Core) -> Result<(), String> {
        core.current()
    }
    fn core<'a>(preparation: &'a Preparation<'_>) -> &'a Rc<Core> {
        &preparation.executor.core
    }
    fn check(preparation: &mut Preparation<'_>) -> Result<(), String> {
        preparation.executor.core.current()?;
        preparation.executor.check()
    }
    fn image_core(image: &Image) -> &Rc<Core> {
        &image.core
    }
    #[cfg(feature = "extended-rendering")]
    fn image_format(image: &Image) -> GpuTextureFormat {
        image.format
    }
    #[cfg(feature = "extended-rendering")]
    fn attachment_limits(core: &Self::Core, format: GpuTextureFormat) -> Option<crate::gpu::native::AttachmentLimits> {
        // RGBA/UNSIGNED_BYTE cannot preserve ten-bit normalized components.
        // Require an exact readback path before advertising this storage.
        if format == GpuTextureFormat::Rgb10A2Unorm {
            return None;
        }
        if format != GpuTextureFormat::Stencil8 {
            sampled_format(format)?;
        }
        let mut limits = crate::gpu::native::AttachmentLimits::new(format, Self::render_extent(core))?;
        limits.multisample_extent = limits.extent.map(|n| n.min(core.multisample.side(format)));
        Some(limits)
    }
    fn image_size(image: &Image) -> Size {
        image.size
    }
    fn buffer(source: &BufferVersion, preparation: &mut Preparation<'_>) -> Result<Rc<Buffer>, String> {
        preparation.executor.create_buffer(source)
    }
    /// BufferSubData preserves the same native name and fixed storage allocation.
    fn update_buffer(source: &BufferVersion, native: &Rc<Buffer>, preparation: &mut Preparation<'_>) -> Result<(), String> {
        let executor = &mut preparation.executor;
        executor.core.current()?;
        executor.uploads.try_reserve(1).map_err(|error| error.to_string())?;
        let (target, _, native_len) = buffer_layout(source)?;
        let range = source.dirty_range();
        executor.uploads.push(Upload::Buffer { _resource: native.clone() });
        let bytes = source.bytes().as_slice();
        // SAFETY: The owning context is current and common admission ended all
        // older logical/native use before these fixed-range writes.
        unsafe {
            executor.gl.bind_vertex_array(None);
            executor.gl.bind_buffer(target, Some(native.raw));
            executor.gl.buffer_sub_data_u8_slice(target, range.start as i32, &bytes[range.clone()]);
            // An allocation-only slot has undefined GL contents until the
            // first full refresh. Initialize the hidden uniform tail as well.
            let padding = native_len as usize - bytes.len();
            if padding != 0 && range.end == bytes.len() {
                executor.gl.buffer_sub_data_u8_slice(target, bytes.len() as i32, &[0; 15][..padding]);
            }
            executor.gl.bind_buffer(target, None);
        }
        executor.check()
    }
    /// Pixel replacement writes existing image storage; earlier captures forbid entry.
    fn update_image(source: &TextureVersion, native: &Rc<Image>, preparation: &mut Preparation<'_>) -> Result<(), String> {
        let (desc, bytes) = source.upload_pixels()?;
        let executor = &mut preparation.executor;
        executor.core.current()?;
        executor.uploads.try_reserve(1).map_err(|error| error.to_string())?;
        executor.uploads.push(Upload::Image {
            _image: native.clone(),
            _receipt: Some(source.receipt()),
        });
        let levels = desc.levels().map_err(|e| e.to_string())?;
        let encoding = sampled_format(desc.format).ok_or("unsupported sampled texture encoding")?;
        // SAFETY: The full initialized level matches this existing image,
        // unpack addressing is reset before the CPU slice reaches GL, and concrete
        // completion/capture ownership ended before slot reuse.
        unsafe {
            super::GLRenderer::prepare_upload(&executor.gl);
            executor.gl.bind_texture(native.target, Some(native.raw));
            for (mip, level) in levels.enumerate() {
                let data = level.bytes(&bytes).map_err(|e| e.to_string())?;
                encoding.write_level(&executor.gl, native.target, mip as i32, level, data)?;
            }
            executor.gl.bind_texture(native.target, None);
        }
        executor.check()
    }
    fn sampler(source: &SamplerVersion, preparation: &mut Preparation<'_>) -> Result<Rc<Sampler>, String> {
        preparation.executor.create_sampler(source)
    }
    fn pipeline(source: &PipelineVersion, key: &bool, preparation: &mut Preparation<'_>) -> Result<Rc<Pipeline>, String> {
        preparation.executor.create_pipeline(source, *key)
    }
    fn image(source: &TextureVersion, preparation: &mut Preparation<'_>) -> Result<Rc<Image>, String> {
        let executor = &mut preparation.executor;
        if let Some(image) = source.imported_image() {
            executor.uploads.try_reserve(1).map_err(|error| error.to_string())?;
            executor.uploads.push(Upload::Image {
                _image: image.clone(),
                _receipt: Some(source.receipt()),
            });
            return Ok(image.clone());
        }
        let (desc, bytes) = source.upload_pixels()?;
        let format = sampled_format(desc.format).ok_or("unsupported sampled texture encoding")?;
        executor.create_texture(desc, format, Some(&bytes), Some(source.receipt()), true)
    }
}

/// Owned packets contain no sender, driver, Domain, source version or public COM resource.
pub(in crate::gpu::backends::glow) enum Retirement {
    /// Vertex/index/uniform allocation and its opaque receipt.
    Buffer(BufferAllocation),
    /// Immutable sampling state.
    Sampler(SamplerAllocation),
    /// Linked program and source/dependency receipts only.
    Program(ProgramAllocation),
    /// Shared raw pixels, also retained independently by attachments when needed.
    Image(Rc<ImageAllocation>),
    /// Raw framebuffer plus sender-free image allocation lifetime.
    Framebuffer(super::FramebufferAllocation),
}
/// Driver-only retirement observes owned payloads without looking them up or reusing them.
fn discard(retired: Retirement) {
    match retired {
        Retirement::Buffer(value) => drop(value),
        Retirement::Sampler(value) => drop(value),
        Retirement::Program(value) => drop(value),
        Retirement::Image(value) => drop(value),
        Retirement::Framebuffer(value) => drop(value),
    }
}
/// Concrete shared storage uses one destruction rule for vertex/index buffers and uniform payloads.
macro_rules! allocation {
    ($backing:ident,$allocation:ident,$handle:ty,$delete:ident,$variant:ident) => {
        /// Self-contained actual native allocation with narrow lifetime and accounting only.
        pub struct $allocation {
            /// Actual owning context, independent of driver/queue lifetime.
            core: Rc<Core>,
            /// One native name, deleted exactly once after all actual uses have ended.
            raw: $handle,
            /// Reserved bytes/capacity are refunded after native destruction.
            _charge: BackingCharge,
        }
        impl Drop for $allocation {
            fn drop(&mut self) {
                if self.core.for_drop() {
                    // SAFETY: Physical context was selected and the last actual native owner is releasing.
                    unsafe { self.core.dispatch().$delete(self.raw) };
                }
            }
        }
        /// Notifying wrapper shared by immutable versions and actual native work.
        pub struct $backing {
            /// Only final Drop takes/moves allocation ownership into the message.
            allocation: Option<$allocation>,
            /// Producers stay outside allocation packets and hardware core.
            retired: Sender<Retirement>,
        }
        impl Deref for $backing {
            type Target = $allocation;
            fn deref(&self) -> &$allocation {
                self.allocation.as_ref().expect("live native backing")
            }
        }
        impl Drop for $backing {
            fn drop(&mut self) {
                if let Some(allocation) = self.allocation.take()
                    && let Err(SendError(retired)) = self.retired.send(Retirement::$variant(allocation))
                {
                    discard(retired);
                }
            }
        }
    };
}
allocation!(Buffer, BufferAllocation, glow::Buffer, delete_buffer, Buffer);
allocation!(Sampler, SamplerAllocation, glow::Sampler, delete_sampler, Sampler);
/// Linked program packet cannot retain its parent pipeline or any shader version.
pub struct ProgramAllocation {
    /// Program's physical context lifetime.
    core: Rc<Core>,
    /// Exactly one successfully linked native program.
    raw: glow::Program,
    /// Definition and both shader reservations, with no source-owner back-edge.
    _charges: [BackingCharge; 3],
}
impl Drop for ProgramAllocation {
    fn drop(&mut self) {
        if self.core.for_drop() {
            // SAFETY: This program's actual physical context is current and all native users ended.
            unsafe { self.core.dispatch().delete_program(self.raw) };
        }
    }
}
/// Native target variant retains immutable execution metadata, not its logical parent.
pub struct Pipeline {
    /// Moved to retirement only by final backing destruction.
    allocation: Option<ProgramAllocation>,
    /// Notification belongs to the backing, never the packet or context owner.
    retired: Sender<Retirement>,
    /// Exact fixed state needed by replay after the source version expires.
    info: GpuPipelineInfo,
    /// Checked attributes copied once at successful variant construction.
    attributes: Vec<crate::gpu::vertex::Attribute>,
    /// Generic attribute values must be restored after disabling arrays on every draw.
    #[cfg(feature = "extended-rendering")]
    constants: Vec<GpuVertexAttribute>,
    /// Checked stream stepping copied once at successful variant construction.
    layouts: Vec<GpuVertexBufferLayout>,
    /// Private target-coordinate adaptation location, not shader-compiler target policy.
    target_height: Option<glow::UniformLocation>,
    /// Linked default uniforms for each active stage. A compiler may
    /// remove entire rows of unused slots, including all level guards.
    #[cfg(feature = "extended-rendering")]
    metadata: Vec<(GpuShaderStage, [Option<glow::UniformLocation>; 8])>,
}
impl Deref for Pipeline {
    type Target = ProgramAllocation;
    fn deref(&self) -> &ProgramAllocation {
        self.allocation.as_ref().expect("live native program")
    }
}
impl Drop for Pipeline {
    fn drop(&mut self) {
        if let Some(allocation) = self.allocation.take()
            && let Err(SendError(retired)) = self.retired.send(Retirement::Program(allocation))
        {
            discard(retired);
        }
    }
}
/// Opaque prepared native commands can outlive public resources and their driver facade.
#[derive(Clone)]
pub struct PreparedBlock {
    /// Native-only snapshots and original metadata accounting.
    data: Rc<PreparedData>,
}
#[cfg(test)]
impl PreparedBlock {
    /// Copy names without extending storage lifetime.
    pub(super) fn last_buffers(&self) -> [glow::Buffer; 2] {
        let PreparedCommand::Draw(draw) = self.data.commands.last().unwrap() else {
            panic!("expected draw")
        };
        [draw.vertices[0].1.raw, draw.index.as_ref().unwrap().0.raw]
    }
    /// Strip the final vertex slot to force a lookup failure after earlier
    /// commands have issued. This fixture must still own its data exclusively.
    pub(super) fn remove_last_vertices(&mut self) {
        let data = Rc::get_mut(&mut self.data).unwrap();
        let PreparedCommand::Draw(last) = data.commands.last_mut().unwrap() else {
            panic!("expected draw")
        };
        last.vertices.clear();
    }

    /// Native test observation checks actual warm program reuse without an instrumentation cache.
    pub(super) fn first_pipeline(&self) -> Rc<Pipeline> {
        let PreparedCommand::Draw(draw) = &self.data.commands[0] else {
            panic!("draw")
        };
        draw.pipeline.clone()
    }
}
/// Native representations retain no entire sealed block or Domain.
struct PreparedData {
    /// Pass-specific query storage, retained as long as the submitted commands.
    #[cfg(feature = "extended-rendering")]
    queries: Option<crate::gpu::query::Binding<super::QueryPool>>,
    /// Concrete compatible physical context, never the renderer facade.
    core: Rc<Core>,
    /// Coordinate/winding adaptation is part of the prepared target contract.
    offscreen: bool,
    /// Exact painter-order native operations.
    commands: Vec<PreparedCommand>,
    /// Original source capacity, no admission authority.
    _capacity: Vec<CommandCharge>,
}
/// Real fence ownership covers draws, initialization and output attachments independently.
struct Submitted {
    /// Fence created on this same context; successful observation releases the complete batch.
    fence: glow::Fence,
    /// Actual native resources for every issued draw.
    _blocks: Vec<PreparedBlock>,
    /// Actual unpublished/native initialization owners, not CPU sources.
    _uploads: Vec<Upload>,
    /// Destination owner remains present for clear-only and uncertain frames too.
    _targets: Vec<Rc<OutputState>>,
    /// Original capacity remains charged through asynchronous initialization.
    _capacity: Vec<CommandCharge>,
}
/// Issued initialization tracks actual storage even before its source slot can be published.
enum Upload {
    /// Vertex/index/uniform creation share native storage ownership.
    Buffer { _resource: Rc<Buffer> },
    /// Imports retain their own use charge independently from a shared image's lifetime.
    Image { _image: Rc<Image>, _receipt: Option<BackingCharge> },
}
/// Complete immutable native draw, with no source versions or drawing authority.
struct PreparedDraw {
    /// Linked target variant and copied fixed/layout state.
    pipeline: Rc<Pipeline>,
    /// Exact slots, native allocation owners and validated byte bases.
    vertices: Vec<(u32, Rc<Buffer>, u64)>,
    /// Exact index allocation, interpretation and byte base.
    index: Option<(Rc<Buffer>, IndexFormat, u64)>,
    /// Image/sampler pairs retain per-import use accounting independently of physical sharing.
    textures: Vec<(u32, Rc<Image>, Rc<Sampler>, BackingCharge)>,
    /// Persistent uniform backing, logical offset and private std140 binding extent.
    uniforms: Vec<(u32, Rc<Buffer>, u64, i32)>,
    /// Values ordered exactly as the linked pipeline's stage locations.
    #[cfg(feature = "extended-rendering")]
    metadata: Vec<crate::gpu::resource::metadata::StageMetadata>,
    /// Already checked direct primitive range.
    range: DrawRange,
    /// Flattened host-bounded viewport mapping.
    viewport: Rect,
    /// Flattened host-bounded raster-write region.
    clip: Rect,
}
/// One closed native operation set shared by UI and callers.
enum PreparedCommand {
    /// Exact immutable binding state.
    Draw(PreparedDraw),
    /// Unblended color replacement inside an admitted clip.
    Color(u32, Rect),
    /// Regional normalized depth replacement.
    Depth(f32, Rect),
    /// Low eight bits of the value and write mask.
    #[cfg(feature = "extended-rendering")]
    Stencil(u8, u8, Rect),
}
/// Existing driver owns work and retirement endpoints; no global resource realization maps remain.
pub(in crate::gpu::backends::glow) struct Executor {
    /// Dispatch selected through the actual physical owner.
    gl: Rc<glow::Context>,
    /// Hardware-only shared lifetime, with neither channel endpoint nor submitted work.
    core: Rc<Core>,
    /// Only an executing frame may retain attribute references. Closed
    /// before any pending block can retire, including on forgotten frames.
    active_array: Option<glow::VertexArray>,
    /// Supplies clones only when concrete native backings are realized.
    retired_tx: Sender<Retirement>,
    /// Sole receiver for this existing driver state.
    retired_rx: Receiver<Retirement>,
    /// Actual issued immediate draw owners survive frame abandonment.
    pending: Vec<PreparedBlock>,
    /// Initialization is tracked even without an acquired rendering target.
    uploads: Vec<Upload>,
    /// Clear-only outputs need attachment ownership independently of block count.
    pending_targets: Vec<Rc<OutputState>>,
    /// Real native fence/completion ownership.
    submitted: Vec<Submitted>,
    /// Source capacity follows preparatory native work through completion.
    upload_capacity: Vec<CommandCharge>,
}
impl Executor {
    /// Creates only driver-private state and transport; resources remain lazy object-owned realizations.
    pub(in crate::gpu::backends::glow) fn new(core: Rc<Core>) -> Self {
        let gl = core.dispatch().clone();
        let (retired_tx, retired_rx) = mpsc::channel();
        Self {
            gl,
            core,
            active_array: None,
            retired_tx,
            retired_rx,
            pending: Vec::new(),
            uploads: Vec::new(),
            pending_targets: Vec::new(),
            submitted: Vec::new(),
            upload_capacity: Vec::new(),
        }
    }
    /// Observe the name without extending any ownership.
    #[cfg(test)]
    pub(super) fn frame_array(&self) -> Option<glow::VertexArray> {
        self.active_array
    }

    /// Only concrete native creation receives a producer clone.
    pub(in crate::gpu::backends::glow) fn sender(&self) -> Sender<Retirement> {
        self.retired_tx.clone()
    }
    /// Drops safe owned packets; a failed poll never prevents unrelated retirement maintenance.
    pub(super) fn drain(&self) -> bool {
        let mut released = false;
        while let Ok(retired) = self.retired_rx.try_recv() {
            discard(retired);
            released = true;
        }
        released
    }
    /// Collection has closed the previous frame and selected this context.
    pub(super) fn begin_array(&mut self) -> Result<(), String> {
        debug_assert!(self.active_array.is_none());
        // SAFETY: The current context owns this new name until close_array.
        self.active_array = Some(unsafe { self.gl.create_vertex_array()? });
        self.check()
    }

    /// Delete references while every executed block still owns its buffers.
    /// On terminal loss the whole context is gone and GL calls are illegal.
    fn close_array(&mut self) -> Result<(), String> {
        if let Some(array) = self.active_array.take() {
            self.core.current()?;
            // SAFETY: This frame exclusively owns the live VAO, even when
            // other executors have arrays on the same physical context.
            unsafe {
                self.gl.bind_vertex_array(None);
                self.gl.delete_vertex_array(array);
            }
            self.check()?;
        }
        Ok(())
    }

    /// Close forgotten or abandoned frames too. Always poll and drain,
    /// reporting the first error even if several stages fail.
    pub(in crate::gpu::backends::glow) fn maintain(&mut self) -> Result<(), String> {
        let closed = self.close_array();
        let completion = self.poll();
        self.drain();
        // Deletion can itself fail context selection after a successful poll.
        closed.and(completion).and_then(|()| self.core.ensure_live())
    }
    /// Reclaims previous work before subsequent preparation, even when the next frame is empty.
    pub(in crate::gpu::backends::glow) fn collect(&mut self) -> Result<(), String> {
        self.maintain()
    }
    /// Observes actual completion; no reference count or frame return substitutes for a fence.
    fn poll(&mut self) -> Result<(), String> {
        self.core.current()?;
        self.check()?;
        let completion = self.complete().and_then(|()| self.poll_submitted());
        // A failed fence operation can also set the API error channel or lose the context.
        // Observe that channel even when a prior frame or wait failure takes precedence.
        let diagnostic = self.check();
        #[cfg(target_arch = "wasm32")]
        let diagnostic = diagnostic.and(self.core.current());
        completion.and(diagnostic)
    }
    /// Keeps pending and uncertain batches owned through later collection or teardown.
    fn poll_submitted(&mut self) -> Result<(), String> {
        let mut failure = false;
        self.submitted.retain(|batch| {
            // SAFETY: The matching live context owns every fence; a zero timeout only observes.
            let status = unsafe { self.gl.client_wait_sync(batch.fence, 0, 0) };
            #[cfg(all(test, not(target_arch = "wasm32")))]
            let status = super::tests::wait_result(status);
            match status {
                glow::ALREADY_SIGNALED | glow::CONDITION_SATISFIED => {
                    unsafe { self.gl.delete_sync(batch.fence) };
                    false
                }
                glow::TIMEOUT_EXPIRED => true,
                _ => {
                    failure = true;
                    true
                }
            }
        });
        if failure {
            Err("failed to observe graphics completion".into())
        } else {
            Ok(())
        }
    }
    /// Seals all issued immediate work; failed allocation/fence creation leaves its owners installed.
    pub(in crate::gpu::backends::glow) fn complete(&mut self) -> Result<(), String> {
        self.core.current()?;
        if self.pending.is_empty() && self.uploads.is_empty() && self.pending_targets.is_empty() {
            return Ok(());
        }
        self.submitted.try_reserve(1).map_err(|error| error.to_string())?;
        // SAFETY: Actual owners are already installed before fence creation/submission can fail.
        let fence = unsafe { self.gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0)? };
        unsafe { self.gl.flush() };
        self.submitted.push(Submitted {
            fence,
            _blocks: std::mem::take(&mut self.pending),
            _uploads: std::mem::take(&mut self.uploads),
            _targets: std::mem::take(&mut self.pending_targets),
            _capacity: std::mem::take(&mut self.upload_capacity),
        });
        Ok(())
    }
    /// Installs target lifetime before the host clear, independently of recorded block count.
    pub(in crate::gpu::backends::glow) fn retain_target(&mut self, output: Rc<OutputState>) -> Result<(), String> {
        self.pending_targets.try_reserve(1).map_err(|error| error.to_string())?;
        self.pending_targets.push(output);
        Ok(())
    }
    /// Complete immutable block realization precedes target acquisition and has no foreign callbacks.
    pub(in crate::gpu::backends::glow) fn prepare(&mut self, block: &Block, offscreen: bool) -> Result<PreparedBlock, String> {
        block.admit_on(&self.core).map_err(|error| error.to_string())?;
        self.collect()?;
        let capacity = block.retain_capacity();
        self.upload_capacity.try_reserve(capacity.len()).map_err(|error| error.to_string())?;
        let before = self.uploads.len();
        let result = self.prepare_inner(block, offscreen);
        if self.uploads.len() > before {
            self.upload_capacity.extend(capacity);
        }
        result
    }
    /// Partial failure leaves actual initialized candidates and charges in the upload tracker.
    fn prepare_inner(&mut self, block: &Block, offscreen: bool) -> Result<PreparedBlock, String> {
        let mut commands = Vec::new();
        commands.try_reserve_exact(block.commands().len()).map_err(|error| error.to_string())?;
        for command in block.commands() {
            commands.push(match command {
                Command::ClearColor { rgba, clip, .. } => PreparedCommand::Color(*rgba, *clip),
                #[cfg(feature = "extended-rendering")]
                Command::ClearStencil { value, mask, clip, .. } => PreparedCommand::Stencil(*value, *mask, *clip),
                Command::ClearDepth { depth, clip, .. } => PreparedCommand::Depth(*depth, *clip),
                Command::Draw(draw) => PreparedCommand::Draw(self.prepare_draw(draw, offscreen)?),
            });
        }
        self.check()?;
        Ok(PreparedBlock {
            data: Rc::new(PreparedData {
                #[cfg(feature = "extended-rendering")]
                queries: None,
                core: self.core.clone(),
                offscreen,
                commands,
                _capacity: block.retain_capacity(),
            }),
        })
    }
    /// Captures native owners and independent import receipts, never the source draw or sealed block.
    fn prepare_draw(&mut self, draw: &Draw, offscreen: bool) -> Result<PreparedDraw, String> {
        let mut preparation = Preparation { executor: self };
        let pipeline = draw.pipeline.native(offscreen, &mut preparation)?;
        let mut vertices = Vec::new();
        vertices.try_reserve_exact(draw.vertex_buffers.len()).map_err(|error| error.to_string())?;
        for binding in &draw.vertex_buffers {
            vertices.push((binding.slot, binding.buffer.native(&mut preparation)?, binding.offset));
        }
        let index = draw
            .index
            .as_ref()
            .map(|binding| binding.buffer.native(&mut preparation).map(|native| (native, binding.format, binding.offset)))
            .transpose()?;
        let mut textures = Vec::new();
        textures.try_reserve_exact(draw.textures.len()).map_err(|error| error.to_string())?;
        for binding in &draw.textures {
            textures.push((
                texture_unit(binding.stage, binding.slot),
                binding.texture.native(&mut preparation)?,
                binding.sampler.native(&mut preparation)?,
                binding.texture.receipt(),
            ));
        }
        let mut uniforms = Vec::new();
        uniforms.try_reserve_exact(draw.uniforms.len()).map_err(|error| error.to_string())?;
        for binding in &draw.uniforms {
            let (buffer, offset, len) = Self::uniform(&binding.data, &mut preparation)?;
            uniforms.push((block_unit(binding.stage, binding.slot), buffer, offset, len));
        }
        Ok(PreparedDraw {
            #[cfg(feature = "extended-rendering")]
            metadata: pipeline
                .metadata
                .iter()
                .map(|(stage, _)| crate::gpu::resource::metadata::StageMetadata::capture(*stage, &draw.textures, &draw.pipeline))
                .collect(),
            pipeline,
            vertices,
            index,
            textures,
            uniforms,
            range: draw.range,
            viewport: draw.viewport,
            clip: draw.clip,
        })
    }
    /// A fresh copy destination follows the normal native upload path.
    #[cfg(feature = "extended-rendering")]
    pub(in crate::gpu::backends::glow) fn prepare_transfer_buffer(&mut self, source: &BufferVersion) -> Result<(), String> {
        self.collect()?;
        source.native(&mut Preparation { executor: self }).map(|_| ())
    }
    /// Common typed atlas preparation uses the exact version's own image slot without target work.
    pub(in crate::gpu::backends::glow) fn prepare_texture(&mut self, source: Rc<TextureVersion>) -> Result<(), String> {
        self.collect()?;
        source.native(&mut Preparation { executor: self }).map(|_| ())
    }
    /// GL rounds a std140 range to sixteen bytes. A short block at the
    /// allocation end can use the native zero tail. An interior block must
    /// never expose adjacent data, even when it shares a vertex allocation.
    fn uniform(data: &crate::gpu::command::UniformData<Backend>, preparation: &mut Preparation<'_>) -> Result<(Rc<Buffer>, u64, i32), String> {
        let native = data.native(preparation)?;
        let len = uniform_extent(data.byte_len())?;
        let end = data.offset + data.len;
        let source = &data.buffer;
        if len as usize == data.len || end == source.bytes().as_slice().len() {
            return Ok((native, data.offset(), len));
        }
        let private = source.native.uniform_copy(source.key, data.offset..end, || {
            let charge = source.uniform_charge(len as usize).map_err(|e| format!("private uniform storage: {e}"))?;
            preparation
                .executor
                .allocate_buffer(Some(data.bytes()), glow::UNIFORM_BUFFER, glow::STATIC_DRAW, len, charge)
        })?;
        Ok((private, 0, len))
    }

    /// BufferData with no payload reserves the full native store. A deferred
    /// first upload avoids pinning every slot during the same WebGL task.
    pub(super) fn reserve_buffer(&mut self, source: &BufferVersion) -> Result<(), String> {
        self.core.current()?;
        let (target, hint, len) = buffer_layout(source)?;
        source.native.realize(|| self.allocate_buffer(None, target, hint, len, source.receipt()))?;
        source.mark_dirty(0..source.bytes().len());
        Ok(())
    }

    /// Creates actual storage and installs initialization ownership before issuing any write.
    fn create_buffer(&mut self, source: &BufferVersion) -> Result<Rc<Buffer>, String> {
        let bytes = source.bytes().as_slice();
        let (target, hint, native_len) = buffer_layout(source)?;
        self.allocate_buffer(Some(bytes), target, hint, native_len, source.receipt())
    }

    /// Only initialization with a payload needs upload completion ownership.
    fn allocate_buffer(&mut self, bytes: Option<&[u8]>, target: u32, hint: u32, native_len: i32, charge: BackingCharge) -> Result<Rc<Buffer>, String> {
        if bytes.is_some() {
            self.uploads.try_reserve(1).map_err(|error| error.to_string())?;
        }
        // SAFETY: The checked owning preparation core is current.
        unsafe {
            let value = Rc::new(Buffer {
                allocation: Some(BufferAllocation {
                    core: self.core.clone(),
                    raw: self.gl.create_buffer()?,
                    _charge: charge,
                }),
                retired: self.sender(),
            });
            if bytes.is_some() {
                self.uploads.push(Upload::Buffer { _resource: value.clone() });
            }
            // Work on the neutral VAO. Clear its element association before
            // checking GL errors so a failed upload retains no hidden binding.
            self.gl.bind_vertex_array(None);
            self.gl.bind_buffer(target, Some(value.raw));
            match bytes {
                None => self.gl.buffer_data_size(target, native_len, hint),
                Some(bytes) if bytes.len() == native_len as usize => self.gl.buffer_data_u8_slice(target, bytes, hint),
                Some(bytes) => {
                    let padding = native_len as usize - bytes.len();
                    self.gl.buffer_data_size(target, native_len, hint);
                    self.gl.buffer_sub_data_u8_slice(target, 0, bytes);
                    self.gl.buffer_sub_data_u8_slice(target, bytes.len() as i32, &[0; 15][..padding]);
                }
            }
            self.gl.bind_buffer(target, None);
            self.check()?;
            Ok(value)
        }
    }
    /// One native sampling object per immutable version, independent of public owner lifetime.
    fn create_sampler(&mut self, source: &SamplerVersion) -> Result<Rc<Sampler>, String> {
        // SAFETY: Portable descriptor enums were admitted and this preparation core is current.
        unsafe {
            let value = Rc::new(Sampler {
                allocation: Some(SamplerAllocation {
                    core: self.core.clone(),
                    raw: self.gl.create_sampler()?,
                    _charge: source.receipt(),
                }),
                retired: self.sender(),
            });
            let desc = source.desc();
            #[cfg(all(feature = "extended-rendering", target_arch = "wasm32"))]
            let desc = {
                // ANGLE may choose the in-level filter before applying the
                // LOD clamp for a non-mip sampler. If the full legal interval
                // is on one side of zero, both choices must give that filter.
                let mut desc = desc;
                if desc.mipmap_filter == GpuMipmapFilter::None {
                    if desc.min_lod > 0. {
                        desc.mag_filter = desc.min_filter;
                    } else if desc.max_lod <= 0. {
                        desc.min_filter = desc.mag_filter;
                    }
                }
                desc
            };
            self.gl.sampler_parameter_i32(value.raw, glow::TEXTURE_MIN_FILTER, min_filter(desc) as i32);
            self.gl
                .sampler_parameter_i32(value.raw, glow::TEXTURE_MAG_FILTER, filter(desc.mag_filter) as i32);
            self.gl.sampler_parameter_i32(value.raw, glow::TEXTURE_WRAP_S, address(desc.address_u) as i32);
            self.gl.sampler_parameter_i32(value.raw, glow::TEXTURE_WRAP_T, address(desc.address_v) as i32);
            #[cfg(feature = "extended-rendering")]
            {
                self.gl.sampler_parameter_i32(value.raw, glow::TEXTURE_WRAP_R, address(desc.address_w) as i32);
                if let neocogi_com_sdk::ComOption::Some(function) = desc.compare {
                    self.gl
                        .sampler_parameter_i32(value.raw, glow::TEXTURE_COMPARE_MODE, glow::COMPARE_REF_TO_TEXTURE as i32);
                    self.gl.sampler_parameter_i32(value.raw, glow::TEXTURE_COMPARE_FUNC, compare(function) as i32);
                }
                self.gl.sampler_parameter_f32(value.raw, glow::TEXTURE_MIN_LOD, desc.min_lod);
                self.gl.sampler_parameter_f32(value.raw, glow::TEXTURE_MAX_LOD, desc.max_lod);
            }
            self.check()?;
            Ok(value)
        }
    }
    /// Select immutable storage with no upload or temporary RGBA allocation.
    #[cfg(feature = "extended-rendering")]
    pub(super) fn color_image(&mut self, size: Size, format: GpuTextureFormat) -> Result<Rc<Image>, String> {
        let physical = if format == GpuTextureFormat::Stencil8 {
            GpuTextureFormat::Depth24Stencil8
        } else {
            format
        };
        let desc = GpuTextureDesc::sampled_2d(size, physical, GpuBufferUpdate::Device);
        self.create_texture(desc, sampled_format(physical).ok_or("unsupported GL attachment format")?, None, None, false)
    }

    /// Unified allocation for sampled images, ordinary images and private unpublished output storage.
    /// False initialization is only used by single-use Output, whose complete host clear precedes publication.
    pub(in crate::gpu::backends::glow) fn create_image(
        &mut self,
        size: Size,
        format: u32,
        pixels: Option<&[u8]>,
        charge: Option<BackingCharge>,
        initialize: bool,
    ) -> Result<Rc<Image>, String> {
        neocogi_platform::render::checked_rgba_len(size.width, size.height).map_err(|error| error.to_string())?;
        if let Some(pixels) = pixels {
            neocogi_platform::render::ImageSource {
                width: size.width,
                height: size.height,
                pixels,
            }
            .validate()
            .map_err(|error| error.to_string())?;
        }
        let desc = GpuTextureDesc::sampled_2d(size, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Static);
        self.create_texture(desc, Encoding::Texels(format, glow::RGBA, glow::UNSIGNED_BYTE), pixels, charge, initialize)
    }

    /// Define every level before allowing the image to escape. Only the
    /// ordinary, single-level RGBA path accepts an absent payload.
    fn create_texture(
        &mut self,
        desc: GpuTextureDesc,
        encoding: Encoding,
        pixels: Option<&[u8]>,
        charge: Option<BackingCharge>,
        initialize: bool,
    ) -> Result<Rc<Image>, String> {
        let size = desc.size();
        let levels = desc.levels().map_err(|e| e.to_string())?;
        if pixels.is_none() && desc.mip_count != 1 {
            return Err("missing texture pixels".into());
        }
        self.core.current()?;
        self.check()?;
        let (target, parameter) = match desc.dimension {
            #[cfg(feature = "extended-rendering")]
            GpuTextureDimension::Cube => (glow::TEXTURE_CUBE_MAP, glow::MAX_CUBE_MAP_TEXTURE_SIZE),
            #[cfg(feature = "extended-rendering")]
            GpuTextureDimension::D3 => (glow::TEXTURE_3D, glow::MAX_3D_TEXTURE_SIZE),
            #[cfg(feature = "extended-rendering")]
            GpuTextureDimension::D2Array => (glow::TEXTURE_2D_ARRAY, glow::MAX_TEXTURE_SIZE),
            _ => (glow::TEXTURE_2D, glow::MAX_TEXTURE_SIZE),
        };
        // SAFETY: the corresponding texture limit exists on the current context.
        let limit = unsafe { self.gl.get_parameter_i32(parameter) };
        if size.width > limit || size.height > limit {
            return Err(format!("texture {}x{} exceeds native dimension limit {limit}", size.width, size.height));
        }
        if initialize {
            self.uploads.try_reserve(1).map_err(|error| error.to_string())?;
        }
        // SAFETY: Extent/data admitted, real context selected; ownership installed before initialization.
        unsafe {
            let image = Rc::new(Image {
                allocation: Rc::new(ImageAllocation {
                    core: self.core.clone(),
                    target,
                    raw: self.gl.create_texture()?,
                    #[cfg(feature = "extended-rendering")]
                    format: desc.format,
                    size,
                    _charge: charge,
                }),
                retired: self.sender(),
            });
            if initialize {
                self.uploads.push(Upload::Image { _image: image.clone(), _receipt: None });
            }
            if initialize || pixels.is_some() {
                super::GLRenderer::prepare_upload(&self.gl);
            } else {
                // Allocating immutable storage for an output consumes no
                // pixel data and must leave all unpack parameters alone.
                self.gl.active_texture(glow::TEXTURE0);
            }
            self.gl.bind_texture(target, Some(image.raw));
            self.gl.tex_parameter_i32(target, glow::TEXTURE_BASE_LEVEL, 0);
            self.gl.tex_parameter_i32(target, glow::TEXTURE_MAX_LEVEL, desc.mip_count as i32 - 1);
            self.gl.tex_parameter_i32(target, glow::TEXTURE_MIN_FILTER, glow::NEAREST as i32);
            self.gl.tex_parameter_i32(target, glow::TEXTURE_MAG_FILTER, glow::NEAREST as i32);
            self.gl.tex_parameter_i32(target, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
            self.gl.tex_parameter_i32(target, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
            let format = match encoding {
                Encoding::Texels(format, _, _) => format,
                #[cfg(feature = "extended-rendering")]
                Encoding::Blocks(format) => format,
            };
            if matches!(target, glow::TEXTURE_3D | glow::TEXTURE_2D_ARRAY) {
                self.gl
                    .tex_storage_3d(target, desc.mip_count as i32, format, size.width, size.height, desc.depth_or_layers as i32);
            } else {
                self.gl.tex_storage_2d(target, desc.mip_count as i32, format, size.width, size.height);
            }
            self.check()?;
            if let Some(pixels) = pixels {
                for (mip, level) in levels.enumerate() {
                    let data = level.bytes(pixels).map_err(|e| e.to_string())?;
                    encoding.write_level(&self.gl, target, mip as i32, level, data)?;
                    self.check()?;
                }
            }
            if initialize && pixels.is_none() {
                let zero = &super::ZERO_BYTES;
                for y in 0..size.height {
                    for x in (0..size.width).step_by(zero.len() / 4) {
                        let count = (size.width - x).min((zero.len() / 4) as i32);
                        self.gl.tex_sub_image_2d(
                            glow::TEXTURE_2D,
                            0,
                            x,
                            y,
                            count,
                            1,
                            glow::RGBA,
                            glow::UNSIGNED_BYTE,
                            glow::PixelUnpackData::Slice(Some(&zero[..count as usize * 4])),
                        );
                    }
                }
                self.check()?;
            }
            self.gl.bind_texture(target, None);
            Ok(image)
        }
    }
    /// Native metadata copy is bounded/fallible before native program construction.
    fn copied<T: Copy>(source: &[T]) -> Result<Vec<T>, String> {
        let mut output = Vec::new();
        output.try_reserve_exact(source.len()).map_err(|error| error.to_string())?;
        output.extend_from_slice(source);
        Ok(output)
    }
    /// Target-dependent compiler adaptation stays in this renderer and is memoized on the source owner.
    fn create_pipeline(&mut self, source: &PipelineVersion, offscreen: bool) -> Result<Rc<Pipeline>, String> {
        let info = source.info();
        let attributes = Self::copied(source.attributes())?;
        #[cfg(feature = "extended-rendering")]
        let constants = source
            .input
            .sources
            .iter()
            .copied()
            .filter(|attr| !matches!(attr.source, GpuVertexSource::Stream { .. }))
            .collect();
        let layouts = Self::copied(source.vertex_buffers())?;
        let code = source.vertex_code().glsl().ok_or("GL requires a GLSL artifact")?;
        let raster = || -> Result<_, String> {
            let vertex = super::shader_adapter::vertex(code, offscreen)?;
            let (fragment, height) = super::shader_adapter::fragment(source.fragment_code().glsl().ok_or("GL requires a GLSL artifact")?, offscreen)?;
            Ok((vertex, fragment, height))
        };
        #[cfg(feature = "extended-rendering")]
        let capture = source
            .feedback
            .layout()
            .map(|l| super::feedback::Varyings::new(l, &source.vertex.artifact))
            .transpose()?;
        #[cfg(feature = "extended-rendering")]
        let (vertex, fragment, height_name) = if capture.is_some() {
            // CaptureOnly writes canonical gl_Position. Never apply the window flip.
            (code.to_owned(), "#version 300 es\nprecision highp float;\nvoid main() {}\n".to_owned(), None)
        } else {
            raster()?
        };
        #[cfg(not(feature = "extended-rendering"))]
        let (vertex, fragment, height_name) = raster()?;
        let raw = super::create_program(
            &self.gl,
            &vertex,
            &fragment,
            #[cfg(feature = "extended-rendering")]
            capture.as_ref(),
        )
        .map_err(|error| error.to_string())?;
        // SAFETY: The linked program belongs to this checked current context and exact reflected stages.
        let target_height = height_name.and_then(|name| unsafe { self.gl.get_uniform_location(raw, &name) });
        let value = Rc::new(Pipeline {
            allocation: Some(ProgramAllocation {
                core: self.core.clone(),
                raw,
                _charges: source.receipts(),
            }),
            retired: self.sender(),
            info,
            attributes,
            #[cfg(feature = "extended-rendering")]
            constants,
            layouts,
            target_height,
            #[cfg(feature = "extended-rendering")]
            metadata: source
                .metadata_stages()
                .map(|stage| {
                    let rows = std::array::from_fn(|row| {
                        let name = crate::gpu::resource::metadata::gl_name(stage, row as u32);
                        // SAFETY: raw is linked and owned by this current context.
                        unsafe { self.gl.get_uniform_location(raw, &name) }
                    });
                    (stage, rows)
                })
                .collect(),
        });
        unsafe {
            self.gl.use_program(Some(raw));
            for shader in [source.vertex().artifact(), source.fragment().artifact()] {
                for uniform in &shader.uniforms {
                    if let Some(index) = self
                        .gl
                        .get_uniform_block_index(raw, uniform.gl_block.as_deref().ok_or("GL uniform lacks its native name")?)
                    {
                        self.gl.uniform_block_binding(raw, index, block_unit(shader.stage, uniform.slot));
                    }
                }
                for texture in &shader.textures {
                    for slot in texture.slots() {
                        let member;
                        let name = if slot == texture.info.slot {
                            texture.gl_name.as_deref().ok_or("GL sampler lacks its native name")?
                        } else {
                            member = crate::render::shader::SampledTexture::glsl_name(shader.stage, slot);
                            &member
                        };
                        // Native linkers may remove any subset. Bind each
                        // surviving uniform at its own original slot.
                        if let Some(location) = self.gl.get_uniform_location(raw, name) {
                            self.gl.uniform_1_i32(Some(&location), texture_unit(shader.stage, slot) as i32);
                        }
                    }
                }
            }
            self.gl.use_program(None);
        }
        self.check()?;
        Ok(value)
    }
    /// Reports native errors before publication; terminal context loss invalidates all old handles.
    pub(in crate::gpu::backends::glow) fn check(&self) -> Result<(), String> {
        self.core.check_error("OpenGL operation")
    }
    /// Replays only prepared native objects; the caller has already bound its authorized target.
    pub(in crate::gpu::backends::glow) fn execute(&mut self, block: &PreparedBlock, logical: Size, physical: Size, offscreen: bool) -> Result<(), String> {
        if !Rc::ptr_eq(&self.core, &block.data.core) || offscreen != block.data.offscreen {
            return Err("prepared GL block belongs to another driver or target".into());
        }
        // Retain before the first native command, including partial failure after an earlier draw.
        self.pending.try_reserve(1).map_err(|error| error.to_string())?;
        self.pending.push(block.clone());
        let array = self.active_array.ok_or("no active GL frame")?;
        // SAFETY: The live frame owns its private vertex state. Keep all
        // fallible work inside commands so cleanup also covers partial draws.
        unsafe { self.gl.bind_vertex_array(Some(array)) };
        let result = self.commands(block, logical, physical, offscreen);
        // SAFETY: No command changes the VAO. Clear its index binding first.
        unsafe {
            self.gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, None);
            self.gl.bind_vertex_array(None);
            self.gl.bind_buffer(glow::ARRAY_BUFFER, None);
            self.gl.use_program(None);
        }
        result.and(self.check())
    }

    /// Issue the commands under the active frame VAO in painter order.
    fn commands(&self, block: &PreparedBlock, logical: Size, physical: Size, offscreen: bool) -> Result<(), String> {
        let gl = &self.gl;
        #[cfg_attr(
            not(feature = "extended-rendering"),
            expect(clippy::unused_enumerate_index, reason = "only query slots use command positions")
        )]
        for (_position, command) in block.data.commands.iter().enumerate() {
            let clip = match command {
                PreparedCommand::Draw(draw) => draw.clip,
                #[cfg(feature = "extended-rendering")]
                PreparedCommand::Stencil(_, _, clip) => *clip,
                PreparedCommand::Color(_, clip) | PreparedCommand::Depth(_, clip) => *clip,
            };
            let Some(clip) = physical_rect(clip, logical, physical).map_err(|error| error.to_string())? else {
                continue;
            };
            let y = if offscreen { clip.y } else { physical.height as u32 - clip.y - clip.height };
            // SAFETY: Checked physical bounds fit the live attachment. No command selects a target.
            unsafe {
                gl.enable(glow::SCISSOR_TEST);
                gl.scissor(clip.x as i32, y as i32, clip.width as i32, clip.height as i32);
                // Native ES may inherit fixed restart from the host. WebGL
                // always reserves this value and receives widened indices.
                #[cfg(not(target_arch = "wasm32"))]
                gl.disable(glow::PRIMITIVE_RESTART_FIXED_INDEX);
                gl.disable(glow::RASTERIZER_DISCARD);
                gl.disable(glow::STENCIL_TEST);
                // WebGL requires common references and masks. Inactive
                // states may have been installed by other context users.
                #[cfg(all(feature = "extended-rendering", target_arch = "wasm32"))]
                {
                    gl.stencil_func(glow::ALWAYS, 0, 255);
                    gl.stencil_mask(255);
                }
                gl.disable(glow::DITHER);
                gl.disable(glow::SAMPLE_COVERAGE);
                gl.disable(glow::SAMPLE_ALPHA_TO_COVERAGE);
                gl.disable(glow::POLYGON_OFFSET_FILL);
                match command {
                    PreparedCommand::Color(rgba, _) => {
                        let [r, g, b, a] = rgba.to_le_bytes().map(|byte| f32::from(byte) / 255.0);
                        gl.color_mask(true, true, true, true);
                        // Regional clear_color always addresses location zero.
                        #[cfg(feature = "extended-rendering")]
                        if offscreen {
                            gl.draw_buffers(&[glow::COLOR_ATTACHMENT0]);
                        }
                        gl.clear_color(r, g, b, a);
                        gl.clear(glow::COLOR_BUFFER_BIT);
                    }
                    #[cfg(feature = "extended-rendering")]
                    PreparedCommand::Stencil(value, mask, _) => {
                        gl.stencil_mask(u32::from(*mask));
                        gl.clear_stencil(i32::from(*value));
                        gl.clear(glow::STENCIL_BUFFER_BIT);
                    }
                    PreparedCommand::Depth(depth, _) => {
                        gl.depth_mask(true);
                        gl.clear_depth_f32(*depth);
                        gl.clear(glow::DEPTH_BUFFER_BIT);
                    }
                    PreparedCommand::Draw(draw) => {
                        #[cfg(feature = "extended-rendering")]
                        if let Some(binding) = &block.data.queries
                            && let Some(slot) = binding.slots.index(_position)
                        {
                            binding.pool.draw(slot, || self.draw(draw, logical, physical, offscreen, None))?;
                            continue;
                        }
                        #[cfg(feature = "extended-rendering")]
                        let capture = block
                            .data
                            .queries
                            .as_ref()
                            .and_then(|b| b.slots.capture(_position).map(|i| (&b.pool.feedback, i)));
                        self.draw(
                            draw,
                            logical,
                            physical,
                            offscreen,
                            #[cfg(feature = "extended-rendering")]
                            capture,
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Establishes complete fixed/binding state and issues one checked list command.
    fn draw(
        &self,
        draw: &PreparedDraw,
        logical: Size,
        physical: Size,
        offscreen: bool,
        #[cfg(feature = "extended-rendering")] capture: Option<(&super::feedback::Buffers, usize)>,
    ) -> Result<(), String> {
        let Some(view) = physical_rect(draw.viewport, logical, physical).map_err(|error| error.to_string())? else {
            return Ok(());
        };
        let gl = &self.gl;
        let info = draw.pipeline.info;
        let mode = match crate::gpu::resource::primitive_list(info.primitive.topology) {
            GpuPrimitiveTopology::Points => glow::POINTS,
            GpuPrimitiveTopology::Lines => glow::LINES,
            _ => glow::TRIANGLES,
        };
        let y = if offscreen { view.y } else { physical.height as u32 - view.y - view.height };
        // SAFETY: Prepared resources belong to this context; every byte range and layout is checked
        // by immutable draw admission. CPU snapshots cannot be changed during this replay.
        unsafe {
            // An attachment without a corresponding shader output must
            // retain its prior contents. GLES leaves such writes undefined.
            #[cfg(feature = "extended-rendering")]
            if offscreen {
                gl.draw_buffers(&super::draw_buffers(info.blend.color_outputs));
            }
            gl.viewport(view.x as i32, y as i32, view.width as i32, view.height as i32);
            gl.depth_range_f32(info.depth.near, info.depth.far);
            #[cfg(feature = "extended-rendering")]
            {
                if info.multisample.alpha_to_coverage {
                    gl.enable(glow::SAMPLE_ALPHA_TO_COVERAGE);
                }
                if let neocogi_com_sdk::ComOption::Some(coverage) = info.multisample.coverage {
                    gl.enable(glow::SAMPLE_COVERAGE);
                    gl.sample_coverage(coverage.value, coverage.invert);
                }
            }
            #[cfg(feature = "extended-rendering")]
            if let neocogi_com_sdk::ComOption::Some(bias) = info.depth.bias {
                gl.enable(glow::POLYGON_OFFSET_FILL);
                gl.polygon_offset(bias.factor, bias.units);
            }
            #[cfg(feature = "extended-rendering")]
            if let neocogi_com_sdk::ComOption::Some(stencil) = info.stencil {
                gl.enable(glow::STENCIL_TEST);
                for (side, face) in [(glow::FRONT, stencil.front), (glow::BACK, stencil.back)] {
                    gl.stencil_func_separate(side, compare(face.compare), face.reference as i32, face.read_mask);
                    gl.stencil_mask_separate(side, face.write_mask);
                    gl.stencil_op_separate(side, stencil_op(face.fail), stencil_op(face.depth_fail), stencil_op(face.pass));
                }
            }
            gl.depth_mask(info.depth.write);
            if info.depth.compare == GpuCompare::Always && !info.depth.write {
                gl.disable(glow::DEPTH_TEST);
            } else {
                gl.enable(glow::DEPTH_TEST);
                gl.depth_func(compare(info.depth.compare));
            }
            gl.color_mask(
                info.blend.color_write & 1 != 0,
                info.blend.color_write & 2 != 0,
                info.blend.color_write & 4 != 0,
                info.blend.color_write & 8 != 0,
            );
            match info.blend.blend {
                neocogi_com_sdk::ComOption::None => gl.disable(glow::BLEND),
                neocogi_com_sdk::ComOption::Some(GpuBlendComponents { color, alpha }) => {
                    let (src_color, dst_color, color_op) = blend_equation(color);
                    let (src_alpha, dst_alpha, alpha_op) = blend_equation(alpha);
                    #[cfg(feature = "extended-rendering")]
                    {
                        let [r, g, b, a] = info.blend.constant;
                        gl.blend_color(r, g, b, a);
                    }
                    gl.enable(glow::BLEND);
                    gl.blend_func_separate(src_color, dst_color, src_alpha, dst_alpha);
                    gl.blend_equation_separate(color_op, alpha_op);
                }
            }
            let raster = info.rasterization;
            #[cfg(feature = "extended-rendering")]
            {
                // Each command starts with discard and dither disabled.
                if raster.discard {
                    gl.enable(glow::RASTERIZER_DISCARD);
                }
                if raster.dither {
                    gl.enable(glow::DITHER);
                }
                gl.line_width(raster.line_width);
            }
            if raster.cull == GpuCullMode::None {
                gl.disable(glow::CULL_FACE);
            } else {
                gl.enable(glow::CULL_FACE);
                gl.cull_face(match raster.cull {
                    GpuCullMode::Front => glow::FRONT,
                    GpuCullMode::FrontAndBack => glow::FRONT_AND_BACK,
                    _ => glow::BACK,
                });
            }
            let ccw = (raster.front_face == GpuFrontFace::Ccw) != offscreen;
            gl.front_face(if ccw { glow::CCW } else { glow::CW });
            gl.use_program(Some(draw.pipeline.raw));
            gl.uniform_1_f32(draw.pipeline.target_height.as_ref(), physical.height as f32);
            #[cfg(feature = "extended-rendering")]
            for ((_, locations), state) in draw.pipeline.metadata.iter().zip(&draw.metadata) {
                let rows = state.levels.as_chunks::<4>().0.iter().chain(state.swizzle.as_chunks::<4>().0);
                for (location, v) in locations.iter().zip(rows) {
                    if location.is_some() {
                        gl.uniform_4_u32(location.as_ref(), v[0], v[1], v[2], v[3]);
                    }
                }
            }
            for location in 0..16 {
                gl.disable_vertex_attrib_array(location);
                gl.vertex_attrib_divisor(location, 0);
            }
            #[cfg(feature = "extended-rendering")]
            for attr in &draw.pipeline.constants {
                match attr.source {
                    GpuVertexSource::ConstantFloat([x, y, z, w]) => gl.vertex_attrib_4_f32(attr.location, x, y, z, w),
                    GpuVertexSource::ConstantUint([x, y, z, w]) => gl.vertex_attrib_4_u32(attr.location, x, y, z, w),
                    GpuVertexSource::ConstantSint([x, y, z, w]) => gl.vertex_attrib_4_i32(attr.location, x, y, z, w),
                    GpuVertexSource::Stream { .. } => unreachable!(),
                }
            }
            for attribute in &draw.pipeline.attributes {
                let (slot, buffer, offset) = draw
                    .vertices
                    .iter()
                    .find(|(slot, _, _)| *slot == attribute.slot)
                    .ok_or("prepared vertex slot missing")?;
                let layout = draw
                    .pipeline
                    .layouts
                    .iter()
                    .find(|layout| layout.slot == *slot)
                    .ok_or("prepared vertex layout missing")?;
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer.raw));
                gl.enable_vertex_attrib_array(attribute.location);
                let (components, kind, normalized) = vertex_format(attribute.format);
                let offset = (*offset + u64::from(attribute.offset)) as i32;
                if matches!(kind, glow::UNSIGNED_INT | glow::INT) {
                    gl.vertex_attrib_pointer_i32(attribute.location, components, kind, layout.stride as i32, offset);
                } else {
                    gl.vertex_attrib_pointer_f32(attribute.location, components, kind, normalized, layout.stride as i32, offset);
                }
                gl.vertex_attrib_divisor(
                    attribute.location,
                    match layout.step {
                        GpuStepMode::Vertex => 0,
                        GpuStepMode::Instance { divisor } => divisor,
                    },
                );
            }
            for (unit, texture, sampler, _) in &draw.textures {
                gl.active_texture(glow::TEXTURE0 + unit);
                gl.bind_texture(texture.target, Some(texture.raw));
                gl.bind_sampler(*unit, Some(sampler.raw));
            }
            for (unit, uniform, offset, len) in &draw.uniforms {
                gl.bind_buffer_range(glow::UNIFORM_BUFFER, *unit, Some(uniform.raw), *offset as i32, *len);
            }
            match draw.range {
                DrawRange::Vertices { first, count, instances } => {
                    let issue = || gl.draw_arrays_instanced(mode, first as i32, count as i32, instances as i32);
                    #[cfg(feature = "extended-rendering")]
                    if let Some((buffers, index)) = capture {
                        return buffers.draw(index, mode, issue);
                    }
                    issue();
                }
                DrawRange::Indices { first, count, instances } => {
                    let (buffer, format, offset) = draw.index.as_ref().ok_or("prepared index binding missing")?;
                    let (kind, size) = if *format == IndexFormat::U16 {
                        (glow::UNSIGNED_SHORT, 2)
                    } else {
                        (glow::UNSIGNED_INT, 4)
                    };
                    gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(buffer.raw));
                    gl.draw_elements_instanced(mode, count as i32, kind, (offset + u64::from(first) * size) as i32, instances as i32);
                    gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, None);
                }
            }
        }
        Ok(())
    }
}

impl Drop for Executor {
    /// Settle actual work before dropping tracked owners and disconnecting the receiver.
    fn drop(&mut self) {
        let _ = self.close_array();
        if self.core.for_drop() {
            // SAFETY: Owning context selected; finish precedes every final issued-work owner release.
            unsafe {
                self.gl.finish();
                for batch in self.submitted.drain(..) {
                    self.gl.delete_sync(batch.fence);
                }
            }
        }
        self.pending.clear();
        self.uploads.clear();
        self.pending_targets.clear();
        self.submitted.clear();
        self.upload_capacity.clear();
        self.drain();
    }
}

/// Flattens the bounded stage-local resource namespace into native GL binding indices.
fn texture_unit(stage: GpuShaderStage, slot: u32) -> u32 {
    let limits = crate::render::shader::BindingLimits::profile(cfg!(feature = "extended-rendering"));
    if stage == GpuShaderStage::Vertex { slot } else { limits.textures + slot }
}

/// UBO indices are independent of sampler units. Keep every fragment
/// block above the complete vertex block range.
fn block_unit(stage: GpuShaderStage, slot: u32) -> u32 {
    let limits = crate::render::shader::BindingLimits::profile(cfg!(feature = "extended-rendering"));
    if stage == GpuShaderStage::Vertex { slot } else { limits.uniforms + slot }
}
/// GL combines in-level minification and mip selection in one token.
fn min_filter(desc: GpuSamplerDesc) -> u32 {
    match (desc.min_filter, desc.mipmap_filter) {
        (GpuFilter::Nearest, GpuMipmapFilter::Nearest) => glow::NEAREST_MIPMAP_NEAREST,
        (GpuFilter::Linear, GpuMipmapFilter::Nearest) => glow::LINEAR_MIPMAP_NEAREST,
        (GpuFilter::Nearest, GpuMipmapFilter::Linear) => glow::NEAREST_MIPMAP_LINEAR,
        (GpuFilter::Linear, GpuMipmapFilter::Linear) => glow::LINEAR_MIPMAP_LINEAR,
        _ => filter(desc.min_filter),
    }
}
/// Maps one admitted non-mip filter.
fn filter(value: GpuFilter) -> u32 {
    if value == GpuFilter::Nearest { glow::NEAREST } else { glow::LINEAR }
}
/// Maps one admitted address policy.
fn address(value: GpuAddressMode) -> u32 {
    match value {
        GpuAddressMode::Clamp => glow::CLAMP_TO_EDGE,
        GpuAddressMode::Repeat => glow::REPEAT,
        _ => glow::MIRRORED_REPEAT,
    }
}

/// Maps an admitted complete depth comparison.
fn compare(value: GpuCompare) -> u32 {
    match value {
        GpuCompare::Never => glow::NEVER,
        GpuCompare::Less => glow::LESS,
        GpuCompare::Equal => glow::EQUAL,
        GpuCompare::LessEqual => glow::LEQUAL,
        GpuCompare::Greater => glow::GREATER,
        GpuCompare::NotEqual => glow::NOTEQUAL,
        GpuCompare::GreaterEqual => glow::GEQUAL,
        _ => glow::ALWAYS,
    }
}
/// Maps admitted separate color/alpha blend factors.
fn factor(value: GpuBlendFactor) -> u32 {
    match value {
        GpuBlendFactor::Zero => glow::ZERO,
        GpuBlendFactor::One => glow::ONE,
        GpuBlendFactor::SrcColor => glow::SRC_COLOR,
        GpuBlendFactor::OneMinusSrcColor => glow::ONE_MINUS_SRC_COLOR,
        GpuBlendFactor::DstColor => glow::DST_COLOR,
        GpuBlendFactor::OneMinusDstColor => glow::ONE_MINUS_DST_COLOR,
        GpuBlendFactor::SrcAlpha => glow::SRC_ALPHA,
        GpuBlendFactor::OneMinusSrcAlpha => glow::ONE_MINUS_SRC_ALPHA,
        GpuBlendFactor::DstAlpha => glow::DST_ALPHA,
        #[cfg(feature = "extended-rendering")]
        GpuBlendFactor::ConstantColor => glow::CONSTANT_COLOR,
        #[cfg(feature = "extended-rendering")]
        GpuBlendFactor::OneMinusConstantColor => glow::ONE_MINUS_CONSTANT_COLOR,
        #[cfg(feature = "extended-rendering")]
        GpuBlendFactor::ConstantAlpha => glow::CONSTANT_ALPHA,
        #[cfg(feature = "extended-rendering")]
        GpuBlendFactor::OneMinusConstantAlpha => glow::ONE_MINUS_CONSTANT_ALPHA,
        #[cfg(feature = "extended-rendering")]
        GpuBlendFactor::SrcAlphaSaturate => glow::SRC_ALPHA_SATURATE,
        _ => glow::ONE_MINUS_DST_ALPHA,
    }
}
/// Maps only the selected equation; min/max receive canonical unused native factors.
fn blend_equation(value: GpuBlendEquation) -> (u32, u32, u32) {
    match value {
        GpuBlendEquation::Add { src, dst } => (factor(src), factor(dst), glow::FUNC_ADD),
        GpuBlendEquation::Subtract { src, dst } => (factor(src), factor(dst), glow::FUNC_SUBTRACT),
        GpuBlendEquation::ReverseSubtract { src, dst } => (factor(src), factor(dst), glow::FUNC_REVERSE_SUBTRACT),
        GpuBlendEquation::Min => (glow::ONE, glow::ONE, glow::MIN),
        GpuBlendEquation::Max => (glow::ONE, glow::ONE, glow::MAX),
    }
}
/// Interprets portable encoded attributes; integer inputs never use float conversion.
fn vertex_format(value: crate::gpu::vertex::Format) -> (i32, u32, bool) {
    match value {
        crate::gpu::vertex::Format::Float32 => (1, glow::FLOAT, false),
        crate::gpu::vertex::Format::Float32x2 => (2, glow::FLOAT, false),
        crate::gpu::vertex::Format::Float32x3 => (3, glow::FLOAT, false),
        crate::gpu::vertex::Format::Float32x4 => (4, glow::FLOAT, false),
        crate::gpu::vertex::Format::Uint32 => (1, glow::UNSIGNED_INT, false),
        crate::gpu::vertex::Format::Uint32x2 => (2, glow::UNSIGNED_INT, false),
        crate::gpu::vertex::Format::Uint32x3 => (3, glow::UNSIGNED_INT, false),
        crate::gpu::vertex::Format::Uint32x4 => (4, glow::UNSIGNED_INT, false),
        crate::gpu::vertex::Format::Sint32 => (1, glow::INT, false),
        crate::gpu::vertex::Format::Sint32x2 => (2, glow::INT, false),
        crate::gpu::vertex::Format::Sint32x3 => (3, glow::INT, false),
        crate::gpu::vertex::Format::Sint32x4 => (4, glow::INT, false),
        crate::gpu::vertex::Format::Unorm8x4 => (4, glow::UNSIGNED_BYTE, true),
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "mapping_tests.rs"]
mod mapping_tests;

/// Map the validated eight stencil operations without changing saturation or wrap semantics.
#[cfg(feature = "extended-rendering")]
fn stencil_op(op: GpuStencilOp) -> u32 {
    use GpuStencilOp as Op;
    match op {
        Op::Keep => glow::KEEP,
        Op::Zero => glow::ZERO,
        Op::Replace => glow::REPLACE,
        Op::IncrementClamp => glow::INCR,
        Op::DecrementClamp => glow::DECR,
        Op::Invert => glow::INVERT,
        Op::IncrementWrap => glow::INCR_WRAP,
        Op::DecrementWrap => glow::DECR_WRAP,
        _ => unreachable!("validated stencil operation"),
    }
}

/// Renderbuffer storage uses the same sized internal format as the output texture.
#[cfg(feature = "extended-rendering")]
pub(super) fn renderbuffer_format(format: GpuTextureFormat) -> Option<u32> {
    let physical = if format == GpuTextureFormat::Stencil8 {
        GpuTextureFormat::Depth24Stencil8
    } else {
        format
    };
    match sampled_format(physical)? {
        Encoding::Texels(internal, _, _) => Some(internal),
        Encoding::Blocks(_) => None,
    }
}

#[cfg(feature = "extended-rendering")]
impl PreparedBlock {
    /// Attach this occurrence's indices once, before any command owner is cloned.
    pub(crate) fn bind_queries(&mut self, binding: crate::gpu::query::Binding<super::QueryPool>) -> Result<(), crate::gpu::abi::RenderError> {
        Rc::get_mut(&mut self.data).ok_or(crate::gpu::abi::RENDER_E_STATE)?.queries = Some(binding);
        Ok(())
    }
}
