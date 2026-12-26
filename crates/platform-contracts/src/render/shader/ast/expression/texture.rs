//! Shared classification for source admission, selected program
//! validation, derivative analysis, reflection and native writers.
use super::*;

/// Closed operation after decoding an open shader opcode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextureOp {
    /// Sample at an implicit fragment level.
    Sample,
    /// Sample at an explicit floating-point level.
    SampleLevel,
    /// Bias the implicit level in uniform fragment control.
    SampleBias,
    /// Choose a level using explicit spatial gradients.
    SampleGrad,
    /// Fetch one complete texel at integer coordinates.
    Load,
    /// Implicit sample with a constant spatial texel offset.
    SampleOffset,
    /// Biased implicit sample with a constant spatial texel offset.
    SampleBiasOffset,
    /// Explicit LOD sample with a constant spatial texel offset.
    SampleLevelOffset,
    /// Explicit gradient sample with a constant spatial texel offset.
    SampleGradOffset,
    /// Integer texel read with a constant spatial texel offset.
    LoadOffset,
    /// Query the spatial extent of a selected level.
    Dimensions,
}

impl TextureOp {
    /// Decode texture operations without accepting unknown tags.
    pub fn from_tag(op: ProgramBuiltin) -> Option<Self> {
        Some(match op {
            ProgramBuiltin::Sample => Self::Sample,
            ProgramBuiltin::SampleLevel => Self::SampleLevel,
            ProgramBuiltin::SampleBias => Self::SampleBias,
            ProgramBuiltin::SampleGrad => Self::SampleGrad,
            ProgramBuiltin::Load => Self::Load,
            ProgramBuiltin::SampleOffset => Self::SampleOffset,
            ProgramBuiltin::SampleBiasOffset => Self::SampleBiasOffset,
            ProgramBuiltin::SampleLevelOffset => Self::SampleLevelOffset,
            ProgramBuiltin::SampleGradOffset => Self::SampleGradOffset,
            ProgramBuiltin::LoadOffset => Self::LoadOffset,
            ProgramBuiltin::Dimensions => Self::Dimensions,
            _ => return None,
        })
    }

    /// Encode the checked operation for the V2 program.
    pub fn tag(self) -> ProgramBuiltin {
        match self {
            Self::Sample => ProgramBuiltin::Sample,
            Self::SampleLevel => ProgramBuiltin::SampleLevel,
            Self::SampleBias => ProgramBuiltin::SampleBias,
            Self::SampleGrad => ProgramBuiltin::SampleGrad,
            Self::Load => ProgramBuiltin::Load,
            Self::SampleOffset => ProgramBuiltin::SampleOffset,
            Self::SampleBiasOffset => ProgramBuiltin::SampleBiasOffset,
            Self::SampleLevelOffset => ProgramBuiltin::SampleLevelOffset,
            Self::SampleGradOffset => ProgramBuiltin::SampleGradOffset,
            Self::LoadOffset => ProgramBuiltin::LoadOffset,
            Self::Dimensions => ProgramBuiltin::Dimensions,
        }
    }

    /// Offset operands follow the ordinary signature. Their final position
    /// also keeps the folded constant out of any earlier operand's spills.
    pub fn without_offset(self) -> Option<Self> {
        Some(match self {
            Self::SampleOffset => Self::Sample,
            Self::SampleBiasOffset => Self::SampleBias,
            Self::SampleLevelOffset => Self::SampleLevel,
            Self::SampleGradOffset => Self::SampleGrad,
            Self::LoadOffset => Self::Load,
            _ => return None,
        })
    }

    /// Largest admitted negative distance in units of texels.
    pub const MIN_OFFSET: i32 = -8;
    /// Largest admitted positive distance in units of texels.
    pub const MAX_OFFSET: i32 = 7;

    /// Only canonical literal components cross the writer boundary.
    /// A constant-looking variable or constructor containing a dynamic
    /// expression cannot be emitted as a native constant offset.
    fn valid_offset(t: &ProgramTables, id: ExprId, width: u8) -> bool {
        let ProgramExprKind::Construct(span) = t.expression(id).kind else {
            return false;
        };
        let args = t.arguments(span);
        t.result(id) == lanes(S::Sint, width)
            && args.len() == usize::from(width)
            && args.iter().all(|&component| {
                matches!(
                    t.expression(component).kind,
                    ProgramExprKind::Literal(ProgramLiteral::Sint(Self::MIN_OFFSET..=Self::MAX_OFFSET))
                )
            })
    }

    /// Hardware derivatives are required only for implicit level selection.
    pub fn implicit(self) -> bool {
        matches!(self, Self::Sample | Self::SampleBias | Self::SampleOffset | Self::SampleBiasOffset)
    }

    /// Validate the complete operand span. Writers see only well-typed
    /// instructions even when the tables came from another compiler.
    pub(super) fn result(self, t: &ProgramTables, ids: &[ExprId], extended: bool) -> Option<T> {
        let (&first, args) = ids.split_first()?;
        use crate::render::abi::{GpuSampleType, GpuTextureDimension as D};
        let T::Texture { sampled, .. } = t.result(first) else { return None };
        if !sampled.valid_shader_type(extended) {
            return None;
        }
        let scalar = match sampled.sample {
            GpuSampleType::Float => S::Float,
            GpuSampleType::Sint => S::Sint,
            GpuSampleType::Uint => S::Uint,
            _ => return None,
        };
        let cube = sampled.dimension == D::Cube;
        let extent = sampled.extent_width();
        // The cube direction has three derivatives. An array layer has none.
        let spatial = if matches!(sampled.dimension, D::D3 | D::Cube) { 3 } else { 2 };
        let (op, args) = if let Some(op) = self.without_offset() {
            let (&offset, rest) = args.split_last()?;
            if !extended || cube || !Self::valid_offset(t, offset, spatial) {
                return None;
            }
            (op, rest)
        } else {
            (self, args)
        };
        let uv = lanes(S::Float, if cube { 3 } else { extent });
        let valid = match (op, args) {
            (Self::Sample, &[xy]) => t.result(xy) == uv,
            (Self::SampleLevel, &[xy, level]) => t.result(xy) == uv && if extended { t.result(level) == T::Scalar(S::Float) } else { zero(t, level) },
            (Self::SampleBias, &[xy, bias]) => extended && t.result(xy) == uv && t.result(bias) == T::Scalar(S::Float),
            (Self::SampleGrad, &[xy, dx, dy]) => extended && t.result(xy) == uv && [dx, dy].iter().all(|&id| t.result(id) == lanes(S::Float, spatial)),
            (Self::Load | Self::Dimensions, _) => {
                let load = op == Self::Load;
                let required = usize::from(load);
                (args.len() == required || (extended && args.len() == required + 1 && matches!(t.result(args[required]), T::Scalar(S::Sint | S::Uint))))
                    && (!load || !cube && matches!(t.result(args[0]), T::Vector { scalar: S::Sint | S::Uint, lanes } if lanes == extent))
            }
            _ => false,
        };
        valid.then_some(if self == Self::Dimensions { lanes(S::Uint, extent) } else { lanes(scalar, 4) })
    }
}
