//! Shared classification for source admission, selected program
//! validation, derivative analysis, reflection and native writers.
use super::*;

/// Level selection is independent of projection, depth comparison and
/// constant offsets. Only the first two modes require implicit derivatives.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextureLod {
    /// Implicit fragment derivatives.
    Implicit,
    /// An explicit bias added to the implicit level.
    Bias,
    /// Explicit floating-point level.
    Level,
    /// Two gradients supplied in projected spatial coordinates.
    Grad,
}

/// Closed operation after decoding an open shader opcode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextureOp {
    /// A filtered or nearest sample, including shadow comparisons.
    Sample {
        /// How the sampler chooses its level.
        lod: TextureLod,
        /// Divide spatial coordinates and any comparison reference by Q.
        projected: bool,
        /// A scalar depth reference follows the coordinates.
        comparison: bool,
        /// The last argument is a constant spatial offset.
        offset: bool,
    },
    /// Fetch one complete texel at integer coordinates.
    Load,
    /// Shift an exact read after proving the resulting coordinate valid.
    LoadOffset,
    /// Query the spatial extent of a selected level.
    Dimensions,
}

/// Keep decoding and encoding inverses for every legal combination.
/// The compiler checks the reverse direction for exhaustiveness.
macro_rules! texture_samples {
    ($( $op:ident => ($level:ident, $projected:literal, $comparison:literal, $offset:literal), )*) => {
        impl TextureOp {
            /// Reject unknown shader opcodes.
            pub fn from_tag(op: ProgramBuiltin) -> Option<Self> {
                Some(match op {
                    ProgramBuiltin::Load => Self::Load,
                    ProgramBuiltin::LoadOffset => Self::LoadOffset,
                    ProgramBuiltin::Dimensions => Self::Dimensions,
                    $( ProgramBuiltin::$op => Self::Sample {
                        lod: TextureLod::$level, projected: $projected, comparison: $comparison, offset: $offset,
                    }, )*
                    _ => return None,
                })
            }

            /// Encode the checked operation for the V2 program.
            pub fn tag(self) -> ProgramBuiltin {
                match self {
                    Self::Load => ProgramBuiltin::Load,
                    Self::LoadOffset => ProgramBuiltin::LoadOffset,
                    Self::Dimensions => ProgramBuiltin::Dimensions,
                    $( Self::Sample {
                        lod: TextureLod::$level, projected: $projected, comparison: $comparison, offset: $offset,
                    } => ProgramBuiltin::$op, )*
                }
            }
        }
    };
}

texture_samples! {
    // Operation => (level selection, projected, depth comparison, offset)
    Sample => (Implicit, false, false, false),
    SampleLevel => (Level, false, false, false),
    SampleBias => (Bias, false, false, false),
    SampleGrad => (Grad, false, false, false),
    SampleOffset => (Implicit, false, false, true),
    SampleLevelOffset => (Level, false, false, true),
    SampleBiasOffset => (Bias, false, false, true),
    SampleGradOffset => (Grad, false, false, true),
    SampleProj => (Implicit, true, false, false),
    SampleProjLevel => (Level, true, false, false),
    SampleProjBias => (Bias, true, false, false),
    SampleProjGrad => (Grad, true, false, false),
    SampleProjOffset => (Implicit, true, false, true),
    SampleProjLevelOffset => (Level, true, false, true),
    SampleProjBiasOffset => (Bias, true, false, true),
    SampleProjGradOffset => (Grad, true, false, true),
    SampleCompare => (Implicit, false, true, false),
    SampleCompareLevel => (Level, false, true, false),
    SampleCompareBias => (Bias, false, true, false),
    SampleCompareGrad => (Grad, false, true, false),
    SampleCompareOffset => (Implicit, false, true, true),
    SampleCompareLevelOffset => (Level, false, true, true),
    SampleCompareBiasOffset => (Bias, false, true, true),
    SampleCompareGradOffset => (Grad, false, true, true),
    SampleCompareProj => (Implicit, true, true, false),
    SampleCompareProjLevel => (Level, true, true, false),
    SampleCompareProjBias => (Bias, true, true, false),
    SampleCompareProjGrad => (Grad, true, true, false),
    SampleCompareProjOffset => (Implicit, true, true, true),
    SampleCompareProjLevelOffset => (Level, true, true, true),
    SampleCompareProjBiasOffset => (Bias, true, true, true),
    SampleCompareProjGradOffset => (Grad, true, true, true),
}

