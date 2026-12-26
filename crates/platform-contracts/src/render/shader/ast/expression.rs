//! Portable value and operation rules for the checked shader arena.
use super::*;
use ProgramType as T;
use ProgramScalar as S;
use ProgramBinary as B;
use ProgramBuiltin as I;

pub(super) mod math;

impl ProgramType {
    /// Scalar component family, including floating-point matrix elements.
    pub fn component(self) -> Option<S> {
        match self {
            Self::Scalar(s) | Self::Vector { scalar: s, .. } => Some(s),
            Self::Matrix { .. } => Some(S::Float),
            _ => None,
        }
    }
    /// Lane count of a scalar or vector. Matrices and aggregates are excluded.
    pub fn width(self) -> Option<u8> {
        match self {
            Self::Scalar(_) => Some(1),
            Self::Vector { lanes, .. } => Some(lanes),
            _ => None,
        }
    }
}

/// Construct a scalar or vector of validated width.
fn lanes(scalar: S, width: u8) -> T {
    if width == 1 { T::Scalar(scalar) } else { T::Vector { scalar, lanes: width } }
}

/// Resolve a binary signature after both operand types have been checked.
/// A None result includes unsupported raw operator values.
pub fn binary_type(op: B, a: T, b: T) -> Option<T> {
    let s = a.component()?;
    let integer = matches!(s, S::Sint | S::Uint);
    match op {
        B::And | B::Or => return (a == T::Scalar(S::Bool) && a == b).then_some(a),
        B::Equal | B::NotEqual | B::Less | B::LessEqual | B::Greater | B::GreaterEqual => {
            return (a == b && (s != S::Bool || matches!(op, B::Equal | B::NotEqual))).then_some(lanes(S::Bool, a.width()?));
        }
        B::ShiftLeft | B::ShiftRight => return (integer && b == lanes(S::Uint, a.width()?)).then_some(a),
        B::BitAnd | B::BitOr | B::Xor => return (integer && a == b).then_some(a),
        B::Add | B::Subtract | B::Multiply | B::Divide => {}
        B::Remainder if integer => {}
        _ => return None,
    }
    if s == S::Bool || b.component() != Some(s) {
        return None;
    }
    match (a, b) {
        (T::Matrix { columns: ac, rows: ar, column_stride }, T::Matrix { columns: bc, rows: br, .. }) => {
            if op == B::Multiply && ac == br {
                Some(T::Matrix { columns: bc, rows: ar, column_stride })
            } else {
                (a == b && matches!(op, B::Add | B::Subtract)).then_some(a)
            }
        }
        (T::Matrix { columns, rows, .. }, T::Vector { lanes: n, .. }) => (op == B::Multiply && columns == n).then_some(lanes(s, rows)),
        (T::Vector { lanes: n, .. }, T::Matrix { columns, rows, .. }) => (op == B::Multiply && n == rows).then_some(lanes(s, columns)),
        (T::Matrix { .. }, T::Scalar(_)) => matches!(op, B::Multiply | B::Divide).then_some(a),
        (T::Scalar(_), T::Matrix { .. }) => (op == B::Multiply).then_some(b),
        _ if a == b => Some(a),
        _ if op == B::Remainder && s != S::Sint => None,
        (T::Vector { .. }, T::Scalar(_)) => Some(a),
        (T::Scalar(_), T::Vector { .. }) => Some(b),
        _ => None,
    }
}

/// Validate explicit conversions, splats, packing and nominal constructors.
/// All IDs and field spans must already address this generation's checked
/// expression and declaration rows. Import validates the structure first.
pub fn valid_constructor(t: &ProgramTables, ty: T, ids: &[ExprId]) -> bool {
    let arg = |i: usize| t.result(ids[i]);
    match ty {
        T::Scalar(s) => ids.len() == 1 && matches!(arg(0),T::Scalar(v) if (s==S::Bool)==(v==S::Bool)),
        T::Vector { scalar, lanes } => {
            if ids.len() == 1 && arg(0).width() == Some(lanes) {
                return (scalar == S::Bool) == (arg(0).component() == Some(S::Bool));
            }
            let mut total = 0u32;
            for id in ids {
                let part = t.result(*id);
                if part.component() != Some(scalar) || part.width().is_none() {
                    return false;
                }
                total += u32::from(part.width().unwrap());
            }
            total == 1 || total == u32::from(lanes)
        }
        T::Matrix { columns, rows, .. } => ids.len() == columns as usize && ids.iter().all(|id| t.result(*id) == lanes(S::Float, rows)),
        T::Array { element_type, count, .. } => ids.len() == count as usize && ids.iter().all(|id| t.expression(*id).type_id == element_type),
        T::Struct { fields, .. } => {
            ids.len() == fields.count as usize && ids.iter().zip(t.members(fields)).all(|(id, f)| t.expression(*id).type_id == f.type_id)
        }
        T::Void | T::Texture { .. } => false,
    }
}

