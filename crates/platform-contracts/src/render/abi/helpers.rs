//! Rust conveniences layered over the generated `neocogi.renderer` ABI.
//!
//! These helpers validate local values and do not contribute to the module's
//! generated ABI description or declaration identities.

use crate::render::abi::*;
use neocogi_com_sdk::{NC_E_INVALID_ARG, NcStatus};

/// Maximum byte count accepted for one uncompressed RGBA image.
pub const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;

/// Maximum number of sealed generic contributions accepted in one renderer submission.
pub const MAX_RENDER_BLOCKS: u32 = 1024 * 1024;

/// Renderer state is already borrowed by another upload, submission, or resource operation.
pub const RENDER_E_BUSY: NcStatus = NcStatus::from_code(-1001);

/// A texture or graphics capability belongs to a different renderer device.
pub const RENDER_E_OWNER: NcStatus = NcStatus::from_code(-1002);

/// An invocation-bound graphics view or recording frame is no longer active.
pub const RENDER_E_EXPIRED: NcStatus = NcStatus::from_code(-1003);

/// An operation is illegal in the current recording/session state.
pub const RENDER_E_STATE: NcStatus = NcStatus::from_code(-1004);

/// A renderer backend failed; the operation error owns its concrete detail.
pub const RENDER_E_BACKEND: NcStatus = NcStatus::from_code(-1005);

/// The resource group's immutable creation permissions forbid this operation.
pub const RENDER_E_PERMISSION: NcStatus = NcStatus::from_code(-1006);

/// Window work could not start, including a positive requested size that
/// differs from the drawable. Synchronize and record a fresh frame. A failure
/// after user work has issued never permits replay.
pub const RENDER_E_WINDOW_RETRY: NcStatus = NcStatus::from_code(-1007);

/// A valid operation has no exact implementation on this device or build.
pub const RENDER_E_UNSUPPORTED: NcStatus = NcStatus::from_code(-1008);

