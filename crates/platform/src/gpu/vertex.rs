//! Resolve shader inputs once at pipeline creation. The resulting physical
//! layout is immutable. Geometry only proves a count of complete records.
use super::abi::*;
use crate::render::shader::{IoLocation, IoShape};
use neocogi_com_sdk::{NcStatus, NC_E_INVALID_ARG, NC_E_INVALID_TAG};

/// Maximum logical record length. Extended providers can pack wide records
/// down to just the fields consumed by the shader.
pub(crate) const MAX_STRIDE: u32 = if cfg!(feature = "extended-rendering") { 2048 } else { 252 };

/// Native four-byte aligned formats shared by all driver families.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    /// One float.
    Float32,
    /// Two floats.
    Float32x2,
    /// Three floats.
    Float32x3,
    /// Four floats.
    Float32x4,
    /// One unsigned word.
    Uint32,
    /// Two unsigned words.
    Uint32x2,
    /// Three unsigned words.
    Uint32x3,
    /// Four unsigned words.
    Uint32x4,
    /// One signed word.
    Sint32,
    /// Two signed words.
    Sint32x2,
    /// Three signed words.
    Sint32x3,
    /// Four signed words.
    Sint32x4,
    /// Four unsigned bytes mapped to the unit interval.
    Unorm8x4,
}

impl Format {
    /// Canonical thirty-two-bit interpretation of a reflected input.
    fn words(shape: IoShape) -> Result<Self, NcStatus> {
        match (shape.kind, shape.components) {
            (ShaderScalar::Float32, 1) => Ok(Self::Float32),
            (ShaderScalar::Float32, 2) => Ok(Self::Float32x2),
            (ShaderScalar::Float32, 3) => Ok(Self::Float32x3),
            (ShaderScalar::Float32, 4) => Ok(Self::Float32x4),
            (ShaderScalar::Uint32, 1) => Ok(Self::Uint32),
            (ShaderScalar::Uint32, 2) => Ok(Self::Uint32x2),
            (ShaderScalar::Uint32, 3) => Ok(Self::Uint32x3),
            (ShaderScalar::Uint32, 4) => Ok(Self::Uint32x4),
            (ShaderScalar::Sint32, 1) => Ok(Self::Sint32),
            (ShaderScalar::Sint32, 2) => Ok(Self::Sint32x2),
            (ShaderScalar::Sint32, 3) => Ok(Self::Sint32x3),
            (ShaderScalar::Sint32, 4) => Ok(Self::Sint32x4),
            _ => Err(NC_E_INVALID_ARG),
        }
    }
}

/// Physical vertex location. All conversions have been accounted for.
#[derive(Clone, Copy)]
pub struct Attribute {
    /// Shader input number.
    pub location: u32,
    /// Backend binding number.
    pub slot: u32,
    /// Offset in the physical record.
    pub offset: u32,
    /// Exact physical interpretation.
    pub format: Format,
}

/// One checked logical field. A missing native format requires conversion.
pub(crate) struct Field {
    /// Source footprint before conversion.
    size: u32,
    /// Scalar family seen by the shader after conversion.
    kind: ShaderScalar,
    /// Portable direct fetch when record and shader widths agree.
    native: Option<Format>,
}

impl Field {
    /// Validate the format, conversion and component count together so
    /// capability queries and pipelines cannot disagree.
    pub(crate) fn new(format: GpuVertexFormat, components: u8, conversion: GpuVertexConversion) -> Result<Self, NcStatus> {
        use GpuVertexConversion as C;
        use GpuVertexFormat as F;
        let size = format.packed_stride(components)?;
        let kind = match conversion {
            C::Integer => match format {
                F::Uint8 | F::Uint16 | F::Uint32 => ShaderScalar::Uint32,
                F::Sint8 | F::Sint16 | F::Sint32 => ShaderScalar::Sint32,
                _ => return Err(NC_E_INVALID_ARG),
            },
            C::Normalized if matches!(format, F::Float32 | F::Float16 | F::Fixed16x16) => return Err(NC_E_INVALID_ARG),
            C::Normalized | C::Float => ShaderScalar::Float32,
            _ => return Err(NC_E_INVALID_TAG),
        };
        let native = match (format, conversion) {
            (F::Uint8, C::Normalized) if components == 4 => Some(Format::Unorm8x4),
            (F::Float32, C::Float) | (F::Uint32 | F::Sint32, C::Integer) => Some(Format::words(IoShape { kind, components })?),
            _ => None,
        };
        Ok(Self { size, kind, native })
    }

