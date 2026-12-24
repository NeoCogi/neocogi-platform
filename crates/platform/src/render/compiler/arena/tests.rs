//! Exercise selection from real source independently of any graphics context.
use super::{freeze, Module};
use crate::render::compiler::{syntax, optimize};
use neocogi_com_sdk::{ComArc, NcOutputBuffer, NC_E_INVALID_ARG};
use neocogi_platform_contracts::render::shader::{
    ast::{ProgramTables, ProgramView},
    ir::*,
};

/// Two reads share a declaration, never an expression occurrence. The entry
/// calls a later helper while the inactive declarations retain ordinal gaps.
#[test]
fn selected_occurrences_survive_bulk_transfer() {
    let source = r#"(module
        (struct Unused (p vec4))
        (struct Data (p vec4))
        (uniform unused Unused vertex 0)
        (uniform data Data fragment 3)
        (fn inactive () (returns f32) (return 1.0))
        (fragment shade () (returns vec4 (location 0)) (return (twice (. data p))))
        (fn twice ((a vec4)) (returns vec4) (return (+ a a)))
        (fn another () (returns f32) (return 2.0)))"#;
    let (program, costs) = {
        let syntax = syntax::parse(source).unwrap();
        let mut module = Module::validate(&syntax).unwrap();
        optimize::run(&mut module);
        let costs = [2, 1].map(|i| {
            let f = &module.functions[i];
            super::visit_block(&f.body, &mut |_| {}) + 4 * f.locals.len() + 8
        });
        (freeze(&module, 1).unwrap(), costs)
    };
    let direct = program.view().unwrap();
    let header = direct.header();
    assert_eq!(header.original_function_count, 4);
    assert_eq!(header.entry.index, 1);
    assert_eq!(header.resource_count, 1);
    let arc: ComArc<IShaderProgramV1Abi> = ComArc::new(program);
    let mut buffer = NcOutputBuffer::new();
    let n = header.expression_count as usize;
    for (offset, capacity) in [(0, n - 1), (1, n), (0, n + 1)] {
        assert_eq!(arc.expressions(buffer.output(offset, capacity)).into_result(), Err(NC_E_INVALID_ARG));
        assert!(buffer.as_slice().is_empty());
    }
    let (imported, t) = ProgramTables::read(&arc).unwrap();
    drop(arc);
    assert_eq!(imported, header);
    let view = ProgramView::new(imported, &t).unwrap();
    assert_eq!(view.entry_name(), "shade");
    assert_eq!(t.resources[0].symbol_ordinal, 1);
    assert!(matches!(t.kind(t.resources[0].type_id), ProgramType::Struct { symbol_ordinal: 1, .. }));
    for (f, (ordinal, cost)) in t.functions.iter().zip([(2, costs[0]), (1, costs[1])]) {
        assert_eq!(f.symbol_ordinal, ordinal);
        assert_eq!((f.expressions.count + f.statements.count + 4 * f.locals.count + 8) as usize, cost);
    }
    let helper = t.functions[0];
    let ProgramStatement::Return(result) = t.block(helper.body)[0] else {
        panic!()
    };
    let ProgramExprKind::Binary { op: ProgramBinary::Add, left, right } = t.expression(Option::<ExprId>::from(result).unwrap()).kind else {
        panic!()
    };
    assert_ne!(left, right);
    for id in [left, right] {
        assert_eq!(t.expression(id).kind, ProgramExprKind::Local(helper.locals.first));
    }
    let entry = t.functions[1];
    let ProgramStatement::Return(result) = t.block(entry.body)[0] else { panic!() };
    assert!(matches!(
        t.expression(Option::<ExprId>::from(result).unwrap()).kind,
        ProgramExprKind::Call { function: FunctionId { index: 0 }, .. }
    ));
}

/// Failure before the reservation leaves earlier completed rows untouched.
#[test]
fn failed_span_reservation_does_not_append() {
    let mut rows = vec![ExprId { index: 3 }];
    assert!(matches!(super::reserve(&mut rows, usize::MAX), Err(super::CompileError::Limit)));
    assert_eq!(rows, [ExprId { index: 3 }]);
}