/// Each distinct type retains its own legal mask across ABI calls.
macro_rules! usage_mask {
    ($ty:ident, $($name:ident = $bit:expr => $doc:literal),+) => {
        impl $ty {
            $(#[doc = $doc] pub const $name: Self = Self { bits: 1u32 << $bit };)+
            /// All valid operation bits for this resource family.
            pub const ALL_BITS:u32 = 0 $(|Self::$name.bits)+;
            /// True if every requested permission was included.
            pub const fn contains(self, mask:Self)->bool { self.bits & mask.bits == mask.bits }
            /// Empty and unknown masks are invalid on every device.
            pub const fn valid(self)->bool { self.bits != 0 && self.bits & !Self::ALL_BITS == 0 }
        }
        impl std::ops::BitOr for $ty {
            type Output = Self;
            fn bitor(self, other:Self)->Self { Self { bits:self.bits | other.bits } }
        }
    };
}

usage_mask!(GpuBufferUsage,
    VERTEX=0 => "Vertex or instance stream input.",
    UNIFORM=1 => "Reflected uniform block input.",
    COPY_SRC=2 => "Source of a copy or readback.",
    COPY_DST=3 => "Destination of a GPU copy.",
    TRANSFORM_FEEDBACK=4 => "Destination of captured vertex outputs.");
usage_mask!(GpuTextureUsage,
    SAMPLED=0 => "Bind as a sampled texture.",
    COPY_SRC=1 => "Source of a texture copy or readback.",
    COPY_DST=2 => "Destination of a texture copy or mip generation.",
    RENDER_ATTACHMENT=3 => "Host-owned attachment storage.");

impl GpuBufferDesc {
    /// Check logical capacity and GPU write permissions before reading caller data.
    pub fn checked_len(self) -> Result<usize, NcStatus> {
        let destination = self.usage.contains(GpuBufferUsage::COPY_DST) || self.usage.contains(GpuBufferUsage::TRANSFORM_FEEDBACK);
        if !self.usage.valid() || destination != (self.update == GpuBufferUpdate::Device) {
            return Err(NC_E_INVALID_ARG);
        }
        if self.byte_len == 0 || self.byte_len > MAX_IMAGE_BYTES as u64 {
            return Err(neocogi_com_sdk::NC_E_OUT_OF_RANGE);
        }
        Ok(self.byte_len as usize)
    }
}

impl GpuVertexFormat {
    /// Byte stride of one tightly packed attribute. Packed formats occupy a single word.
    pub fn packed_stride(self, components: u8) -> Result<u32, NcStatus> {
        use GpuVertexFormat as F;
        let width = match self {
            F::Sint8 | F::Uint8 => 1,
            F::Float16 | F::Sint16 | F::Uint16 => 2,
            F::Float32 | F::Fixed16x16 | F::Sint32 | F::Uint32 => 4,
            F::Sint2101010Rev | F::Uint2101010Rev if components == 4 => return Ok(4),
            F::Sint2101010Rev | F::Uint2101010Rev => return Err(NC_E_INVALID_ARG),
            _ => return Err(neocogi_com_sdk::NC_E_INVALID_TAG),
        };
        if !(1..=4).contains(&components) {
            return Err(NC_E_INVALID_ARG);
        }
        Ok(width * u32::from(components))
    }
}

impl GpuVertexAttribute {
    /// Read a field in a declared stream. Validation occurs against the layout and reflected input.
    pub fn stream(location: u32, slot: u32, offset: u32, format: GpuVertexFormat, components: u8, conversion: GpuVertexConversion) -> Self {
        Self {
            location,
            source: GpuVertexSource::Stream {
                slot,
                offset,
                format,
                components,
                conversion,
            },
        }
    }
}

impl GpuVertexStreamInfo {
    /// The sole representation allowed for an unbound slot.
    pub const EMPTY: Self = Self { offset: 0, stride: 0, element_count: 0 };

    /// Validate a complete final record, independently of which attributes the shader consumes.
    pub fn checked_end(self, buffer: GpuBufferDesc, max_stride: u32) -> Result<u64, NcStatus> {
        if !buffer.usage.valid() || !buffer.usage.contains(GpuBufferUsage::VERTEX) || self.stride == 0 || self.element_count == 0 {
            return Err(NC_E_INVALID_ARG);
        }
        if self.stride > max_stride {
            return Err(neocogi_com_sdk::NC_E_OUT_OF_RANGE);
        }
        self.offset
            .checked_add(u64::from(self.stride) * u64::from(self.element_count))
            .filter(|end| *end <= buffer.byte_len)
            .ok_or(neocogi_com_sdk::NC_E_OUT_OF_RANGE)
    }
}

impl GpuSampledType {
    /// Default declaration for a paired 2D floating-point color texture.
    pub const FLOAT_2D: Self = Self {
        dimension: GpuTextureDimension::D2,
        sample: GpuSampleType::Float,
    };

    /// Only sampled classes that the selected program profile can
    /// express may cross either the writer or reflection boundary.
    pub(crate) fn valid_shader_type(self) -> bool {
        use GpuTextureDimension as D;
        self == Self::FLOAT_2D
            || matches!(self.dimension, D::D2 | D::D3 | D::Cube | D::D2Array)
                && (matches!(self.sample, GpuSampleType::Float | GpuSampleType::Sint | GpuSampleType::Uint)
                    || self.dimension != D::D3 && matches!(self.sample, GpuSampleType::Depth | GpuSampleType::Shadow))
    }

    /// Lanes in a size query or an exact coordinate for this shader type.
    /// A cube reports the extent of one face. A layer count never shrinks
    /// with the mip level. Returns zero for an unknown dimension.
    pub fn extent_width(self) -> u8 {
        use GpuTextureDimension as D;
        match self.dimension {
            D::D2 | D::Cube => 2,
            D::D3 | D::D2Array => 3,
            _ => 0,
        }
    }

    /// Compare complete raw tags so even an unknown value has stable
    /// equality, ordering and hashing when used as a type interning key.
    fn key(self) -> (u8, u8) {
        (self.dimension.0, self.sample.0)
    }
}
impl Eq for GpuSampledType {}
impl Ord for GpuSampledType {
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        self.key().cmp(&other.key())
    }
}
impl PartialOrd for GpuSampledType {
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl core::hash::Hash for GpuSampledType {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        core::hash::Hash::hash(&self.key(), state);
    }
}

