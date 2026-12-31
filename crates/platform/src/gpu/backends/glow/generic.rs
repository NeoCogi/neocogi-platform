//! Owned native realizations and fence-based completion for GL and WebGL.
use crate::gpu::resource::batch::ChargedList;
use crate::gpu::{command::IndexFormat, resource::LinearRole};
use glow::HasContext;
use crate::gpu::{abi::*, command::DrawRange, budget::PendingCharge, native::NativeResources, resource::BackingCharge, scope::physical_rect};
use std::rc::Rc;
use super::{Core, Image, OutputState};
mod plan;
type BufferVersion = crate::gpu::resource::BufferVersion<Backend>;
type TextureVersion = crate::gpu::resource::TextureVersion<Backend>;
type SamplerVersion = crate::gpu::resource::SamplerVersion<Backend>;
type PipelineVersion = crate::gpu::resource::PipelineVersion<Backend>;
type Draw<'a> = crate::gpu::command::DrawRef<'a, Backend>;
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
    unsafe fn write_level(
        self,
        gl: &glow::Context,
        target: u32,
        mip: i32,
        level: GpuTextureLevel,
        data: &[u8],
        state: &mut crate::gpu::native::IssueState,
    ) -> Result<(), String> {
        let [w, h, _z] = level.extent.map(|v| v as i32);
        if matches!(target, glow::TEXTURE_3D | glow::TEXTURE_2D_ARRAY) {
            if let Self::Texels(_, _, element) = self {
                unpack_slice(data, element)?;
            }
            state.begin();
            // SAFETY: the caller supplied the exact tightly packed layer
            // stack. The descriptor excludes compressed volume textures.
            unsafe {
                match self {
                    Self::Texels(_, channels, element) => {
                        gl.tex_sub_image_3d(target, mip, 0, 0, 0, w, h, _z, channels, element, glow::PixelUnpackData::Slice(Some(data)))
                    }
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
            if let Self::Texels(_, _, element) = self {
                unpack_slice(bytes, element)?;
            }
            state.begin();
            // SAFETY: one complete face or one 2D level, with no row or
            // slice padding. The six face enums follow canonical upload order.
            unsafe {
                match self {
                    Self::Texels(_, channels, element) => {
                        gl.tex_sub_image_2d(face, mip, 0, 0, w, h, channels, element, glow::PixelUnpackData::Slice(Some(bytes)))
                    }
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
        GpuTextureFormat::Rgb8Unorm => (glow::RGB8, glow::RGB, glow::UNSIGNED_BYTE),
        GpuTextureFormat::Rgba8Unorm => (glow::RGBA8, glow::RGBA, glow::UNSIGNED_BYTE),
        GpuTextureFormat::Rgba8Srgb => (glow::SRGB8_ALPHA8, glow::RGBA, glow::UNSIGNED_BYTE),
        GpuTextureFormat::R8Sint => (glow::R8I, glow::RED_INTEGER, glow::BYTE),
        GpuTextureFormat::R8Uint => (glow::R8UI, glow::RED_INTEGER, glow::UNSIGNED_BYTE),
        GpuTextureFormat::R16Sint => (glow::R16I, glow::RED_INTEGER, glow::SHORT),
        GpuTextureFormat::R16Uint => (glow::R16UI, glow::RED_INTEGER, glow::UNSIGNED_SHORT),
        GpuTextureFormat::R32Sint => (glow::R32I, glow::RED_INTEGER, glow::INT),
        GpuTextureFormat::R32Uint => (glow::R32UI, glow::RED_INTEGER, glow::UNSIGNED_INT),
        GpuTextureFormat::Rg8Sint => (glow::RG8I, glow::RG_INTEGER, glow::BYTE),
        GpuTextureFormat::Rg8Uint => (glow::RG8UI, glow::RG_INTEGER, glow::UNSIGNED_BYTE),
        GpuTextureFormat::Rg16Sint => (glow::RG16I, glow::RG_INTEGER, glow::SHORT),
        GpuTextureFormat::Rg16Uint => (glow::RG16UI, glow::RG_INTEGER, glow::UNSIGNED_SHORT),
        GpuTextureFormat::Rg32Sint => (glow::RG32I, glow::RG_INTEGER, glow::INT),
        GpuTextureFormat::Rg32Uint => (glow::RG32UI, glow::RG_INTEGER, glow::UNSIGNED_INT),
        GpuTextureFormat::Rgba8Sint => (glow::RGBA8I, glow::RGBA_INTEGER, glow::BYTE),
        GpuTextureFormat::Rgba8Uint => (glow::RGBA8UI, glow::RGBA_INTEGER, glow::UNSIGNED_BYTE),
        GpuTextureFormat::Rgba16Sint => (glow::RGBA16I, glow::RGBA_INTEGER, glow::SHORT),
        GpuTextureFormat::Rgba16Uint => (glow::RGBA16UI, glow::RGBA_INTEGER, glow::UNSIGNED_SHORT),
        GpuTextureFormat::Rgba32Sint => (glow::RGBA32I, glow::RGBA_INTEGER, glow::INT),
        GpuTextureFormat::Rgba32Uint => (glow::RGBA32UI, glow::RGBA_INTEGER, glow::UNSIGNED_INT),
        GpuTextureFormat::Rgb10A2Uint => (glow::RGB10_A2UI, glow::RGBA_INTEGER, glow::UNSIGNED_INT_2_10_10_10_REV),
        GpuTextureFormat::Depth16Unorm => (glow::DEPTH_COMPONENT16, glow::DEPTH_COMPONENT, glow::UNSIGNED_SHORT),
        GpuTextureFormat::Depth24Unorm => (glow::DEPTH_COMPONENT24, glow::DEPTH_COMPONENT, glow::UNSIGNED_INT),
        GpuTextureFormat::Depth32Float => (glow::DEPTH_COMPONENT32F, glow::DEPTH_COMPONENT, glow::FLOAT),
        GpuTextureFormat::Depth24Stencil8 => (glow::DEPTH24_STENCIL8, glow::DEPTH_STENCIL, glow::UNSIGNED_INT_24_8),
        GpuTextureFormat::Depth32FloatStencil8 => (glow::DEPTH32F_STENCIL8, glow::DEPTH_STENCIL, glow::FLOAT_32_UNSIGNED_INT_24_8_REV),
        GpuTextureFormat::R8Unorm => (glow::R8, glow::RED, glow::UNSIGNED_BYTE),
        GpuTextureFormat::Rg8Unorm => (glow::RG8, glow::RG, glow::UNSIGNED_BYTE),
        GpuTextureFormat::R8Snorm => (glow::R8_SNORM, glow::RED, glow::BYTE),
        GpuTextureFormat::Rg8Snorm => (glow::RG8_SNORM, glow::RG, glow::BYTE),
        GpuTextureFormat::Rgba8Snorm => (glow::RGBA8_SNORM, glow::RGBA, glow::BYTE),
        GpuTextureFormat::R16Float => (glow::R16F, glow::RED, glow::HALF_FLOAT),
        GpuTextureFormat::Rg16Float => (glow::RG16F, glow::RG, glow::HALF_FLOAT),
        GpuTextureFormat::Rgba16Float => (glow::RGBA16F, glow::RGBA, glow::HALF_FLOAT),
        GpuTextureFormat::R32Float => (glow::R32F, glow::RED, glow::FLOAT),
        GpuTextureFormat::Rg32Float => (glow::RG32F, glow::RG, glow::FLOAT),
        GpuTextureFormat::Rgba32Float => (glow::RGBA32F, glow::RGBA, glow::FLOAT),
        GpuTextureFormat::Rgb565Unorm => (glow::RGB565, glow::RGB, glow::UNSIGNED_SHORT_5_6_5),
        GpuTextureFormat::Rgba4Unorm => (glow::RGBA4, glow::RGBA, glow::UNSIGNED_SHORT_4_4_4_4),
        GpuTextureFormat::Rgb5A1Unorm => (glow::RGB5_A1, glow::RGBA, glow::UNSIGNED_SHORT_5_5_5_1),
        GpuTextureFormat::Rgb10A2Unorm => (glow::RGB10_A2, glow::RGBA, glow::UNSIGNED_INT_2_10_10_10_REV),
        GpuTextureFormat::R11G11B10Float => (glow::R11F_G11F_B10F, glow::RGB, glow::UNSIGNED_INT_10F_11F_11F_REV),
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
        LinearRole::Buffer(_) | LinearRole::Readback => glow::ARRAY_BUFFER,
    };
    let hint = if source.reusable() { glow::STREAM_DRAW } else { glow::STATIC_DRAW };
    let len = source.bytes().as_slice().len();
    let native_len = if target == glow::UNIFORM_BUFFER {
        uniform_extent(len as u64)?
    } else {
        i32::try_from(len).map_err(|_| "native buffer capacity exceeds GL limits")?
    };
    Ok((target, hint, native_len))
}

/// Upload one checked interval of the selected copy-write buffer. No GL
/// object, callback, allocation or error branch may interrupt a live map.
#[cfg(not(target_arch = "wasm32"))]
fn write_range(core: &Core, offset: i32, data: &[u8], padding: usize) -> Result<(), String> {
    let target = glow::COPY_WRITE_BUFFER;
    let len = i32::try_from(data.len() + padding).map_err(|_| "invalid GL map length")?;
    let flags = glow::MAP_WRITE_BIT | glow::MAP_INVALIDATE_RANGE_BIT;
    // SAFETY: the caller bound the idle allocation and checked its capacity.
    // Only the requested interval is invalidated. Nothing reads mapped bytes.
    let dst = unsafe { core.dispatch().map_buffer_range(target, offset, len, flags) };
    if dst.is_null() {
        core.check_error("map upload buffer")?;
        return Err("glMapBufferRange returned null".into());
    }
    // SAFETY: a successful map exposes len writable bytes distinct from
    // the CPU source. Initialize the complete interval, including std140 tail.
    let valid = unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
        dst.add(data.len()).write_bytes(0, padding);
        (core.unmap_buffer)(target) != 0
    };
    let status = core.check_error("unmap upload buffer");
    if !valid {
        return Err("GL invalidated the mapped upload buffer".into());
    }
    status
}

/// WebGL2 exposes synchronous copies. The private tail is at most 15 bytes.
#[cfg(target_arch = "wasm32")]
fn write_range(core: &Core, offset: i32, data: &[u8], padding: usize) -> Result<(), String> {
    // SAFETY: both ranges fit the current idle store. JS does not retain the
    // borrowed Wasm view after bufferSubData returns.
    unsafe {
        core.dispatch().buffer_sub_data_u8_slice(glow::COPY_WRITE_BUFFER, offset, data);
        if padding != 0 {
            core.dispatch()
                .buffer_sub_data_u8_slice(glow::COPY_WRITE_BUFFER, offset + data.len() as i32, &[0; 15][..padding]);
        }
    }
    core.check_error("copy upload buffer")
}

/// Statically selected resource family; its native objects are never Rust trait objects over COM.
pub struct Backend;
/// Exclusive native construction capability; only this backend owns an executor reference.
pub struct Preparation<'a> {
    /// The existing driver owns queues and completion tracking, not the shared physical core.
    executor: &'a mut Executor,
}
impl crate::gpu::native::physical::Device for Core {
    fn health(&self) -> Result<(), String> {
        self.ensure_live()
    }
    fn storage_available(&self) -> Result<(), String> {
        self.current()
    }
}
impl crate::gpu::native::physical::Image<Core> for Image {
    fn belongs_to(&self, core: &Rc<Core>) -> bool {
        Rc::ptr_eq(&self.core, core)
    }
}

impl NativeResources for Backend {
    fn render_extent(core: &Self::Core) -> [u32; 2] {
        core.render_extent
    }
    fn texture_limits(core: &Self::Core) -> [u32; 3] {
        core.texture_limits
    }
    #[cfg(target_arch = "wasm32")]
    fn sampled_limits(core: &Self::Core, format: GpuTextureFormat, _dimension: GpuTextureDimension) -> Option<[u32; 4]> {
        // WebGL cannot upload a non-null FLOAT_32_UNSIGNED_INT_24_8_REV source.
        if format == GpuTextureFormat::Depth32FloatStencil8 || (format.info().ok()?.compressed() && !core.etc2) {
            return None;
        }
        Some([u32::MAX; 4])
    }
    fn binding_limits(core: &Self::Core) -> crate::render::shader::BindingLimits {
        core.bindings
    }
    fn line_widths(core: &Self::Core) -> [f32; 2] {
        core.line_widths
    }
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
    fn transform_feedback(core: &Core) -> bool {
        core.feedback
    }
    fn core<'a>(preparation: &'a Preparation<'_>) -> &'a Rc<Core> {
        &preparation.executor.core
    }
    fn check(preparation: &mut Preparation<'_>) -> Result<(), String> {
        preparation.executor.core.current()?;
        preparation.executor.check()
    }
    fn image_format(image: &Image) -> GpuTextureFormat {
        image.format
    }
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
    /// Refresh a fixed store through an independent binding. The creation
    /// path has already classified WebGL index objects as element arrays.
    fn update_buffer(source: &BufferVersion, native: &Rc<Buffer>, preparation: &mut Preparation<'_>) -> Result<(), String> {
        let executor = &mut preparation.executor;
        executor.core.current()?;
        executor.uploads.try_reserve(1).map_err(|error| error.to_string())?;
        let (_, _, capacity) = buffer_layout(source)?;
        let span = source.dirty_range();
        let bytes = source.bytes().as_slice();
        let tail = if span.end == bytes.len() { capacity as usize - bytes.len() } else { 0 };
        // GL_FALSE from unmap can invalidate even bytes outside this range.
        executor
            .write_buffer(native, span.start as i32, &bytes[span], tail)
            .inspect_err(|_| source.mark_dirty(0..bytes.len()))
    }
    /// Pixel replacement writes existing image storage after earlier captures retire.
    fn update_image(source: &TextureVersion, native: &Rc<Image>, preparation: &mut Preparation<'_>) -> Result<(), String> {
        let (desc, bytes) = source.upload_pixels()?;
        let executor = &mut preparation.executor;
        executor.uploads.try_reserve(1).map_err(|error| error.to_string())?;
        let encoding = sampled_format(desc.format).ok_or("unsupported sampled texture encoding")?;
        executor.write_image(native, desc, encoding, &bytes, source.receipt())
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

/// One vertex, index or uniform store. The charge follows every issued use.
pub type Buffer = crate::gpu::backends::retirement::Deferred<BufferData>;
/// Native state and receipts moved together into the deletion batch.
pub struct BufferData {
    /// Owns the exact physical generation needed by the destructor.
    core: Rc<Core>,
    /// Buffer name in that generation.
    raw: glow::Buffer,
    /// Refund only after deleting or abandoning the storage.
    _charge: BackingCharge,
}
impl crate::gpu::backends::retirement::Release for BufferData {
    fn release(self, selected: bool) {
        if selected || self.core.for_drop() {
            // SAFETY: the last owner selected the original generation.
            unsafe { self.core.dispatch().delete_buffer(self.raw) };
        }
    }
}
/// Sampling state shared by prepared draws and their submitted work.
pub type Sampler = crate::gpu::backends::retirement::Deferred<SamplerData>;
/// Native state and receipts moved together into the deletion batch.
pub struct SamplerData {
    /// Owns the exact physical generation needed by the destructor.
    core: Rc<Core>,
    /// Immutable sampler name in that generation.
    raw: glow::Sampler,
    /// Refund only after deleting or abandoning the sampler.
    _charge: BackingCharge,
}
impl crate::gpu::backends::retirement::Release for SamplerData {
    fn release(self, selected: bool) {
        if selected || self.core.for_drop() {
            // SAFETY: the last owner selected the original generation.
            unsafe { self.core.dispatch().delete_sampler(self.raw) };
        }
    }
}
/// Linked program with its native layout and immutable execution metadata.
pub type Pipeline = crate::gpu::backends::retirement::Deferred<PipelineData>;
/// Native state and receipts moved together into the deletion batch.
pub struct PipelineData {
    /// Program's physical context lifetime.
    core: Rc<Core>,
    /// Exactly one successfully linked native program.
    raw: glow::Program,
    /// Definition and both shader reservations, with no source-owner back-edge.
    _charges: [BackingCharge; 3],
    /// Exact fixed state needed by replay after the source version expires.
    info: GpuPipelineInfo,
    /// Checked attributes copied once at successful variant construction.
    attributes: Vec<GpuVertexAttribute>,
    /// Checked stream stepping copied once at successful variant construction.
    layouts: Vec<GpuVertexBufferLayout>,
    /// Private target-coordinate adaptation location, not shader-compiler target policy.
    target_height: Option<glow::UniformLocation>,
    /// Linked default uniforms for each active stage. A compiler may
    /// remove entire rows of unused slots, including all level guards.
    metadata: Vec<(GpuShaderStage, [Option<glow::UniformLocation>; 8])>,
}
impl crate::gpu::backends::retirement::Release for PipelineData {
    fn release(self, selected: bool) {
        if selected || self.core.for_drop() {
            // SAFETY: the last owner selected the original generation.
            unsafe { self.core.dispatch().delete_program(self.raw) };
        }
    }
}
/// Opaque prepared native commands can outlive public resources and their driver facade.
#[derive(Clone)]
pub(crate) struct PreparedBlock {
    /// Native-only snapshots and original metadata accounting.
    data: Rc<PreparedData>,
}
#[cfg(all(test, not(target_arch = "wasm32")))]
impl PreparedBlock {
    /// Copy names without extending storage lifetime.
    pub(super) fn last_buffers(&self) -> [glow::Buffer; 2] {
        let PreparedCommand::Draw(draw) = self.data.rows.commands.last().unwrap() else {
            panic!("expected draw")
        };
        [self.data.rows.vertices[draw.vertices.start].1.raw, draw.index.as_ref().unwrap().0.raw]
    }
    /// Strip the final vertex slot to force a lookup failure after earlier
    /// commands have issued. This fixture must still own its data exclusively.
    pub(super) fn remove_last_vertices(&mut self) {
        let data = Rc::get_mut(&mut self.data).unwrap();
        let PreparedCommand::Draw(last) = data.rows.commands.last_mut().unwrap() else {
            panic!("expected draw")
        };
        last.vertices.end = last.vertices.start;
    }

    /// Native test observation checks actual warm program reuse without an instrumentation cache.
    pub(super) fn first_pipeline(&self) -> Rc<Pipeline> {
        let PreparedCommand::Draw(draw) = &self.data.rows.commands[0] else {
            panic!("draw")
        };
        draw.pipeline.clone()
    }
}

/// Native representations retain no entire sealed block or Domain.
struct PreparedData {
    /// Direct and synchronous replay. Batch receipts retain their own charge.
    _replay: Option<crate::gpu::budget::PendingCharge>,
    /// Pass-specific query storage, retained as long as the submitted commands.
    queries: Option<crate::gpu::query::Binding<super::QueryPool>>,
    /// Concrete compatible physical context, never the renderer facade.
    core: Rc<Core>,
    /// Coordinate/winding adaptation is part of the prepared target contract.
    offscreen: bool,
    /// Flat native rows belong to one occurrence until its last use.
    rows: NativeRows,
    /// Taken only when the arrays are entirely empty again.
    storage: Option<PendingCharge>,
    /// Original source capacity, no admission authority.
    _capacity: PendingCharge,
}
impl Drop for PreparedData {
    fn drop(&mut self) {
        // Destruction may select another context or reenter a provider.
        // Finish all releases before taking the account's short cache borrow.
        let mut rows = std::mem::take(&mut self.rows);
        rows.commands.clear();
        rows.vertices.clear();
        rows.uniforms.clear();
        rows.textures.clear();
        rows.metadata.clear();
        if let Some(storage) = self.storage.take() {
            storage.park_native(rows);
        }
    }
}
/// Real fence ownership covers draws, initialization and output attachments independently.
struct Submitted {
    /// None marks a completed sync until the separate owner-release phase.
    fence: Option<glow::Fence>,
    /// Actual native resources for every issued draw.
    _blocks: ChargedList<PreparedBlock>,
    /// Actual unpublished/native initialization owners, not CPU sources.
    _uploads: Vec<Upload>,
    /// Destination owner remains present for clear-only and uncertain frames too.
    _targets: ChargedList<Rc<OutputState>>,
    /// Original capacity remains charged through asynchronous initialization.
    _capacity: Vec<PendingCharge>,
}
/// Issued initialization tracks actual storage even before its source slot can be published.
enum Upload {
    /// Vertex/index/uniform creation share native storage ownership.
    Buffer { _resource: Rc<Buffer> },
    /// Imports retain their own use charge independently from a shared image's lifetime.
    Image { _image: Rc<Image>, _receipt: Option<BackingCharge> },
}
/// Slot, native vertex store and byte offset.
type NativeVertex = (u32, Rc<Buffer>, u64);
/// Unit, sampled image, sampler and per-import receipt.
type NativeSample = (u32, Rc<Image>, Rc<Sampler>, BackingCharge);
/// Unit, uniform store, byte offset and native binding size.
type NativeUniform = (u32, Rc<Buffer>, u64, i32);
/// One physical stage's metadata rows.
type NativeMetadata = crate::gpu::resource::metadata::StageMetadata;
/// Native binding arrays belong to one occurrence. Only populated categories
/// allocate and each is reserved at its checked final length, before issue.
#[derive(Default)]
pub(crate) struct NativeRows {
    /// Position within a submission. This selects empty capacity only.
    pub(crate) ordinal: usize,
    /// Exact painter-order native operations.
    commands: Vec<PreparedCommand>,
    /// Checked byte offsets and exact vertex buffer owners.
    vertices: Vec<NativeVertex>,
    /// Stage-addressed samples and independent per-import receipts.
    textures: Vec<NativeSample>,
    /// Stage-addressed, privately padded uniform bindings.
    uniforms: Vec<NativeUniform>,
    /// Up to two records per draw, matching linked pipeline order.
    metadata: Vec<NativeMetadata>,
}
impl NativeRows {
    /// An idle entry cannot retain a driver allocation or any other owner.
    pub(crate) fn is_empty(&self) -> bool {
        self.commands.is_empty() && self.vertices.is_empty() && self.uniforms.is_empty() && self.textures.is_empty() && self.metadata.is_empty()
    }
    /// Equal byte totals alone do not make binding layouts interchangeable.
    fn capacities(&self) -> [usize; 5] {
        [
            self.commands.capacity(),
            self.vertices.capacity(),
            self.textures.capacity(),
            self.uniforms.capacity(),
            self.metadata.capacity(),
        ]
    }
    /// Checked physical bytes, including one header for each retained array.
    fn bytes(lengths: [usize; 5]) -> Option<usize> {
        let units = [
            size_of::<PreparedCommand>(),
            size_of::<NativeVertex>(),
            size_of::<NativeSample>(),
            size_of::<NativeUniform>(),
            size_of::<NativeMetadata>(),
        ];
        lengths
            .into_iter()
            .zip(units)
            .try_fold(size_of::<Self>(), |bytes, (len, unit)| bytes.checked_add(len.checked_mul(unit)?))
    }

    /// The logical block already bounds the individual counts. Sum them
    /// independently so empty categories do not allocate any backing array.
    fn reserve(block: &Block, plan: &mut plan::Plan) -> Result<(Self, PendingCharge), String> {
        let mut totals = [0usize; 4];
        for (position, command) in block.commands().iter().enumerate() {
            if !matches!(command, Command::Draw(_)) {
                continue;
            }
            let draw = block.draw_at(position).ok_or("invalid draw ranges")?;
            let lengths = [
                draw.vertex_buffers.len(),
                draw.textures.len(),
                draw.uniforms.len(),
                draw.pipeline.metadata_stages().count(),
            ];
            for (total, length) in totals.iter_mut().zip(lengths) {
                *total = total.checked_add(length).ok_or_else(|| plan.reject(neocogi_com_sdk::NC_E_OUT_OF_RANGE))?;
            }
        }
        let counts = [block.commands().len(), totals[0], totals[1], totals[2], totals[3]];
        let requested = Self::bytes(counts).ok_or_else(|| plan.reject(neocogi_com_sdk::NC_E_OUT_OF_RANGE))?;
        let (mut rows, mut charge) = block
            .retain_capacity()
            .native_rows(requested, |rows| rows.capacities() == counts)
            .map_err(|e| plan.reject(e))?;
        debug_assert!(rows.is_empty());
        let mut oom = |_| plan.reject(neocogi_com_sdk::NC_E_OUT_OF_MEMORY);
        rows.commands.try_reserve_exact(counts[0]).map_err(&mut oom)?;
        rows.vertices.try_reserve_exact(totals[0]).map_err(&mut oom)?;
        rows.textures.try_reserve_exact(totals[1]).map_err(&mut oom)?;
        rows.uniforms.try_reserve_exact(totals[2]).map_err(&mut oom)?;
        rows.metadata.try_reserve_exact(totals[3]).map_err(&mut oom)?;
        let actual = Self::bytes(rows.capacities()).ok_or_else(|| plan.reject(neocogi_com_sdk::NC_E_OUT_OF_RANGE))?;
        if actual != requested {
            charge.resize_unique(actual).map_err(|e| plan.reject(e))?;
        }
        Ok((rows, charge))
    }
}

/// Complete immutable native draw, with no source versions or drawing authority.
struct PreparedDraw {
    /// Linked target variant and copied fixed/layout state.
    pipeline: Rc<Pipeline>,
    /// Exact slots, native allocation owners and validated byte bases.
    vertices: std::ops::Range<usize>,
    /// Whole geometry index allocation and its physical element format.
    index: Option<(Rc<Buffer>, IndexFormat)>,
    /// Image/sampler pairs retain per-import use accounting independently of physical sharing.
    textures: std::ops::Range<usize>,
    /// Persistent uniform backing, logical offset and private std140 binding extent.
    uniforms: std::ops::Range<usize>,
    /// Values ordered exactly as the linked pipeline's stage locations.
    metadata: std::ops::Range<usize>,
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
    Stencil(u8, u8, Rect),
}
/// Driver owns pending and submitted uses independently of logical resources.
pub(in crate::gpu::backends::glow) struct Executor {
    /// Final native drops enqueue here until the next safe maintenance boundary.
    retired: crate::gpu::backends::retirement::Retirements<BufferData, super::ImageData, SamplerData, PipelineData>,
    /// Set at an actual upload or queue call. The exclusive transfer entry
    /// resets this before each operation and consumes it even on failure.
    pub(super) upload_state: crate::gpu::native::IssueState,
    /// Stop after the first actual upload but before any draw.
    #[cfg(all(test, feature = "glow"))]
    pub(super) fail_after_write: bool,
    /// Dispatch selected through the actual physical owner.
    gl: Rc<glow::Context>,
    /// Physical generation retained by each native allocation.
    core: Rc<Core>,
    /// The endpoint can synchronize before releasing its private fences.
    /// Dropping this executor after that call must not wait a second time.
    closed: bool,
    /// Only an executing frame may retain attribute references. Closed
    /// before any pending block can retire, including on forgotten frames.
    active_array: Option<glow::VertexArray>,
    /// Unbound frame arrays reserved before the first payload upload.
    arrays: Vec<glow::VertexArray>,
    /// Exists only between begin_plan and end_plan on the owning renderer.
    plan: Option<plan::Plan>,
    /// Actual issued immediate draw owners survive frame abandonment.
    pending: ChargedList<PreparedBlock>,
    /// Initialization is tracked even without an acquired rendering target.
    uploads: Vec<Upload>,
    /// Clear-only outputs need attachment ownership independently of block count.
    pending_targets: ChargedList<Rc<OutputState>>,
    /// The enclosing ordered replay seals all pending parents together.
    pub(super) batching: bool,
    /// Real native fence/completion ownership.
    submitted: Vec<Submitted>,
    /// Source capacity follows preparatory native work through completion.
    upload_capacity: Vec<PendingCharge>,
}
impl Executor {
    /// Select at most once for a complete batch, after completion owners drop.
    pub(super) fn drain_deletions(&mut self) -> Result<bool, String> {
        self.retired.drain(|| self.core.current())
    }

    /// Resources remain lazy and object-owned.
    pub(in crate::gpu::backends::glow) fn new(core: Rc<Core>) -> Self {
        let gl = core.dispatch().clone();
        Self {
            gl,
            core,
            retired: Default::default(),
            closed: false,
            active_array: None,
            arrays: Vec::new(),
            plan: None,
            upload_state: Default::default(),
            #[cfg(all(test, feature = "glow"))]
            fail_after_write: false,
            pending: ChargedList::empty(),
            uploads: Vec::new(),
            pending_targets: ChargedList::empty(),
            batching: false,
            submitted: Vec::new(),
            upload_capacity: Vec::new(),
        }
    }
    /// Observe the name without extending any ownership.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(super) fn frame_array(&self) -> Option<glow::VertexArray> {
        self.active_array
    }

    /// Collection and target replacement may both have released owners.
    /// Select again after those boundaries before starting a new frame.
    pub(super) fn begin_array(&mut self) -> Result<(), String> {
        debug_assert!(self.active_array.is_none());
        self.core.current()?;
        // SAFETY: The current context owns this new name until close_array.
        self.active_array = Some(match self.arrays.pop() {
            Some(array) => array,
            None => unsafe { self.gl.create_vertex_array()? },
        });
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

    /// Close forgotten or abandoned frames too. Always service issued work,
    /// reporting the first error even if several stages fail.
    pub(in crate::gpu::backends::glow) fn maintain(&mut self) -> Result<(), String> {
        let closed = self.close_array();
        let completion = if self.batching {
            self.core.current().and_then(|()| self.check())
        } else {
            self.poll()
        };
        // Deletion can itself fail context selection after a successful poll.
        closed.and(completion).and(self.drain_deletions()).and_then(|_| self.core.ensure_live())
    }
    /// Reclaims previous work before subsequent preparation, even when the next frame is empty.
    pub(in crate::gpu::backends::glow) fn collect(&mut self) -> Result<(), String> {
        if !self.arrays.is_empty() {
            // The next frame consumes the already prepared upload and VAO.
            return self.core.current();
        }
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
        // Releasing a completed owner's last reference can run a foreign
        // selection callback, including one that closes this generation.
        // Finish every wait, deletion and diagnostic before that boundary.
        self.submitted.retain(|batch| batch.fence.is_some());
        completion.and(diagnostic).and(self.core.ensure_live())
    }
    /// Leave uncertain batches owned for a later poll or teardown.
    fn poll_submitted(&mut self) -> Result<(), String> {
        for batch in &mut self.submitted {
            self.core.ensure_live()?;
            let Some(fence) = batch.fence else { continue };
            // SAFETY: the selected generation owns every fence. A zero timeout only observes.
            let status = unsafe { self.gl.client_wait_sync(fence, 0, 0) };
            #[cfg(all(test, not(target_arch = "wasm32")))]
            let status = super::tests::wait_result(status, || {
                // SAFETY: the same live fence is still owned by this batch.
                unsafe { self.gl.client_wait_sync(fence, 0, 1_000_000_000) }
            });
            match status {
                glow::ALREADY_SIGNALED | glow::CONDITION_SATISFIED => {
                    self.core.ensure_live()?;
                    // SAFETY: this sync has signalled and has exactly one owner.
                    unsafe { self.gl.delete_sync(fence) };
                    batch.fence = None;
                }
                glow::TIMEOUT_EXPIRED => {}
                _ => return Err("failed to observe graphics completion".into()),
            }
        }
        Ok(())
    }
    /// Seals all issued immediate work; failed allocation/fence creation leaves its owners installed.
    pub(in crate::gpu::backends::glow) fn complete(&mut self) -> Result<(), String> {
        self.core.current()?;
        // An upload can fail before the first draw or target. Only the
        // actual uses and their charges belong to the outstanding fence.
        if self.pending.items.is_empty() {
            drop(self.pending.take());
        }
        if self.pending_targets.items.is_empty() {
            drop(self.pending_targets.take());
        }
        if self.pending.items.is_empty() && self.uploads.is_empty() && self.pending_targets.items.is_empty() {
            return Ok(());
        }
        self.submitted.try_reserve(1).map_err(|error| error.to_string())?;
        // SAFETY: Actual owners are already installed before fence creation/submission can fail.
        let fence = unsafe { self.gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0)? };
        unsafe { self.gl.flush() };
        self.submitted.push(Submitted {
            fence: Some(fence),
            _blocks: self.pending.take(),
            _uploads: std::mem::take(&mut self.uploads),
            _targets: self.pending_targets.take(),
            _capacity: std::mem::take(&mut self.upload_capacity),
        });
        Ok(())
    }
    /// Installs target lifetime before the host clear, independently of recorded block count.
    pub(in crate::gpu::backends::glow) fn retain_target(&mut self, output: Rc<OutputState>) -> Result<(), String> {
        if self.batching && self.pending_targets.items.len() == self.pending_targets.items.capacity() {
            return Err("missing GL target reservation".into());
        }
        self.pending_targets.items.try_reserve(1).map_err(|error| error.to_string())?;
        self.pending_targets.items.push(output);
        Ok(())
    }
    /// A setup error before the first upload, clear or copy cannot
    /// require a phantom submission on the next maintenance call.
    pub(super) fn cancel_unissued_target(&mut self) {
        if !self.upload_state.attempted() {
            self.pending_targets.items.pop();
        }
    }

    /// Tests can isolate one preparation without beginning a render pass.
    #[cfg(all(test, feature = "glow"))]
    pub(in crate::gpu::backends::glow) fn prepare(&mut self, block: &Block, offscreen: bool) -> Result<PreparedBlock, String> {
        self.begin_plan()?;
        let compiled = self.prepare_inputs(block, offscreen, &[], None).map_err(|e| super::FrameError::new(e).into());
        self.end_plan(None, 0, &mut Default::default(), compiled).map_err(|error| error.to_string())
    }

    /// Resolve each dependency against this invocation before lowering the draw.
    pub(in crate::gpu::backends::glow) fn prepare_inputs(
        &mut self,
        block: &Block,
        offscreen: bool,
        outputs: &[crate::gpu::blit::PassImages<Image>],
        replay: Option<crate::gpu::budget::PendingCharge>,
    ) -> Result<PreparedBlock, String> {
        block.admit_on(&self.core).map_err(|e| e.to_string())?;
        let mut plan = self.plan.take().ok_or("missing graphics preparation")?;
        let result = self.prepare_inner(&mut plan, block, offscreen, outputs, replay);
        self.plan = Some(plan);
        result
    }

    /// A failure here cannot leave a submitted upload or a dirty bit cleared.
    fn prepare_inner(
        &mut self,
        plan: &mut plan::Plan,
        block: &Block,
        offscreen: bool,
        outputs: &[crate::gpu::blit::PassImages<Image>],
        replay: Option<crate::gpu::budget::PendingCharge>,
    ) -> Result<PreparedBlock, String> {
        let before = plan.len();
        let (mut rows, storage) = NativeRows::reserve(block, plan)?;
        for (position, command) in block.commands().iter().enumerate() {
            let prepared = match command {
                Command::ClearColor { rgba, clip, .. } => PreparedCommand::Color(*rgba, *clip),
                Command::ClearStencil { value, mask, clip, .. } => PreparedCommand::Stencil(*value, *mask, *clip),
                Command::ClearDepth { depth, clip, .. } => PreparedCommand::Depth(*depth, *clip),
                Command::Draw(_) => {
                    PreparedCommand::Draw(self.prepare_draw(plan, &mut rows, &block.draw_at(position).ok_or("invalid draw ranges")?, offscreen, outputs)?)
                }
            };
            rows.commands.push(prepared);
        }
        self.core.current()?;
        self.check()?;
        plan.count_block(block, before, replay.as_ref())?;
        Ok(PreparedBlock {
            data: Rc::new(PreparedData {
                _replay: replay,
                queries: None,
                core: self.core.clone(),
                offscreen,
                rows,
                storage: Some(storage),
                _capacity: block.retain_capacity(),
            }),
        })
    }

    /// Capture native owners and import receipts, never a source draw or block.
    fn prepare_draw(
        &mut self,
        plan: &mut plan::Plan,
        rows: &mut NativeRows,
        draw: &Draw<'_>,
        offscreen: bool,
        outputs: &[crate::gpu::blit::PassImages<Image>],
    ) -> Result<PreparedDraw, String> {
        let pipeline = draw.pipeline.native(offscreen, &mut Preparation { executor: self })?;
        let vertices = rows.vertices.len();
        for binding in draw.vertex_buffers {
            rows.vertices.push((binding.slot, plan.buffer(self, &binding.buffer)?, binding.offset));
        }
        let index = draw
            .index
            .as_ref()
            .map(|binding| plan.buffer(self, &binding.buffer).map(|native| (native, binding.format)))
            .transpose()?;
        let textures = rows.textures.len();
        for binding in draw.textures {
            let native = match &binding.texture {
                crate::gpu::command::SampleSource::Texture(source) => plan.image(self, source)?,
                crate::gpu::command::SampleSource::Pass(_) => binding.texture.native(&mut Preparation { executor: self }, outputs)?,
            };
            rows.textures.push((
                texture_unit(binding.stage, binding.slot),
                native,
                binding.sampler.native(&mut Preparation { executor: self })?,
                binding.texture.receipt(),
            ));
        }
        let uniforms = rows.uniforms.len();
        for binding in draw.uniforms {
            let (buffer, offset, len) = plan.uniform(self, &binding.data)?;
            rows.uniforms.push((block_unit(binding.stage, binding.slot), buffer, offset, len));
        }
        let metadata = rows.metadata.len();
        rows.metadata.extend(
            pipeline
                .metadata
                .iter()
                .map(|(stage, _)| crate::gpu::resource::metadata::StageMetadata::capture(*stage, draw.textures, &draw.pipeline)),
        );
        Ok(PreparedDraw {
            pipeline,
            index,
            vertices: vertices..rows.vertices.len(),
            uniforms: uniforms..rows.uniforms.len(),
            textures: textures..rows.textures.len(),
            metadata: metadata..rows.metadata.len(),
            range: draw.range,
            viewport: draw.viewport,
            clip: draw.clip,
        })
    }
    /// Prepare a single destination. A failed bind or allocation may have
    /// installed a provisional owner without writing a byte. It must not
    /// force a phantom submission on the next maintenance call.
    fn standalone_upload(&mut self, upload: impl FnOnce(&mut Self) -> Result<(), String>) -> Result<(), String> {
        self.collect()?;
        let start = self.uploads.len();
        self.upload_state = Default::default();
        let result = upload(self);
        if result.is_err() && !self.upload_state.attempted() {
            self.uploads.truncate(start);
        }
        result
    }
    /// A fresh copy destination follows the normal native upload path.
    pub(in crate::gpu::backends::glow) fn prepare_transfer_buffer(&mut self, source: &BufferVersion) -> Result<(), String> {
        self.standalone_upload(|executor| source.native(&mut Preparation { executor }).map(drop))
    }
    /// Common typed atlas preparation uses the exact version's own image slot without target work.
    pub(in crate::gpu::backends::glow) fn prepare_texture(&mut self, source: Rc<TextureVersion>) -> Result<(), String> {
        self.standalone_upload(|executor| source.native(&mut Preparation { executor }).map(drop))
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
            let value = self.retired.buffers.own(BufferData {
                core: self.core.clone(),
                raw: self.gl.create_buffer()?,
                _charge: charge,
            })?;
            if bytes.is_some() {
                self.uploads.push(Upload::Buffer { _resource: value.clone() });
            }
            // Restore the current VAO's element binding. Other targets
            // use their generic binding independent of every indexed slot.
            use super::bindings::TransferBuffer;
            let restore = match target {
                glow::ARRAY_BUFFER => TransferBuffer::Array,
                glow::ELEMENT_ARRAY_BUFFER => TransferBuffer::Element,
                glow::UNIFORM_BUFFER => TransferBuffer::Uniform,
                _ => return Err("unsupported allocation target".into()),
            }
            .save(&self.core)?;
            self.gl.bind_buffer(target, Some(value.raw));
            let result = (|| {
                self.core.check_error("bind allocation")?;
                match bytes {
                    None => self.gl.buffer_data_size(target, native_len, hint),
                    Some(bytes) if bytes.len() == native_len as usize => {
                        self.upload_state.begin();
                        self.gl.buffer_data_u8_slice(target, bytes, hint);
                    }
                    Some(bytes) => {
                        let padding = native_len as usize - bytes.len();
                        self.gl.buffer_data_size(target, native_len, hint);
                        self.core.check_error("allocate uniform backing")?;
                        self.upload_state.begin();
                        self.gl.buffer_sub_data_u8_slice(target, 0, bytes);
                        self.gl.buffer_sub_data_u8_slice(target, bytes.len() as i32, &[0; 15][..padding]);
                    }
                }
                self.core.check_error("allocate graphics buffer")
            })();
            let cleanup = self.core.ensure_live().and_then(|()| {
                restore();
                self.core.check_error("restore allocation binding")
            });
            result.and(cleanup)?;
            Ok(value)
        }
    }
    /// One native sampling object per immutable version, independent of public owner lifetime.
    fn create_sampler(&mut self, source: &SamplerVersion) -> Result<Rc<Sampler>, String> {
        // SAFETY: Portable descriptor enums were admitted and this preparation core is current.
        unsafe {
            let value = self.retired.samplers.own(SamplerData {
                core: self.core.clone(),
                raw: self.gl.create_sampler()?,
                _charge: source.receipt(),
            })?;
            let desc = source.desc();
            #[cfg(target_arch = "wasm32")]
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
    pub(super) fn color_image(&mut self, size: Size, format: GpuTextureFormat) -> Result<Rc<Image>, String> {
        let physical = if format == GpuTextureFormat::Stencil8 {
            GpuTextureFormat::Depth24Stencil8
        } else {
            format
        };
        let desc = GpuTextureDesc::sampled_2d(size, physical, GpuTextureUpdate::Device);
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
        let desc = GpuTextureDesc::sampled_2d(size, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static);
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
        if initialize && pixels.is_none() && desc.mip_count != 1 {
            return Err("missing texture pixels".into());
        }
        self.core.current()?;
        self.check()?;
        let (target, parameter) = match desc.dimension {
            GpuTextureDimension::Cube => (glow::TEXTURE_CUBE_MAP, glow::MAX_CUBE_MAP_TEXTURE_SIZE),
            GpuTextureDimension::D3 => (glow::TEXTURE_3D, glow::MAX_3D_TEXTURE_SIZE),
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
            let image = self.retired.images.own(super::ImageData {
                core: self.core.clone(),
                target,
                raw: self.gl.create_texture()?,
                format: desc.format,
                size,
                _charge: charge,
            })?;
            if initialize {
                self.uploads.push(Upload::Image { _image: image.clone(), _receipt: None });
            }
            let restore = super::bindings::save_texture(&self.core, target)?;
            let unpack = (initialize || pixels.is_some()).then(|| super::bindings::save_unpack(&self.core)).transpose()?;
            if unpack.is_some() {
                super::GLRenderer::prepare_upload(&self.gl);
            }
            self.gl.bind_texture(target, Some(image.raw));
            let result = (|| -> Result<(), String> {
                self.core.check_error("bind allocation texture")?;
                self.gl.tex_parameter_i32(target, glow::TEXTURE_BASE_LEVEL, 0);
                self.gl.tex_parameter_i32(target, glow::TEXTURE_MAX_LEVEL, desc.mip_count as i32 - 1);
                self.gl.tex_parameter_i32(target, glow::TEXTURE_MIN_FILTER, glow::NEAREST as i32);
                self.gl.tex_parameter_i32(target, glow::TEXTURE_MAG_FILTER, glow::NEAREST as i32);
                self.gl.tex_parameter_i32(target, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
                self.gl.tex_parameter_i32(target, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
                let format = match encoding {
                    Encoding::Texels(format, _, _) => format,
                    Encoding::Blocks(format) => format,
                };
                if matches!(target, glow::TEXTURE_3D | glow::TEXTURE_2D_ARRAY) {
                    self.gl
                        .tex_storage_3d(target, desc.mip_count as i32, format, size.width, size.height, desc.depth_or_layers as i32);
                } else {
                    self.gl.tex_storage_2d(target, desc.mip_count as i32, format, size.width, size.height);
                }
                self.core.check_error("initialize graphics texture")?;
                if let Some(pixels) = pixels {
                    for (mip, level) in levels.enumerate() {
                        let data = level.bytes(pixels).map_err(|e| e.to_string())?;
                        encoding.write_level(&self.gl, target, mip as i32, level, data, &mut self.upload_state)?;
                        self.core.check_error("initialize graphics texture")?;
                    }
                }
                if initialize && pixels.is_none() {
                    let zero = &super::ZERO_BYTES;
                    for y in 0..size.height {
                        for x in (0..size.width).step_by(zero.len() / 4) {
                            let count = (size.width - x).min((zero.len() / 4) as i32);
                            self.upload_state.begin();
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
                    self.core.check_error("initialize graphics texture")?;
                }
                Ok(())
            })();
            let cleanup = self.core.ensure_live().and_then(|()| {
                if let Some(unpack) = unpack {
                    unpack();
                }
                restore();
                self.core.check_error("restore allocation texture")
            });
            result.and(cleanup)?;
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
        let layouts = Self::copied(source.vertex_buffers())?;
        let code = source.vertex_code().glsl().ok_or("GL requires a GLSL artifact")?;
        let raster = || -> Result<_, String> {
            let vertex = super::shader_adapter::vertex(code, offscreen)?;
            let (fragment, height) = super::shader_adapter::fragment(source.fragment_code().glsl().ok_or("GL requires a GLSL artifact")?, offscreen)?;
            Ok((vertex, fragment, height))
        };
        let capture = source
            .feedback
            .layout()
            .map(|l| super::feedback::Varyings::new(l, &source.vertex.artifact))
            .transpose()?;
        let (vertex, fragment, height_name) = if capture.is_some() {
            // CaptureOnly writes canonical gl_Position. Never apply the window flip.
            (code.to_owned(), "#version 300 es\nprecision highp float;\nvoid main() {}\n".to_owned(), None)
        } else {
            raster()?
        };
        let raw = super::create_program(&self.core, &vertex, &fragment, capture.as_ref()).map_err(|error| error.to_string())?;
        // SAFETY: The linked program belongs to this checked current context and exact reflected stages.
        let target_height = height_name.and_then(|name| unsafe { self.gl.get_uniform_location(raw, &name) });
        let value = self.retired.pipelines.own(PipelineData {
            core: self.core.clone(),
            raw,
            _charges: source.receipts(),
            info,
            attributes,
            layouts,
            target_height,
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
        })?;
        let restore = super::bindings::save_program(&self.core)?;
        // SAFETY: reflection and every name refer to this linked program
        // on the current context. Restore even on an incomplete artifact.
        let configured = (|| -> Result<(), String> {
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
            }
            Ok(())
        })();
        let cleanup = self.core.ensure_live().and_then(|()| {
            restore();
            self.check()
        });
        configured.and(cleanup)?;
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
        if self.batching && self.pending.items.len() == self.pending.items.capacity() {
            return Err("missing GL block reservation".into());
        }
        self.pending.items.try_reserve(1).map_err(|error| error.to_string())?;
        self.pending.items.push(block.clone());
        let array = self.active_array.ok_or("no active GL frame")?;
        // SAFETY: The live frame owns its private vertex state. Keep all
        // fallible work inside commands so cleanup also covers partial draws.
        unsafe { self.gl.bind_vertex_array(Some(array)) };
        let result = self.commands(block, logical, physical, offscreen);
        let cleanup = self.core.ensure_live().and_then(|()| {
            // SAFETY: no command changes the VAO. Clear its index binding first.
            unsafe {
                self.gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, None);
                self.gl.bind_vertex_array(None);
                self.gl.bind_buffer(glow::ARRAY_BUFFER, None);
                self.gl.use_program(None);
            }
            self.check()
        });
        result.and(cleanup)
    }

    /// Issue the commands under the active frame VAO in painter order.
    fn commands(&self, block: &PreparedBlock, logical: Size, physical: Size, offscreen: bool) -> Result<(), String> {
        let gl = &self.gl;
        for (_position, command) in block.data.rows.commands.iter().enumerate() {
            let clip = match command {
                PreparedCommand::Draw(draw) => draw.clip,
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
                #[cfg(target_arch = "wasm32")]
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
                        if offscreen {
                            gl.draw_buffers(&[glow::COLOR_ATTACHMENT0]);
                        }
                        gl.clear_color(r, g, b, a);
                        gl.clear(glow::COLOR_BUFFER_BIT);
                    }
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
                        if let Some(binding) = &block.data.queries
                            && let Some(slot) = binding.slots.index(_position)
                        {
                            binding
                                .pool
                                .draw(slot, || self.draw(draw, &block.data.rows, logical, physical, offscreen, None))?;
                            continue;
                        }
                        let capture = block
                            .data
                            .queries
                            .as_ref()
                            .and_then(|b| b.slots.capture(_position).map(|i| (&b.pool.feedback, i)));
                        self.draw(draw, &block.data.rows, logical, physical, offscreen, capture)?;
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
        rows: &NativeRows,
        logical: Size,
        physical: Size,
        offscreen: bool,
        capture: Option<(&super::feedback::Buffers, usize)>,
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
            if offscreen {
                gl.draw_buffers(&super::draw_buffers(info.blend.color_outputs));
            }
            gl.viewport(view.x as i32, y as i32, view.width as i32, view.height as i32);
            gl.depth_range_f32(info.depth.near, info.depth.far);
            {
                if info.multisample.alpha_to_coverage {
                    gl.enable(glow::SAMPLE_ALPHA_TO_COVERAGE);
                }
                if let neocogi_com_sdk::ComOption::Some(coverage) = info.multisample.coverage {
                    gl.enable(glow::SAMPLE_COVERAGE);
                    gl.sample_coverage(coverage.value, coverage.invert);
                }
            }
            if let neocogi_com_sdk::ComOption::Some(bias) = info.depth.bias {
                gl.enable(glow::POLYGON_OFFSET_FILL);
                gl.polygon_offset(bias.factor, bias.units);
            }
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
            for ((_, locations), state) in draw.pipeline.metadata.iter().zip(&rows.metadata[draw.metadata.clone()]) {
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
            for attribute in &draw.pipeline.attributes {
                let (slot, buffer, offset) = rows.vertices[draw.vertices.clone()]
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
                let info = attribute.format.info().expect("validated vertex format");
                let components = i32::from(info.components);
                let kind = vertex_type(attribute.format);
                let offset = (*offset + u64::from(attribute.offset)) as i32;
                // Byte and short storage can deliver either floats or integers.
                // Select the pointer API from the shader family, not the GL type.
                if info.scalar == ShaderScalar::Float32 {
                    let normalized = !matches!(kind, glow::FLOAT | glow::HALF_FLOAT);
                    gl.vertex_attrib_pointer_f32(attribute.location, components, kind, normalized, layout.stride as i32, offset);
                } else {
                    gl.vertex_attrib_pointer_i32(attribute.location, components, kind, layout.stride as i32, offset);
                }
                gl.vertex_attrib_divisor(attribute.location, u32::from(layout.step == GpuStepMode::Instance));
            }
            for (unit, texture, sampler, _) in &rows.textures[draw.textures.clone()] {
                gl.active_texture(glow::TEXTURE0 + unit);
                gl.bind_texture(texture.target, Some(texture.raw));
                gl.bind_sampler(*unit, Some(sampler.raw));
            }
            for (unit, uniform, offset, len) in &rows.uniforms[draw.uniforms.clone()] {
                gl.bind_buffer_range(glow::UNIFORM_BUFFER, *unit, Some(uniform.raw), *offset as i32, *len);
            }
            match draw.range {
                DrawRange::Vertices { first, count, instances } => {
                    let issue = || gl.draw_arrays_instanced(mode, first as i32, count as i32, instances as i32);
                    if let Some((buffers, index)) = capture {
                        return buffers.draw(index, mode, issue);
                    }
                    issue();
                }
                DrawRange::Indices { first, count, instances } => {
                    let (buffer, format) = draw.index.as_ref().ok_or("prepared index binding missing")?;
                    let (kind, size) = if *format == IndexFormat::U16 {
                        (glow::UNSIGNED_SHORT, 2)
                    } else {
                        (glow::UNSIGNED_INT, 4)
                    };
                    gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(buffer.raw));
                    // Both widened and expanded ranges fit the admitted physical
                    // allocation. Its byte cap also fits GL's signed offset.
                    const _: () = assert!(crate::gpu::resource::MAX_BUFFER_BYTES <= i32::MAX as usize);
                    gl.draw_elements_instanced(mode, count as i32, kind, (u64::from(first) * size) as i32, instances as i32);
                    gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, None);
                }
            }
        }
        Ok(())
    }
}

impl Drop for Executor {
    /// Also handle partially constructed and directly owned renderers.
    fn drop(&mut self) {
        self.shutdown();
        // Shutdown has no next frame for releases nested in selection.
        while matches!(self.drain_deletions(), Ok(true)) {}
    }
}

impl Executor {
    /// Only the native host waits. WebGL retains issued uses internally
    /// and does not promise another browser task after this release.
    pub(super) fn shutdown(&mut self) {
        if std::mem::replace(&mut self.closed, true) {
            return;
        }
        let _ = self.close_array();
        let _ = self.discard_arrays();
        if self.core.for_drop() {
            #[cfg(not(target_arch = "wasm32"))]
            {
                // SAFETY: synchronize on the issuing context before releasing
                // possibly submitted work, including failed fence creation.
                unsafe { self.gl.finish() };
                let _ = self.core.check_error("finish native GL work");
            }
            // Never release a batch while another sync still needs dispatch.
            for batch in &self.submitted {
                if self.core.ensure_live().is_err() {
                    break;
                }
                if let Some(fence) = batch.fence {
                    // SAFETY: the selected live context owns this sync.
                    unsafe { self.gl.delete_sync(fence) };
                }
            }
        }
        drop(self.pending.take());
        self.uploads.clear();
        drop(self.pending_targets.take());
        self.submitted.clear();
        self.upload_capacity.clear();
    }
}

/// Flattens the bounded stage-local resource namespace into native GL binding indices.
fn texture_unit(stage: GpuShaderStage, slot: u32) -> u32 {
    let limits = crate::render::shader::BindingLimits::MAX;
    if stage == GpuShaderStage::Vertex { slot } else { limits.textures + slot }
}

/// UBO indices are independent of sampler units. Keep every fragment
/// block above the complete vertex block range.
fn block_unit(stage: GpuShaderStage, slot: u32) -> u32 {
    let limits = crate::render::shader::BindingLimits::MAX;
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
        GpuBlendFactor::ConstantColor => glow::CONSTANT_COLOR,
        GpuBlendFactor::OneMinusConstantColor => glow::ONE_MINUS_CONSTANT_COLOR,
        GpuBlendFactor::ConstantAlpha => glow::CONSTANT_ALPHA,
        GpuBlendFactor::OneMinusConstantAlpha => glow::ONE_MINUS_CONSTANT_ALPHA,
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
/// Native storage type only. The contract supplies both lane count and
/// the scalar type delivered by the matching GL pointer function.
fn vertex_type(value: GpuVertexFormat) -> u32 {
    use GpuVertexFormat as F;
    match value {
        F::Uint8 | F::Uint8x2 | F::Uint8x4 | F::Unorm8 | F::Unorm8x2 | F::Unorm8x4 => glow::UNSIGNED_BYTE,
        F::Sint8 | F::Sint8x2 | F::Sint8x4 | F::Snorm8 | F::Snorm8x2 | F::Snorm8x4 => glow::BYTE,
        F::Uint16 | F::Uint16x2 | F::Uint16x4 | F::Unorm16 | F::Unorm16x2 | F::Unorm16x4 => glow::UNSIGNED_SHORT,
        F::Sint16 | F::Sint16x2 | F::Sint16x4 | F::Snorm16 | F::Snorm16x2 | F::Snorm16x4 => glow::SHORT,
        F::Float16 | F::Float16x2 | F::Float16x4 => glow::HALF_FLOAT,
        F::Float32 | F::Float32x2 | F::Float32x3 | F::Float32x4 => glow::FLOAT,
        F::Uint32 | F::Uint32x2 | F::Uint32x3 | F::Uint32x4 => glow::UNSIGNED_INT,
        F::Sint32 | F::Sint32x2 | F::Sint32x3 | F::Sint32x4 => glow::INT,
        F::Unorm10_10_10_2 => glow::UNSIGNED_INT_2_10_10_10_REV,
        _ => unreachable!("validated vertex format"),
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "mapping_tests.rs"]
mod mapping_tests;

/// Map the validated eight stencil operations without changing saturation or wrap semantics.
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

impl PreparedBlock {
    /// Attach this occurrence's indices once, before any command owner is cloned.
    pub(crate) fn bind_queries(&mut self, binding: crate::gpu::query::Binding<super::QueryPool>) -> Result<(), crate::gpu::abi::RenderError> {
        Rc::get_mut(&mut self.data).ok_or(crate::gpu::abi::RENDER_E_STATE)?.queries = Some(binding);
        Ok(())
    }
}

/// A hit must match all five typed arrays. Exercise a third simultaneous
/// use, recovery and pressure at the exact bytes charged by this target.
#[test]
fn native_rows_return_empty_and_never_limit_simultaneous_uses() {
    use crate::gpu::budget::Account;
    let shape = [2, 1, 0, 1, 2];
    let bytes = NativeRows::bytes(shape).unwrap();
    let limit = 3 * bytes + 1;
    let account = Account::new(RenderBudget {
        pending_bytes: limit as u64,
        ..Default::default()
    })
    .unwrap();
    let source = account.pending(1).unwrap();
    let get = || source.native_rows(bytes, |rows| rows.capacities() == shape);
    let (mut a, charge) = get().unwrap();
    assert!(a.is_empty());
    a.commands.try_reserve_exact(shape[0]).unwrap();
    a.vertices.try_reserve_exact(shape[1]).unwrap();
    a.uniforms.try_reserve_exact(shape[3]).unwrap();
    a.metadata.try_reserve_exact(shape[4]).unwrap();
    let pointer = a.commands.as_ptr();
    let b = get().unwrap();
    let c = get().unwrap();
    assert_eq!(get().err(), Some(neocogi_com_sdk::NC_E_OUT_OF_RANGE));
    drop((b, c));
    assert_eq!(a.capacities(), shape);
    charge.park_native(a);
    assert_eq!(account.pending_bytes(), 1);
    let (again, charge) = get().unwrap();
    assert_eq!(again.capacities(), shape);
    assert_eq!(again.commands.as_ptr(), pointer);
    charge.park_native(again);
    // The unrelated request consumes all headroom, dropping the idle arrays.
    drop(account.pending(limit - 1).unwrap());
    let (fresh, charge) = get().unwrap();
    assert_eq!(fresh.capacities(), [0; 5]);
    drop((fresh, charge, source));
    assert_eq!(account.pending_bytes(), 0);
    assert_eq!(NativeRows::bytes([usize::MAX; 5]), None);
}
