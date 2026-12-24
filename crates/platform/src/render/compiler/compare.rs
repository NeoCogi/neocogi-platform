//! Temporary differential checks for the two lowering paths. Storage order
//! is incidental. Compare corresponding nodes from their block roots so that
//! a changed local, operation, evaluation site or short-circuit arm fails.
use crate::render::semantics::semantic;
use neocogi_platform_contracts::render::shader::{
    ast::{ProgramTables, ProgramView},
    ir::*,
};

/// Compare the complete selected declaration order and every body.
pub(super) fn programs(old: ProgramView<'_>, new: ProgramView<'_>) {
    assert_eq!(old.header(), new.header());
    let a = old.tables();
    let b = new.tables();
    assert_eq!(a.strings, b.strings);
    for (&x, &y) in a.fields.iter().zip(&b.fields) {
        assert_eq!(semantic(a, x.type_id), semantic(b, y.type_id));
        assert_eq!(x, ProgramField { type_id: x.type_id, ..y });
    }
    for (&x, &y) in a.resources.iter().zip(&b.resources) {
        assert_eq!(semantic(a, x.type_id), semantic(b, y.type_id));
        assert_eq!(x, ProgramResource { type_id: x.type_id, ..y });
    }
    for (&x, &y) in a.locals.iter().zip(&b.locals) {
        assert_eq!(semantic(a, x.type_id), semantic(b, y.type_id));
        assert_eq!(x, ProgramLocal { type_id: x.type_id, ..y });
    }
    for (&x, &y) in a.functions.iter().zip(&b.functions) {
        assert_eq!(semantic(a, x.result_type), semantic(b, y.result_type));
        assert_eq!(
            x,
            ProgramFunction {
                result_type: x.result_type,
                body: x.body,
                ..y
            }
        );
        block(a, b, x.body, y.body);
    }
}

/// Pair lexical statements, including both arms even when one is empty.
fn block(a: &ProgramTables, b: &ProgramTables, x: StatementSpan, y: StatementSpan) {
    use ProgramStatement::*;
    assert_eq!(x.count, y.count);
    let expr = |x, y| expression(a, b, x, y);
    let option = |x, y| match (Option::<ExprId>::from(x), Option::<ExprId>::from(y)) {
        (Some(x), Some(y)) => expr(x, y),
        (x, y) => assert_eq!(x, y),
    };
    for (&x, &y) in a.block(x).iter().zip(b.block(y)) {
        match (x, y) {
            (Let { local: i, initializer: p }, Let { local: j, initializer: q }) => {
                assert_eq!(i, j);
                option(p, q);
            }
            (Borrow { local: i, source: p }, Borrow { local: j, source: q }) | (Capture { local: i, value: p }, Capture { local: j, value: q }) => {
                assert_eq!(i, j);
                expr(p, q);
            }
            (Return(x), Return(y)) => option(x, y),
            (Store { destination: i, value: p }, Store { destination: j, value: q }) => {
                expr(i, j);
                expr(p, q);
            }
            (While { condition: i, body: p }, While { condition: j, body: q }) => {
                expr(i, j);
                block(a, b, p, q);
            }
            (
                If {
                    condition: i,
                    then_block: p,
                    else_block: r,
                },
                If {
                    condition: j,
                    then_block: q,
                    else_block: s,
                },
            ) => {
                expr(i, j);
                block(a, b, p, q);
                block(a, b, r, s);
            }
            _ => assert_eq!(x, y),
        }
    }
}

/// Semantic type IDs can differ between an intern-as-needed tree projection
/// and a pruned table. Only the type keys and stable declaration IDs matter.
fn expression(a: &ProgramTables, b: &ProgramTables, x: ExprId, y: ExprId) {
    use ProgramExprKind::*;
    let (x, y) = (a.expression(x), b.expression(y));
    assert_eq!(x.runtime_operand, y.runtime_operand);
    assert_eq!(semantic(a, x.type_id), semantic(b, y.type_id));
    let expr = |x, y| expression(a, b, x, y);
    let args = |p: OperandSpan, q: OperandSpan| {
        assert_eq!(p.count, q.count);
        for (&i, &j) in a.arguments(p).iter().zip(b.arguments(q)) {
            expr(i, j);
        }
    };
    match (x.kind, y.kind) {
        (Unary { op: i, operand: p }, Unary { op: j, operand: q }) => {
            assert_eq!(i, j);
            expr(p, q);
        }
        (Field { base: p, member: i }, Field { base: q, member: j }) => {
            assert_eq!(i, j);
            expr(p, q);
        }
        (Swizzle { base: p, lanes: i, count: n }, Swizzle { base: q, lanes: j, count: m }) => {
            assert_eq!((i, n), (j, m));
            expr(p, q);
        }
        (Binary { op: i, left: p, right: r }, Binary { op: j, left: q, right: s }) => {
            assert_eq!(i, j);
            expr(p, q);
            expr(r, s);
        }
        (Index { base: p, index: r, count: n }, Index { base: q, index: s, count: m }) => {
            assert_eq!(n, m);
            expr(p, q);
            expr(r, s);
        }
        (Construct(p), Construct(q)) => args(p, q),
        (Call { function: i, args: p }, Call { function: j, args: q }) => {
            assert_eq!(i, j);
            args(p, q);
        }
        (Builtin { op: i, args: p }, Builtin { op: j, args: q }) => {
            assert_eq!(i, j);
            args(p, q);
        }
        (x, y) => assert_eq!(x, y),
    }
}

/// The candidate must make the same quota decision and produce identical
/// native bytes. The original result is retained until a target cuts over.
#[cfg(feature = "vulkan")]
pub(super) fn emission<T: PartialEq + std::fmt::Debug>(previous: &Result<T, super::CompileError>, candidate: Result<T, super::CompileError>) {
    match (previous, &candidate) {
        (Ok(a), Ok(b)) => assert_eq!(a, b),
        (Err(a), Err(b)) => assert_eq!(std::mem::discriminant(a), std::mem::discriminant(b)),
        _ => panic!("writer admission mismatch"),
    }
}
