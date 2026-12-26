//! Intraprocedural numeric facts for typed source operations. Each child has
//! already been checked, including children of calls and aggregate constructors.
use super::check::Operand;
use super::ir::{Binary, Builtin, Literal, Scalar, Ty, Unary};

/// At most four numeric lanes. Scalar facts repeat for broadcasting.
/// Unknown lanes never hide known failures in their neighbors.
pub(super) type Facts = [Option<Literal>; 4];
/// A mutable read, parameter, call, aggregate or intrinsic result has no proof.
pub(super) const UNKNOWN: Facts = [None; 4];

/// Apply the language's wrapping integer semantics before any enclosing check.
pub(super) fn unary(op: Unary, input: Facts) -> Facts {
    use Literal::*;
    input.map(|v| {
        Some(match (op, v?) {
            (Unary::Negate, Float(x)) => Float(-x),
            (Unary::Negate, Sint(x)) => Sint(x.wrapping_neg()),
            (Unary::Complement, Sint(x)) => Sint(!x),
            (Unary::Complement, Uint(x)) => Uint(!x),
            _ => return None,
        })
    })
}

/// Convert a known scalar only after testing the exact half-open range.
/// Integer casts between signed and unsigned preserve their 32 bits.
fn convert(to: Scalar, value: Literal) -> Result<Literal, &'static str> {
    use Literal::*;
    Ok(match (to, value) {
        (Scalar::Sint, Float(x)) if (-2147483648.0..2147483648.0).contains(&x.trunc()) => Sint(x as i32),
        (Scalar::Uint, Float(x)) if (0.0..4294967296.0).contains(&x.trunc()) => Uint(x as u32),
        (Scalar::Sint | Scalar::Uint, Float(_)) => return Err("constant float outside integer range"),
        (Scalar::Sint, Uint(x)) => Sint(x as i32),
        (Scalar::Uint, Sint(x)) => Uint(x as u32),
        (Scalar::Float, Sint(x)) => Float(x as f32),
        (Scalar::Float, Uint(x)) => Float(x as f32),
        _ => value,
    })
}

/// Checked constructor arity guarantees at most four scalar/vector arguments.
/// Return the operand to keep at runtime when conversion safety is unknown.
pub(super) fn construct(ty: &Ty, args: &[Operand], inputs: &[Facts; 4]) -> Result<(Facts, Option<u8>), &'static str> {
    let (Ty::Scalar(to) | Ty::Vector(to, _)) = *ty else {
        return Ok((UNKNOWN, None));
    };
    if args.len() == 1 {
        let mut lanes = inputs[0];
        let mut runtime = None;
        for lane in &mut lanes[..usize::from(ty.lanes())] {
            if let Some(v) = *lane {
                *lane = Some(convert(to, v)?);
            } else if matches!(to, Scalar::Sint | Scalar::Uint) && args[0].ty.scalar() == Some(Scalar::Float) {
                runtime = Some(0);
            }
        }
        if ty.lanes() == 1 {
            lanes = [lanes[0]; 4];
        }
        return Ok((lanes, runtime));
    }
    let mut lanes = UNKNOWN;
    let mut start = 0;
    for (arg, values) in args.iter().zip(inputs) {
        let n = usize::from(arg.ty.lanes());
        lanes[start..start + n].copy_from_slice(&values[..n]);
        start += n;
    }
    Ok((lanes, None))
}