impl Default for GpuTextureView {
    /// Identity mapping of the base level.
    fn default() -> Self {
        Self::level(0)
    }
}
impl GpuTextureView {
    /// Preserve each component, including the default alpha of one.
    pub const IDENTITY: [GpuSwizzle; 4] = [GpuSwizzle::R, GpuSwizzle::G, GpuSwizzle::B, GpuSwizzle::A];

    /// Select a single level and expose it as relative level zero.
    pub const fn level(mip: u32) -> Self {
        Self {
            base_mip: mip,
            mip_count: 1,
            swizzle: Self::IDENTITY,
        }
    }

    /// Check a nonempty interval without forming a wrapping end.
    pub fn validate(self, desc: GpuTextureDesc) -> Result<(), NcStatus> {
        if self.swizzle.iter().any(|c| c.0 > GpuSwizzle::One.0) {
            return Err(neocogi_com_sdk::NC_E_INVALID_TAG);
        }
        if self.mip_count == 0 {
            return Err(NC_E_INVALID_ARG);
        }
        if self.base_mip >= desc.mip_count || self.mip_count > desc.mip_count - self.base_mip {
            return Err(neocogi_com_sdk::NC_E_OUT_OF_RANGE);
        }
        Ok(())
    }
}
impl GpuTextureDesc {
    /// Expose the full chain in its original order.
    pub fn view(self) -> GpuTextureView {
        GpuTextureView {
            mip_count: self.mip_count,
            ..Default::default()
        }
    }

    /// One level of 2D sampled pixels. The driver validates dimensions and format at creation.
    pub fn sampled_2d(size: Size, format: GpuTextureFormat, update: GpuBufferUpdate) -> Self {
        Self {
            dimension: GpuTextureDimension::D2,
            width: size.width.max(0) as u32,
            height: size.height.max(0) as u32,
            depth_or_layers: 1,
            mip_count: 1,
            format,
            usage: GpuTextureUsage::SAMPLED,
            update,
        }
    }
    /// Convert an already admitted level-zero extent to the renderer's size type.
    pub fn size(self) -> Size {
        Size {
            width: self.width as i32,
            height: self.height as i32,
        }
    }
}

impl GpuImageLayout {
    /// Adjacent rows and slices with no leading or trailing padding.
    pub fn tightly_packed(row_bytes: u64, rows: u32) -> Result<Self, NcStatus> {
        let slice_bytes = row_bytes.checked_mul(u64::from(rows)).ok_or(neocogi_com_sdk::NC_E_OUT_OF_RANGE)?;
        Ok(Self { offset: 0, row_bytes, slice_bytes })
    }
}

impl Default for RenderGroupLimits {
    /// Finite domain defaults; related widgets sharing a factory share these quotas.
    fn default() -> Self {
        Self {
            resources: 1024,
            live_bytes: 256 * 1024 * 1024,
            pending_bytes: 8 * 1024 * 1024,
            frame_draws: 16_384,
            frame_indices: 64 * 1024 * 1024,
            live_views: 256,
            stack_depth: 64,
            query_count: 0,
            feedback_bytes: 0,
            transfer_bytes: 0,
        }
    }
}

impl RenderGroupPermissions {
    /// Deny every optional operation; callers explicitly enable the operations they delegate.
    pub const fn none() -> Self {
        Self {
            clear_color: false,
            clear_depth: false,
            write_color: false,
            write_depth: false,
            read_depth: false,
            write_resources: false,
            import_images: false,
            initialize_depth: false,
            read_stencil: false,
            write_stencil: false,
            clear_stencil: false,
            color_slots: 0,
            allow_queries: false,
            allow_feedback: false,
            allow_transfers: false,
        }
    }
}