    /// Matching width and aligned offsets are assumed by format queries.
    pub(crate) fn support(&self) -> GpuSupport {
        if self.native.is_some() {
            GpuSupport::Native
        } else if cfg!(feature = "extended-rendering") {
            GpuSupport::Emulated
        } else {
            GpuSupport::Unsupported
        }
    }
}

/// Immutable pipeline fetch rules. Compact builds keep just the direct layouts.
#[cfg_attr(feature = "extended-rendering", derive(Clone))]
pub(crate) struct Input {
    /// Shader-facing records in the same order as the logical declarations.
    pub(crate) layouts: Vec<GpuVertexBufferLayout>,
    /// Driver-visible locations only.
    pub(crate) attributes: Vec<Attribute>,
    /// Original byte offsets and scalar encodings for converted records.
    #[cfg(feature = "extended-rendering")]
    pub(crate) sources: Vec<GpuVertexAttribute>,
    /// Logical strides and divisors, independent of any physical repacking.
    #[cfg(feature = "extended-rendering")]
    pub(crate) logical: Vec<GpuVertexBufferLayout>,
    /// One bit per logical slot requiring dense converted words.
    #[cfg(feature = "extended-rendering")]
    pub(crate) packed: u32,
}

impl Input {
    /// A private physical stream used for constants has no caller binding.
    pub(crate) fn bindings(&self) -> &[GpuVertexBufferLayout] {
        #[cfg(feature = "extended-rendering")]
        return &self.logical;
        #[cfg(not(feature = "extended-rendering"))]
        &self.layouts
    }

    /// Reject duplicate slots, missing locations and field overflows before
    /// lowering. No shader or buffer owner is retained by a conversion rule.
    pub(crate) fn new(
        layouts: Vec<GpuVertexBufferLayout>,
        sources: Vec<GpuVertexAttribute>,
        inputs: &[IoLocation],
        limits: &GpuLimits,
    ) -> Result<Self, NcStatus> {
        if sources.len() != inputs.len() {
            return Err(NC_E_INVALID_ARG);
        }
        let mut slots = 0u32;
        let mut packed = 0u32;
        for layout in &layouts {
            if layout.slot >= limits.streams
                || layout.stride == 0
                || layout.stride > limits.max_stride
                || matches!(layout.step, GpuStepMode::Instance { divisor: 0 })
                || slots & (1 << layout.slot) != 0
            {
                return Err(NC_E_INVALID_ARG);
            }
            slots |= 1 << layout.slot;
            if !layout.stride.is_multiple_of(4) || layout.stride > 252 {
                packed |= 1 << layout.slot;
            }
            if !cfg!(feature = "extended-rendering") && matches!(layout.step, GpuStepMode::Instance { divisor: 2.. }) {
                return Err(RENDER_E_UNSUPPORTED);
            }
        }
        let mut attributes = Vec::with_capacity(sources.len());
        let mut locations = 0u32;
        let mut used = 0u32;
        for attr in &sources {
            if attr.location >= limits.attributes || locations & (1 << attr.location) != 0 {
                return Err(NC_E_INVALID_ARG);
            }
            locations |= 1 << attr.location;
            let shape = inputs.iter().find(|input| input.location == attr.location).ok_or(NC_E_INVALID_ARG)?.shape;
            let GpuVertexSource::Stream {
                slot,
                offset,
                format,
                components,
                conversion,
            } = attr.source
            else {
                if !cfg!(feature = "extended-rendering") {
                    return Err(RENDER_E_UNSUPPORTED);
                }
                match (attr.source, shape.kind) {
                    (GpuVertexSource::ConstantFloat(_), ShaderScalar::Float32)
                    | (GpuVertexSource::ConstantUint(_), ShaderScalar::Uint32)
                    | (GpuVertexSource::ConstantSint(_), ShaderScalar::Sint32) => continue,
                    _ => return Err(NC_E_INVALID_ARG),
                }
            };
            let layout = layouts.iter().find(|v| v.slot == slot).ok_or(NC_E_INVALID_ARG)?;
            used |= 1 << slot;
            let field = Field::new(format, components, conversion)?;
            if offset.checked_add(field.size).is_none_or(|end| end > layout.stride) || field.kind != shape.kind {
                return Err(NC_E_INVALID_ARG);
            }
            let format = if let Some(native) = field.native.filter(|_| components == shape.components && offset.is_multiple_of(4)) {
                native
            } else {
                packed |= 1 << slot;
                Format::words(shape)?
            };
            attributes.push(Attribute {
                location: attr.location,
                slot,
                offset,
                format,
            });
        }
        if slots != used {
            return Err(NC_E_INVALID_ARG);
        }
        #[cfg(not(feature = "extended-rendering"))]
        if packed != 0 {
            return Err(RENDER_E_UNSUPPORTED);
        }
        #[cfg(not(feature = "extended-rendering"))]
        return Ok(Self { layouts, attributes });
        #[cfg(feature = "extended-rendering")]
        Self::lower(layouts, sources, inputs, attributes, packed, limits.streams)
    }
}