/// Compact programs admit only the literal 0.0, including signed zero.
fn zero(t: &ProgramTables, id: ExprId) -> bool {
    matches!(t.expression(id).kind,ProgramExprKind::Literal(ProgramLiteral::Float(bits)) if f32::from_bits(bits)==0.)
}

/// Resolve the aggregate result of `modf`. The private structure's
/// exact field layout is independently checked during type admission.
pub fn modf_ordinal(t: &ProgramTables, ids: &[ExprId]) -> Option<u32> {
    let &[id] = ids else { return None };
    let input = t.result(id);
    (input.component() == Some(S::Float)).then_some(MODF_BASE + u32::from(input.width()?) - 1)
}

/// Resolve scalar, vector and matrix operations. See [`modf_ordinal`]
/// for the private aggregate operation.
/// Check exact arity before accessing arguments. Caller also checks texture
/// provenance, uniform control and the selected stage.
/// The operands are existing expression IDs in this table, in evaluation
/// order. A literal constraint uses the expression row as well as its type.
pub fn builtin_type(t: &ProgramTables, op: I, ids: &[ExprId], extended: bool) -> Option<T> {
    let a = t.result(*ids.first()?);
    let width = a.width();
    let float = width.is_some() && a.component() == Some(S::Float);
    let numeric = width.is_some() && a.component() != Some(S::Bool);
    let vector = matches!(a, T::Vector { scalar: S::Float, .. });
    let same = |n| ids.len() == n && ids.iter().all(|id| t.result(*id) == a);
    let bounds = |n| ids.len() == n && a.component().is_some_and(|s| ids[1..].iter().all(|&id| t.result(id) == T::Scalar(s)));
    let valid = match op {
        I::Abs => same(1) && numeric && a.component() != Some(S::Uint),
        I::Min | I::Max => (same(2) || (extended && bounds(2))) && numeric,
        I::Clamp => (same(3) || (extended && bounds(3))) && numeric,
        I::Floor
        | I::Ceil
        | I::Fract
        | I::Round
        | I::Trunc
        | I::Sqrt
        | I::InverseSqrt
        | I::Sin
        | I::Cos
        | I::Tan
        | I::Asin
        | I::Acos
        | I::Atan
        | I::Exp
        | I::Exp2
        | I::Log
        | I::Log2
        | I::Dpdx
        | I::Dpdy
        | I::Fwidth
        | I::Length => same(1) && float,
        I::Atan2 | I::Pow => same(2) && float,
        I::Normalize => same(1) && (vector || (extended && float)),
        I::Dot | I::Distance | I::Reflect => same(2) && (vector || (extended && float)),
        I::Cross => same(2) && a == lanes(S::Float, 3),
        I::Mix => {
            (same(3)
                || (extended
                    && ids.len() == 3
                    && t.result(ids[1]) == a
                    && (t.result(ids[2]) == T::Scalar(S::Float) || t.result(ids[2]) == lanes(S::Bool, width?))))
                && float
        }
        I::Select => {
            ids.len() == 3 && t.result(ids[1]) == a && width.is_some() && (t.result(ids[2]) == T::Scalar(S::Bool) || t.result(ids[2]) == lanes(S::Bool, width?))
        }
        I::All | I::Any => same(1) && matches!(a, T::Vector { scalar: S::Bool, .. }),
        I::Sample => ids.len() == 2 && matches!(a, T::Texture { .. }) && t.result(ids[1]) == lanes(S::Float, 2),
        I::SampleLevel => {
            ids.len() == 3
                && matches!(a, T::Texture { .. })
                && t.result(ids[1]) == lanes(S::Float, 2)
                && if extended { t.result(ids[2]) == T::Scalar(S::Float) } else { zero(t, ids[2]) }
        }
        I::Load | I::Dimensions => {
            let load = op == I::Load;
            let required = 1 + usize::from(load);
            matches!(a, T::Texture { .. })
                && (ids.len() == required || (extended && ids.len() == required + 1 && matches!(t.result(ids[required]), T::Scalar(S::Sint | S::Uint))))
                && (!load || matches!(t.result(ids[1]), T::Vector { scalar: S::Sint | S::Uint, lanes: 2 }))
        }
        _ if extended => {
            let op = math::Math::from_tag(op)?;
            let mut types = [T::Void; 3];
            let args = types.get_mut(..ids.len())?;
            for (ty, id) in args.iter_mut().zip(ids) {
                *ty = t.result(*id);
            }
            return op.result(args);
        }
        _ => false,
    };
    valid.then_some(match op {
        I::Dot | I::Distance | I::Length => T::Scalar(S::Float),
        I::All | I::Any => T::Scalar(S::Bool),
        I::Sample | I::SampleLevel | I::Load => lanes(S::Float, 4),
        I::Dimensions => lanes(S::Uint, 2),
        _ => a,
    })
}