impl Default for RenderGroupPermissions {
    /// Ordinary programmable framebuffer drawing, including regional depth initialization.
    /// Image import is an independent permission and is denied unless explicitly requested.
    fn default() -> Self {
        Self {
            clear_color: true,
            clear_depth: true,
            write_color: true,
            write_depth: true,
            read_depth: true,
            write_resources: true,
            import_images: false,
            initialize_depth: true,
            color_slots: 1,
            ..Self::none()
        }
    }
}

impl Default for GpuBlendState {
    /// Write every component of output zero without blending.
    fn default() -> Self {
        Self {
            color_outputs: 1,
            color_write: 15,
            constant: [0.0; 4],
            blend: neocogi_com_sdk::ComOption::None,
        }
    }
}

impl GpuBlendState {
    /// Write every component of output zero using independent equations.
    pub fn equations(color: GpuBlendEquation, alpha: GpuBlendEquation) -> Self {
        Self {
            blend: neocogi_com_sdk::ComOption::Some(GpuBlendComponents { color, alpha }),
            ..Self::default()
        }
    }

    /// No routed color outputs, for example in a depth-only pass.
    pub fn no_color() -> Self {
        Self {
            color_outputs: 0,
            color_write: 0,
            ..Self::default()
        }
    }
}

impl Default for GpuPrimitiveState {
    /// Ordinary independent triangles with every index interpreted as a vertex.
    fn default() -> Self {
        Self {
            topology: GpuPrimitiveTopology::Triangles,
            restart: false,
        }
    }
}

impl Default for GpuStencilFace {
    /// Always pass and keep every bit. Both masks select the full byte.
    fn default() -> Self {
        Self {
            compare: GpuCompare::Always,
            reference: 0,
            read_mask: 255,
            write_mask: 255,
            fail: GpuStencilOp::Keep,
            depth_fail: GpuStencilOp::Keep,
            pass: GpuStencilOp::Keep,
        }
    }
}

impl Default for GpuStencilState {
    /// Use identical inert tests on both sides.
    fn default() -> Self {
        Self {
            front: Default::default(),
            back: Default::default(),
        }
    }
}

impl Default for GpuDepthState {
    /// Identity viewport mapping with no offset, tests or writes.
    fn default() -> Self {
        Self {
            write: false,
            compare: GpuCompare::Always,
            near: 0.,
            far: 1.,
            bias: neocogi_com_sdk::ComOption::None,
        }
    }
}

impl Default for GpuRasterizationState {
    /// Keep both orientations, draw unit-width lines and leave dithering off.
    fn default() -> Self {
        Self {
            cull: GpuCullMode::None,
            front_face: GpuFrontFace::Ccw,
            line_width: 1.,
            dither: false,
            discard: false,
        }
    }
}

impl Default for GpuMultisampleState {
    /// Leave the rasterizer's sample mask unchanged.
    fn default() -> Self {
        Self {
            alpha_to_coverage: false,
            coverage: neocogi_com_sdk::ComOption::None,
        }
    }
}

impl Default for GpuPipelineInfo {
    /// A procedural triangle pipeline with no declared inputs and no depth effects.
    fn default() -> Self {
        Self {
            primitive: GpuPrimitiveState::default(),
            blend: GpuBlendState::default(),
            depth: GpuDepthState::default(),
            stencil: neocogi_com_sdk::ComOption::None,
            rasterization: GpuRasterizationState::default(),
            multisample: GpuMultisampleState::default(),
            feedback: neocogi_com_sdk::ComOption::None,
            vertex_buffer_count: 0,
            attribute_count: 0,
            binding_count: 0,
        }
    }
}

