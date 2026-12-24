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