/// Resolve one lane of a validated numeric operation. Unknown operands still
/// allow a known zero divisor to reject. Signed remainder is total by design.
fn lane(op: Binary, a: Option<Literal>, b: Option<Literal>) -> Result<Option<Literal>, &'static str> {
    use Binary::*;
    use Literal::*;
    match (op, b) {
        (Divide, Some(Sint(0) | Float(0.0))) | (Divide | Remainder, Some(Uint(0))) => return Err("constant zero divisor"),
        _ => {}
    }
    let (Some(a), Some(b)) = (a, b) else { return Ok(None) };
    Ok(Some(match (a, b) {
        (Sint(x), Sint(y)) => Sint(match op {
            Add => x.wrapping_add(y),
            Subtract => x.wrapping_sub(y),
            Multiply => x.wrapping_mul(y),
            Divide => x.checked_div(y).ok_or("constant signed division overflow")?,
            Remainder => x.checked_rem(y).unwrap_or(0),
            BitAnd => x & y,
            BitOr => x | y,
            Xor => x ^ y,
            _ => return Ok(None),
        }),
        (Sint(x), Uint(y)) => Sint(match op {
            ShiftLeft => x.wrapping_shl(y),
            ShiftRight => x.wrapping_shr(y),
            _ => return Ok(None),
        }),
        (Uint(x), Uint(y)) => Uint(match op {
            Add => x.wrapping_add(y),
            Subtract => x.wrapping_sub(y),
            Multiply => x.wrapping_mul(y),
            Divide => x / y,
            Remainder => x % y,
            BitAnd => x & y,
            BitOr => x | y,
            Xor => x ^ y,
            ShiftLeft => x.wrapping_shl(y),
            ShiftRight => x.wrapping_shr(y),
            _ => return Ok(None),
        }),
        (Float(x), Float(y)) => {
            let value = match op {
                Add => x + y,
                Subtract => x - y,
                Multiply => x * y,
                Divide => x / y,
                _ => return Ok(None),
            };
            if !value.is_finite() {
                return Err("nonfinite constant float result");
            }
            Float(value)
        }
        _ => return Ok(None),
    }))
}

/// Check all result lanes and retain just one operand index for the writer.
/// Matrix products stay unknown. Matrix division still checks its scalar divisor.
pub(super) fn binary(op: Binary, ty: &Ty, a: Facts, b: Facts) -> Result<(Facts, Option<u8>), &'static str> {
    use Binary::*;
    use Scalar::*;
    let mut result = UNKNOWN;
    let mut runtime = None;
    for i in 0..usize::from(ty.lanes()) {
        result[i] = lane(op, a[i], b[i])?;
        if result[i].is_none() {
            runtime = match (ty.scalar(), op) {
                (Some(Float), Add | Subtract | Multiply) => Some(0),
                (Some(Float), Divide) => Some(1),
                (Some(Sint), Divide) if b[i].is_none() || matches!(b[i], Some(Literal::Sint(-1))) => Some(1),
                (Some(Uint), Divide | Remainder) if b[i].is_none() => Some(1),
                _ => runtime,
            };
        }
    }
    if ty.lanes() == 1 {
        result = [result[0]; 4];
    }
    Ok((result, runtime))
}

/// Leave transcendental and geometric domains to runtime. Simple total
/// intrinsics need no barrier. A convex mix of unit values is also safe.
pub(super) fn intrinsic(op: Builtin, ty: &Ty, inputs: &[Facts; 4]) -> Option<u8> {
    use Builtin::*;
    match op {
        Sqrt | InverseSqrt | Tan | Asin | Acos | Atan2 | Exp | Exp2 | Log | Log2 | Pow | Dot | Cross | Normalize | Length | Distance | Reflect => Some(0),
        #[cfg(feature = "extended-rendering")]
        Math(_) | Modf => Some(0),
        Clamp => Some(1),
        Mix => inputs[..3]
            .iter()
            .any(|v| {
                v[..usize::from(ty.lanes())]
                    .iter()
                    .any(|x| !matches!(x, Some(Literal::Float(y)) if (0.0..=1.0).contains(y)))
            })
            .then_some(0),
        Abs | Min | Max | Floor | Ceil | Fract | Round | Trunc | Sin | Cos | Atan | Select | Dpdx | Dpdy | Fwidth | Sample | SampleLevel | Load
        | Dimensions | All | Any => None,
    }
}
