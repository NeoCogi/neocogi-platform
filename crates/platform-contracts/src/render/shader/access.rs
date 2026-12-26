//! Target-independent classification of typed access chains.
use super::{ast::ProgramTables, ir::*};

/// Return a constant subscript as unsigned bits. Negative signed indices
/// therefore fail the same upper-bound check as runtime subscripts.
/// Only integer casts and checked negations preserve the proof. Unsigned
/// reinterpretation preserves the bits and negating i32::MIN is never folded.
/// Unchecked builder input can only follow strictly decreasing expression IDs.
pub fn constant_index(tables: &ProgramTables, mut id: ExprId) -> Option<u32> {
    let mut negations = 0u32;
    loop {
        let expr = tables.expressions.get(id.index as usize)?;
        if !matches!(
            tables.types.get(expr.type_id.index as usize)?.kind,
            ProgramType::Scalar(ProgramScalar::Sint | ProgramScalar::Uint)
        ) {
            return None;
        }
        let child = match expr.kind {
            ProgramExprKind::Literal(literal) => {
                let bits = match literal {
                    ProgramLiteral::Uint(value) => value,
                    ProgramLiteral::Sint(value) => value as u32,
                    _ => return None,
                };
                if negations == 0 {
                    return Some(bits);
                }
                let negative = (bits as i32).checked_neg()? as u32;
                return Some(if negations.is_multiple_of(2) { bits } else { negative });
            }
            ProgramExprKind::Construct(span) if span.count == 1 => *tables.operands.get(span.first as usize)?,
            ProgramExprKind::Unary { op: ProgramUnary::Negate, operand } => {
                negations += 1;
                operand
            }
            _ => return None,
        };
        if child.index >= id.index {
            return None;
        }
        id = child;
    }
}

/// Root declaration of a pure projection chain.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Root {
    /// Absolute local ID in the owning function.
    Local(LocalId),
    /// Uniform declaration. Opaque textures are never addressable.
    Uniform(ResourceId),
}

/// Properties needed before deciding where to evaluate path operands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Path {
    /// Declaration that owns the addressed storage.
    pub root: Root,
    /// Some subscript is dynamic or statically out of bounds. A store
    /// must evaluate its operands before any bounds check can elide it.
    pub guarded: bool,
}

/// Classify a checked expression without evaluating any subscript. Handles
/// direct members and single-lane swizzles. A value computation interrupting
/// the path forces ordinary expression lowering for the entire chain.
pub fn path(t: &ProgramTables, mut id: ExprId) -> Option<Path> {
    use ProgramExprKind::*;
    let mut guarded = false;
    loop {
        let e = t.expressions.get(id.index as usize)?;
        let previous = match e.kind {
            Local(i) => return Some(Path { root: Root::Local(i), guarded }),
            Resource(i) if !matches!(t.types.get(e.type_id.index as usize)?.kind, ProgramType::Texture { .. }) => {
                return Some(Path { root: Root::Uniform(i), guarded });
            }
            Field { base, .. } | Swizzle { base, count: 1, .. } => base,
            Index { base, index, count } => {
                guarded |= constant_index(t, index).is_none_or(|value| value >= count);
                base
            }
            _ => return None,
        };
        if previous.index >= id.index {
            return None;
        }
        id = previous;
    }
}

/// A single validated address computation. Both writers evaluate the returned
/// steps from the root outward before any conditional read or store.
pub enum Step {
    /// Statically selected field or single vector lane.
    Member {
        /// Relative member or lane index.
        index: u32,
        /// Result after this projection.
        ty: TypeId,
    },
    /// Indexed projection requiring the portable bounds rule.
    Index {
        /// Original integer expression, evaluated exactly once.
        value: ExprId,
        /// Authoritative number of elements.
        count: u32,
        /// Selected element type.
        ty: TypeId,
    },
}

/// Decompose a checked path without executing any of its expressions.
/// Failure to classify is distinct from failure to reserve step storage.
pub fn steps(view: super::ast::ProgramView<'_>, mut id: ExprId) -> Result<Option<(Root, Vec<Step>)>, neocogi_com_sdk::NcStatus> {
    use ProgramExprKind::*;
    let t = view.tables();
    let Some(path) = path(t, id) else { return Ok(None) };
    let mut steps = Vec::new();
    loop {
        let e = t.expression(id);
        let ty = e.type_id;
        let (base, step) = match e.kind {
            Field { base, member } => (base, Step::Member { index: member.index, ty }),
            Swizzle { base, lanes, .. } => (base, Step::Member { index: u32::from(lanes[0]), ty }),
            Index { base, index, count } => (base, Step::Index { value: index, count, ty }),
            _ => break,
        };
        steps.try_reserve(1).map_err(|_| neocogi_com_sdk::NC_E_OUT_OF_MEMORY)?;
        steps.push(step);
        id = base;
    }
    steps.reverse();
    Ok(Some((path.root, steps)))
}