impl Default for GpuSamplerDesc {
    /// Pixel-preserving nearest sampling, clamped to the texture's edges.
    fn default() -> Self {
        Self {
            min_filter: GpuFilter::Nearest,
            mag_filter: GpuFilter::Nearest,
            address_u: GpuAddressMode::Clamp,
            address_v: GpuAddressMode::Clamp,
            address_w: GpuAddressMode::Clamp,
            mipmap_filter: GpuMipmapFilter::None,
            min_lod: -1000.,
            max_lod: 1000.,
            compare: neocogi_com_sdk::ComOption::None,
        }
    }
}

impl Default for Size {
    /// Returns zero width and height for caller-owned output initialization.
    fn default() -> Self {
        Self { width: 0, height: 0 }
    }
}

impl Default for Rect {
    /// Returns an empty rectangle at the coordinate-system origin.
    fn default() -> Self {
        Self { x: 0, y: 0, width: 0, height: 0 }
    }
}

impl Default for Color {
    /// Returns transparent black.
    fn default() -> Self {
        Self { r: 0, g: 0, b: 0, a: 0 }
    }
}

/// Constructs one renderer-neutral RGBA color.
pub const fn color(r: u8, g: u8, b: u8, a: u8) -> Color {
    // Keeping channel construction here prevents callers from depending on a
    // renderer backend's private packed-color representation.
    Color { r, g, b, a }
}

/// Returns the exact RGBA storage required by positive image dimensions.
pub fn rgba_bytes(size: Size) -> Result<usize, NcStatus> {
    crate::render::checked_rgba_len(size.width, size.height).map_err(|_| NC_E_INVALID_ARG)
}

impl TextureRegion {
    /// Complete image region used by ordinary texture drawing.
    pub const FULL: Self = Self { u0: 0.0, v0: 0.0, u1: 1.0, v1: 1.0 };

    /// Rejects nonfinite, reversed, and out-of-image coordinates.
    pub fn validate(self) -> Result<(), NcStatus> {
        // Validate all components before ordering so NaN never reaches a
        // comparison whose false result could be mistaken for a valid range.
        if [self.u0, self.v0, self.u1, self.v1]
            .iter()
            .all(|value| value.is_finite() && (0.0..=1.0).contains(value))
            && self.u0 <= self.u1
            && self.v0 <= self.v1
        {
            Ok(())
        } else {
            Err(NC_E_INVALID_ARG)
        }
    }
}

impl GpuAttachmentDesc {
    /// A single-sample color target whose stored version can be sampled.
    pub fn color(size: Size) -> Self {
        Self {
            texture: GpuTextureDesc {
                usage: GpuTextureUsage::RENDER_ATTACHMENT | GpuTextureUsage::SAMPLED,
                ..GpuTextureDesc::sampled_2d(size, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Device)
            },
            samples: 1,
        }
    }
}
impl GpuPassInfo {
    /// Clear the window color and depth, draw the stream, present color and
    /// discard depth. Neither aspect relies on previous window contents.
    pub fn window(size: Size, invocation: u64, block_count: u32, clear: [f32; 4]) -> Self {
        Self {
            depth: neocogi_com_sdk::ComOption::Some(GpuDepthOps {
                load: GpuLoad::Clear,
                store: GpuStore::Discard,
                clear: 1.,
            }),
            ..Self::color(size, invocation, block_count, clear)
        }
    }
    /// Clear color zero, execute an ordered stream and keep the result.
    pub fn color(size: Size, invocation: u64, block_count: u32, clear: [f32; 4]) -> Self {
        let mut colors = [neocogi_com_sdk::ComOption::None; 4];
        colors[0] = neocogi_com_sdk::ComOption::Some(GpuColorOps {
            load: GpuLoad::Clear,
            store: GpuStore::Store,
            clear: GpuClearColor::Float(clear),
        });
        Self {
            size,
            invocation,
            block_count,
            colors,
            depth: neocogi_com_sdk::ComOption::None,
            stencil: neocogi_com_sdk::ComOption::None,
        }
    }
}