impl TextureOp {
    /// Offset operands follow the ordinary signature. Their final position
    /// keeps the folded constant out of any earlier operand's spills.
    pub fn has_offset(self) -> bool {
        matches!(self, Self::Sample { offset: true, .. } | Self::LoadOffset)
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
        matches!(
            self,
            Self::Sample {
                lod: TextureLod::Implicit | TextureLod::Bias,
                ..
            }
        )
    }

    /// Validate the complete operand span. Writers see only well-typed
    /// instructions even when the tables came from another compiler.
    pub(super) fn result(self, t: &ProgramTables, ids: &[ExprId], extended: bool) -> Option<T> {
        use crate::render::abi::{GpuSampleType as C, GpuTextureDimension as D};
        let (&first, args) = ids.split_first()?;
        let T::Texture { sampled, .. } = t.result(first) else { return None };
        if !sampled.valid_shader_type(extended) {
            return None;
        }
        let result = match sampled.sample {
            C::Float => lanes(S::Float, 4),
            C::Sint => lanes(S::Sint, 4),
            C::Uint => lanes(S::Uint, 4),
            C::Depth | C::Shadow => T::Scalar(S::Float),
            _ => return None,
        };
        let shadow = sampled.sample == C::Shadow;
        let cube = sampled.dimension == D::Cube;
        let array = sampled.dimension == D::D2Array;
        let extent = sampled.extent_width();
        // The cube direction has three derivatives. An array layer has none.
        let spatial = if matches!(sampled.dimension, D::D3 | D::Cube) { 3 } else { 2 };
        let args = if self.has_offset() {
            let (&offset, rest) = args.split_last()?;
            if !extended || cube || !Self::valid_offset(t, offset, spatial) {
                return None;
            }
            rest
        } else {
            args
        };
        match self {
            Self::Load | Self::LoadOffset | Self::Dimensions => {
                let load = self != Self::Dimensions;
                let required = usize::from(load);
                let level_ok =
                    args.len() == required || (extended && args.len() == required + 1 && matches!(t.result(args[required]), T::Scalar(S::Sint | S::Uint)));
                if !level_ok {
                    return None;
                }
                if !load {
                    return Some(lanes(S::Uint, extent));
                }
                (!cube && !shadow && matches!(t.result(args[0]), T::Vector { scalar: S::Sint | S::Uint, lanes } if lanes == extent)).then_some(result)
            }
            Self::Sample { lod, projected, comparison, offset } => {
                if shadow != comparison || (projected && (!extended || cube || array)) {
                    return None;
                }
                // ES lacks array shadow bias, implicit offset and LOD
                // overloads. Cube shadows likewise have no explicit LOD.
                if shadow && ((lod == TextureLod::Level && cube) || (array && !matches!((lod, offset), (TextureLod::Implicit, false) | (TextureLod::Grad, _))))
                {
                    return None;
                }
                let (&position, rest) = args.split_first()?;
                let uv = t.result(position);
                if projected {
                    if uv != lanes(S::Float, spatial + 1) && !(spatial == 2 && uv == lanes(S::Float, 4)) {
                        return None;
                    }
                } else if uv != lanes(S::Float, if cube { 3 } else { extent }) {
                    return None;
                }
                let rest = if comparison {
                    let (&reference, rest) = rest.split_first()?;
                    if t.result(reference) != T::Scalar(S::Float) {
                        return None;
                    }
                    rest
                } else {
                    rest
                };
                let valid = match (lod, rest) {
                    (TextureLod::Implicit, []) => true,
                    (TextureLod::Level, &[level]) => {
                        if extended {
                            t.result(level) == T::Scalar(S::Float)
                        } else {
                            zero(t, level)
                        }
                    }
                    (TextureLod::Bias, &[bias]) => extended && t.result(bias) == T::Scalar(S::Float),
                    (TextureLod::Grad, [_, _]) => extended && rest.iter().all(|&id| t.result(id) == lanes(S::Float, spatial)),
                    _ => false,
                };
                valid.then_some(result)
            }
        }
    }
}