/// The shared byte-span check is independent of the provider's ability to
/// repair unaligned data. Compact builds can only issue direct bindings.
pub(crate) fn validate_span(span: GpuVertexStreamInfo, buffer: GpuBufferDesc) -> Result<(), NcStatus> {
    if !cfg!(feature = "extended-rendering") && (!span.offset.is_multiple_of(4) || !span.stride.is_multiple_of(4)) {
        return Err(NC_E_INVALID_ARG);
    }
    span.checked_end(buffer, MAX_STRIDE).map(|_| ())
}

/// ES has native divisors and disabled generic attributes. Vulkan core and
/// wgpu instead see ordinary per-instance records.
pub(crate) const DIRECT_INSTANCE: bool = cfg!(any(feature = "glow", feature = "webgl"));

#[cfg(feature = "extended-rendering")]
impl Input {
    /// Rewrite each affected slot as a dense record in shader component order.
    /// Other slots keep their original offset, stride and typed native formats.
    fn lower(
        logical: Vec<GpuVertexBufferLayout>,
        sources: Vec<GpuVertexAttribute>,
        inputs: &[IoLocation],
        mut attributes: Vec<Attribute>,
        packed: u32,
        streams: u32,
    ) -> Result<Self, NcStatus> {
        let mut layouts = logical.clone();
        let shape = |location| inputs.iter().find(|i| i.location == location).unwrap().shape;
        for layout in &mut layouts {
            if !DIRECT_INSTANCE && matches!(layout.step, GpuStepMode::Instance { .. }) {
                layout.step = GpuStepMode::Instance { divisor: 1 };
            }
            if packed & (1 << layout.slot) == 0 {
                continue;
            }
            layout.stride = 0;
            for attr in attributes.iter_mut().filter(|a| a.slot == layout.slot) {
                let shape = shape(attr.location);
                attr.offset = layout.stride;
                attr.format = Format::words(shape)?;
                layout.stride += 4 * u32::from(shape.components);
            }
            // Sixteen full vec4s in one converted record exceed WebGL's
            // 255-byte stride. Do not issue an illegal pointer call.
            if cfg!(feature = "webgl") && layout.stride > 255 {
                return Err(RENDER_E_UNSUPPORTED);
            }
        }
        if !DIRECT_INSTANCE && attributes.len() != sources.len() {
            let slot = (0..streams).find(|s| !logical.iter().any(|l| l.slot == *s)).ok_or(RENDER_E_UNSUPPORTED)?;
            let mut stride = 0;
            for attr in &sources {
                if !matches!(attr.source, GpuVertexSource::Stream { .. }) {
                    let shape = shape(attr.location);
                    attributes.push(Attribute {
                        slot,
                        location: attr.location,
                        offset: stride,
                        format: Format::words(shape)?,
                    });
                    stride += 4 * u32::from(shape.components);
                }
            }
            layouts.push(GpuVertexBufferLayout {
                slot,
                stride,
                step: GpuStepMode::Instance { divisor: 1 },
            });
        }
        Ok(Self {
            logical,
            layouts,
            sources,
            attributes,
            packed,
        })
    }
}

