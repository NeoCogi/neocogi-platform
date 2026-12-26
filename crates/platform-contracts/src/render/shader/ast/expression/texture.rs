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
            Self::Dimensions => ProgramBuiltin::Dimensions,
        }
    }

    /// Hardware derivatives are required only for implicit level selection.
    pub fn implicit(self) -> bool {
        matches!(self, Self::Sample | Self::SampleBias)
    }

    /// Validate the complete operand span. Writers see only well-typed
    /// instructions even when the tables came from another compiler.
    pub(super) fn result(self, t: &ProgramTables, ids: &[ExprId], extended: bool) -> Option<T> {
        let (&first, args) = ids.split_first()?;
        if !matches!(t.result(first), T::Texture { .. }) {
            return None;
        }
        let uv = lanes(S::Float, 2);
        let valid = match (self, args) {
            (Self::Sample, &[xy]) => t.result(xy) == uv,
            (Self::SampleLevel, &[xy, level]) => t.result(xy) == uv && if extended { t.result(level) == T::Scalar(S::Float) } else { zero(t, level) },
            (Self::SampleBias, &[xy, bias]) => extended && t.result(xy) == uv && t.result(bias) == T::Scalar(S::Float),
            (Self::SampleGrad, &[xy, dx, dy]) => extended && [xy, dx, dy].iter().all(|&id| t.result(id) == uv),
            (Self::Load | Self::Dimensions, _) => {
                let load = self == Self::Load;
                let required = usize::from(load);
                (args.len() == required || (extended && args.len() == required + 1 && matches!(t.result(args[required]), T::Scalar(S::Sint | S::Uint))))
                    && (!load || matches!(t.result(args[0]), T::Vector { scalar: S::Sint | S::Uint, lanes: 2 }))
            }
            _ => false,
        };
        valid.then_some(if self == Self::Dimensions { lanes(S::Uint, 2) } else { lanes(S::Float, 4) })
    }
}