/// A marker is allowed only on an operand the corresponding arithmetic
/// operation can require at runtime. Constant facts stay with the frontend.
fn runtime(t: &ProgramTables, e: ProgramExpression, ty: T, extended: bool) -> bool {
    let marker = Option::<u8>::from(e.runtime_operand);
    if let ProgramExprKind::Builtin { op, .. } = e.kind {
        return match op {
            I::Sqrt
            | I::InverseSqrt
            | I::Tan
            | I::Asin
            | I::Acos
            | I::Atan2
            | I::Exp
            | I::Exp2
            | I::Log
            | I::Log2
            | I::Pow
            | I::Dot
            | I::Cross
            | I::Normalize
            | I::Length
            | I::Distance
            | I::Reflect => marker == Some(0),
            I::Clamp => marker == Some(1),
            I::Mix => marker.is_none_or(|index| index == 0),
            _ if extended && (op == I::Modf || math::Math::from_tag(op).is_some()) => marker == Some(0),
            _ => marker.is_none(),
        };
    }
    let Some(index) = marker else { return true };
    match e.kind {
        ProgramExprKind::Binary { op, .. } => match (ty.component(), op) {
            (Some(S::Float), B::Add | B::Subtract | B::Multiply) => index == 0,
            (_, B::Divide) | (Some(S::Uint), B::Remainder) => index == 1,
            _ => false,
        },
        ProgramExprKind::Construct(args) => {
            index == 0 && args.count == 1 && matches!(ty.component(), Some(S::Sint | S::Uint)) && t.result(t.arguments(args)[0]).component() == Some(S::Float)
        }
        _ => false,
    }
}

/// Both call forms use a callee-first function ID and an exactly typed
/// argument list. The parent checks the required result separately.
pub(super) fn call_arguments(t: &ProgramTables, f: &ProgramFunction, args: OperandSpan) -> bool {
    args.count == f.parameter_count
        && t.arguments(args)
            .iter()
            .zip(t.declarations(f.locals))
            .all(|(id, param)| t.expression(*id).type_id == param.type_id)
}

/// Check one bottom-up row after structural and type admission. Never follow
/// a member, lane or intrinsic argument before validating its relative index.
pub(super) fn validate(t: &ProgramTables, e: ProgramExpression, extended: bool) -> Result<()> {
    use ProgramExprKind::*;
    use ProgramLiteral as L;
    let ty = t.kind(e.type_id);
    let valid = match e.kind {
        Literal(value) => match value {
            L::Float(bits) => ty == T::Scalar(S::Float) && f32::from_bits(bits).is_finite(),
            L::Sint(_) => ty == T::Scalar(S::Sint),
            L::Uint(_) => ty == T::Scalar(S::Uint),
            L::Bool(_) => ty == T::Scalar(S::Bool),
        },
        Local(id) => t.locals[id.index as usize].type_id == e.type_id,
        Resource(id) => {
            t.resources[id.index as usize].type_id == e.type_id
                && id.element
                    < match ty {
                        T::Texture { count } => count,
                        _ => 1,
                    }
        }
        Field { base, member } => match t.result(base) {
            T::Struct { fields, .. } => t.members(fields).get(member.index as usize).is_some_and(|field| field.type_id == e.type_id),
            _ => false,
        },
        Swizzle { base, lanes: indices, count } => match t.result(base) {
            T::Vector { scalar, lanes: n } if (1..=4).contains(&count) => {
                ty == lanes(scalar, count) && indices[..count as usize].iter().all(|&v| v < n) && indices[count as usize..].iter().all(|&v| v == 0)
            }
            _ => false,
        },
        Index { base, index, count } => {
            matches!(t.result(index), T::Scalar(S::Uint | S::Sint))
                && match t.result(base) {
                    T::Vector { scalar, lanes } => count == u32::from(lanes) && ty == T::Scalar(scalar),
                    T::Matrix { columns, rows, .. } => count == u32::from(columns) && ty == lanes(S::Float, rows),
                    T::Array { element_type, count: n, .. } => count == n && element_type == e.type_id,
                    _ => false,
                }
        }
        Unary { op, operand } => {
            t.result(operand) == ty
                && ty.width().is_some()
                && match op {
                    ProgramUnary::Negate => matches!(ty.component(), Some(S::Float | S::Sint)),
                    ProgramUnary::Not => ty.component() == Some(S::Bool),
                    ProgramUnary::Complement => matches!(ty.component(), Some(S::Sint | S::Uint)),
                    _ => false,
                }
        }
        Binary { op, left, right } => binary_type(op, t.result(left), t.result(right)) == Some(ty),
        Construct(args) => valid_constructor(t, ty, t.arguments(args)),
        Call { function, args } => {
            let f = t.functions[function.index as usize];
            f.result_type == e.type_id && call_arguments(t, &f, args)
        }
        Builtin { op: I::Modf, args } if extended => {
            matches!(ty, T::Struct { symbol_ordinal, .. } if modf_ordinal(t, t.arguments(args)) == Some(symbol_ordinal))
        }
        Builtin { op, args } => builtin_type(t, op, t.arguments(args), extended) == Some(ty),
    };
    require(valid && ty != T::Void && runtime(t, e, ty, extended))
}