/// Decode one component of a validated source into a canonical shader word.
/// Packed integers have independent sign bits and normalization denominators.
#[cfg(feature = "extended-rendering")]
fn component(bytes: &[u8], format: GpuVertexFormat, conversion: GpuVertexConversion, lane: usize) -> u32 {
    use GpuVertexFormat as F;
    let halfword = || u16::from_le_bytes(bytes[2 * lane..2 * lane + 2].try_into().unwrap());
    let word = |i| u32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap());
    let (raw, width, signed) = match format {
        F::Float32 => return word(lane),
        F::Float16 => return half::f16::from_bits(halfword()).to_f32().to_bits(),
        F::Fixed16x16 => return ((word(lane) as i32 as f32) / 65536.0).to_bits(),
        F::Sint8 | F::Uint8 => (u32::from(bytes[lane]), 8, format == F::Sint8),
        F::Sint16 | F::Uint16 => (u32::from(halfword()), 16, format == F::Sint16),
        F::Sint32 | F::Uint32 => (word(lane), 32, format == F::Sint32),
        F::Sint2101010Rev | F::Uint2101010Rev => {
            let width = if lane == 3 { 2 } else { 10 };
            ((word(0) >> (10 * lane)) & ((1 << width) - 1), width, format == F::Sint2101010Rev)
        }
        _ => unreachable!("validated field"),
    };
    let value = if signed {
        ((raw << (32 - width)) as i32 >> (32 - width)) as i64
    } else {
        i64::from(raw)
    };
    match conversion {
        GpuVertexConversion::Integer => value as u32,
        GpuVertexConversion::Float => (value as f32).to_bits(),
        GpuVertexConversion::Normalized => {
            let max = (1i64 << (width - u32::from(signed))) - 1;
            ((value as f64 / max as f64).max(-1.0) as f32).to_bits()
        }
        _ => unreachable!("validated conversion"),
    }
}

#[cfg(feature = "extended-rendering")]
impl Input {
    /// Write one record into zero-initialized dense storage. Compute the
    /// source/target correspondence once per field outside the record loop.
    pub(crate) fn convert(&self, layout: GpuVertexBufferLayout, src: &[u8], stride: usize, divisor: usize, first: usize, dest: &mut [u8]) {
        for attr in self.attributes.iter().filter(|a| a.slot == layout.slot) {
            let source = self.sources.iter().find(|s| s.location == attr.location).unwrap().source;
            let (width, one) = match attr.format {
                Format::Float32 => (1, 1f32.to_bits()),
                Format::Float32x2 => (2, 1f32.to_bits()),
                Format::Float32x3 => (3, 1f32.to_bits()),
                Format::Float32x4 => (4, 1f32.to_bits()),
                Format::Uint32 | Format::Sint32 => (1, 1),
                Format::Uint32x2 | Format::Sint32x2 => (2, 1),
                Format::Uint32x3 | Format::Sint32x3 => (3, 1),
                Format::Uint32x4 | Format::Sint32x4 => (4, 1),
                Format::Unorm8x4 => unreachable!("converted records always contain words"),
            };
            for (i, record) in dest.chunks_exact_mut(layout.stride as usize).enumerate() {
                let start = (first + i) / divisor * stride;
                for lane in 0..width {
                    let value = match source {
                        GpuVertexSource::Stream {
                            offset, format, components, conversion, ..
                        } if lane < components as usize => component(&src[start + offset as usize..], format, conversion, lane),
                        GpuVertexSource::Stream { .. } => {
                            if lane == 3 {
                                one
                            } else {
                                0
                            }
                        }
                        GpuVertexSource::ConstantFloat(v) => v[lane].to_bits(),
                        GpuVertexSource::ConstantUint(v) => v[lane],
                        GpuVertexSource::ConstantSint(v) => v[lane] as u32,
                    };
                    let dst = attr.offset as usize + lane * 4;
                    record[dst..dst + 4].copy_from_slice(&value.to_le_bytes());
                }
            }
        }
    }
}

#[cfg(all(test, feature = "extended-rendering"))]
mod tests {
    use super::*;
    use GpuVertexConversion as C;
    use GpuVertexFormat as F;

    /// All channel widths, including the high two bits and most negative
    /// normalized value, must use the denominator of their own signedness.
    #[test]
    fn packed_fields_preserve_order_sign_and_scale() {
        let bytes = (0x200u32 | (0x1ff << 10) | (0x3ff << 20) | (2 << 30)).to_le_bytes();
        let fetch = |format, conversion| [0, 1, 2, 3].map(|lane| f32::from_bits(component(&bytes, format, conversion, lane)));
        assert_eq!(fetch(F::Sint2101010Rev, C::Float), [-512., 511., -1., -2.]);
        assert_eq!(fetch(F::Sint2101010Rev, C::Normalized), [-1., 1., -1. / 511., -1.]);
        assert_eq!(fetch(F::Uint2101010Rev, C::Normalized), [512. / 1023., 511. / 1023., 1., 2. / 3.]);
        for top in 0..=3u32 {
            let b = (top << 30).to_le_bytes();
            assert_eq!(
                f32::from_bits(component(&b, F::Sint2101010Rev, C::Normalized, 3)),
                [0., 1., -1., -1.][top as usize]
            );
        }
    }

    /// Float copies retain their bits. Integers widen before conversion, and
    /// binary16 subnormals and signed fixed point use their actual scale.
    #[test]
    fn every_unpacked_source_has_an_exact_word_interpretation() {
        for (format, bits, width) in [(F::Sint8, 0x80u32, 8), (F::Sint16, 0x8000, 16), (F::Sint32, 0x8000_0000, 32)] {
            let fetch = |b: u32, c| component(&b.to_le_bytes(), format, c, 0);
            assert_eq!(fetch(bits, C::Integer), (-1i32 << (width - 1)) as u32);
            assert_eq!(fetch(bits, C::Normalized), (-1f32).to_bits());
            assert_eq!(fetch(bits - 1, C::Normalized), 1f32.to_bits());
            assert_eq!(fetch(u32::MAX, C::Float), (-1f32).to_bits());
        }
        for (format, max) in [(F::Uint8, 255u32), (F::Uint16, 65535), (F::Uint32, u32::MAX)] {
            assert_eq!(component(&max.to_le_bytes(), format, C::Integer, 0), max);
            assert_eq!(component(&max.to_le_bytes(), format, C::Normalized, 0), 1f32.to_bits());
            assert_eq!(component(&max.to_le_bytes(), format, C::Float, 0), (max as f32).to_bits());
        }
        assert_eq!(component(&(-98304i32).to_le_bytes(), F::Fixed16x16, C::Float, 0), (-1.5f32).to_bits());
        assert_eq!(component(&1u16.to_le_bytes(), F::Float16, C::Float, 0), 2f32.powi(-24).to_bits());
        assert_eq!(component(&0x8000u16.to_le_bytes(), F::Float16, C::Float, 0), (-0f32).to_bits());
        let nan = 0xffc02345u32;
        assert_eq!(component(&nan.to_le_bytes(), F::Float32, C::Float, 0), nan);
    }
}
