//! Exercise selection from real source independently of any graphics context.
use super::Module;
use crate::render::compiler::{select, syntax, optimize};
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
        let checked = Module::validate(&syntax).unwrap();
        let program = select::freeze(&optimize::run(&checked.rows).unwrap(), 1, GpuShaderStage::Fragment, "shade").unwrap();
        (program, [16, 12])
    };
    // Structurally valid rows must also correspond to the original request.
    let mut resources = super::Declarations::default();
    resources.insert(1);
    let stage = GpuShaderStage::Fragment;
    let direct = program.admit(stage, "shade", 1, resources).unwrap();
    assert!(program.admit(stage, "shade", 0, resources).is_err());
    assert!(program.admit(stage, "shade", 1, super::Declarations::default()).is_err());
    assert!(program.admit(GpuShaderStage::Vertex, "shade", 1, resources).is_err());
    assert!(program.admit(stage, "another", 1, resources).is_err());
    let header = direct.header();
    assert_eq!(header.original_function_count, 4);
    assert_eq!(header.entry.index, 1);
    assert_eq!(header.resource_count, 1);
    let arc: ComArc<IShaderProgramV3Abi> = ComArc::new(program);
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

/// Call traversal is by original declaration order even though the source
/// evaluates the later sibling first. Both siblings use the same leaf.
#[test]
fn forward_calls_share_a_callee_and_keep_distinct_arguments() {
    let src = "(module
        (fragment main_color ((v f32 (location 0))) (returns vec4 (location 0))
          (return (vec4 (+ (later v) (earlier v)))))
        (fn earlier ((v f32)) (returns f32) (return (leaf v)))
        (fn later ((v f32)) (returns f32) (return (leaf v)))
        (fn leaf ((v f32)) (returns f32) (return (+ v v))))";
    let checked = Module::validate(&syntax::parse(src).unwrap()).unwrap();
    let t = &checked.rows;
    for (ordinal, f) in t.functions.iter().enumerate() {
        assert_eq!(f.symbol_ordinal, ordinal as u32);
        assert_eq!(f.locals.first.index, ordinal as u32);
        assert_eq!(f.locals.count, 1);
        for expr in &t.expressions[f.expressions.first.index as usize..(f.expressions.first.index + f.expressions.count) as usize] {
            if let ProgramExprKind::Local(id) = expr.kind {
                assert_eq!(id, f.locals.first);
            }
        }
    }
    assert_eq!(optimize::cost(&t.functions[3]), 16);
    let program = select::freeze(&optimize::run(&checked.rows).unwrap(), 0, GpuShaderStage::Fragment, "main_color").unwrap();
    let view = program.view().unwrap();
    let rows = view.tables();
    assert_eq!(rows.functions.iter().map(|f| f.symbol_ordinal).collect::<Vec<_>>(), [3, 1, 2, 0]);
    let calls = rows
        .expressions
        .iter()
        .filter_map(|e| match e.kind {
            ProgramExprKind::Call { function, .. } => Some(function.index),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(calls, [0, 0, 2, 1]);
}

/// A shadowing initializer sees the previous declaration. A use in the
/// block sees the new one. The return outside sees the parameter again.
#[test]
fn checked_rows_bind_shadowing_before_selection() {
    let src = "(module
        (fn inactive ((v f32)) (returns f32)
          (if true (then (let v (+ v 2.0)) (return v)))
          (return v))
        (fragment shade () (returns vec4 (location 0)) (return (vec4 0.0))))";
    let checked = Module::validate(&syntax::parse(src).unwrap()).unwrap();
    let t = &checked.rows;
    let inactive = t.functions[0];
    let reads = t
        .expressions
        .iter()
        .filter_map(|row| match row.kind {
            ProgramExprKind::Local(id) => Some(id.index),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(reads, [0, 1, 0]);
    assert_eq!(inactive.statements.count, 4);
    assert_eq!(inactive.body.count, 2);
    let program = select::freeze(&optimize::run(&checked.rows).unwrap(), 1, GpuShaderStage::Fragment, "shade").unwrap();
    assert_eq!(program.view().unwrap().header().local_count, 0);
}

/// The helper has a 16-unit return, eighty six-unit lets and two eight-unit
/// lets. One extra unary expression must put it above the inclusive cap.
#[test]
fn inactive_work_and_exact_helper_limits() {
    use std::fmt::Write;
    for (inactive, extra, expected) in [(127, false, 1), (128, false, 2), (0, true, 2)] {
        let mut source = String::from("(module (fn column ((m mat2)) (returns vec2)");
        for i in 0..80 {
            write!(source, "(let l{i} 1.0)").unwrap();
        }
        source.push_str("(let x (+ 1.0 2.0))(let y (+ 2.0 3.0))");
        source.push_str(if extra { "(return (- (index m 0))))" } else { "(return (index m 0)))" });
        source.push_str("(fn unused ((m mat2)) (returns vec2)");
        for i in 0..inactive {
            write!(source, "(let t{i} (column m))").unwrap();
        }
        source.push_str(
            "(return (vec2 0.0))) (fragment shade () (returns vec4 (location 0))
            (return (vec4 (column (mat2 (vec2 1.0) (vec2 2.0))) 0.0 1.0))))",
        );
        let checked = Module::validate(&syntax::parse(&source).unwrap()).unwrap();
        assert_eq!(optimize::cost(&checked.rows.functions[0]), 512 + usize::from(extra));
        let rewritten = optimize::run(&checked.rows).unwrap();
        if inactive > 0 {
            assert!(rewritten.functions[1].locals.count > 1024);
        }
        let current = select::freeze(&rewritten, 2, GpuShaderStage::Fragment, "shade").unwrap();
        drop(rewritten);
        let view = current.view().unwrap();
        assert_eq!(view.header().function_count, expected);
        assert_eq!(view.header().original_function_count, 3);
    }
}

/// The declaration ceiling includes the final bit of each word. Merging
/// transitive dependencies is idempotent and independent of insertion order.
#[test]
fn sparse_declarations_cover_every_word() {
    let mut left = super::Declarations::default();
    let mut right = super::Declarations::default();
    for i in [255, 191, 127, 63] {
        left.insert(i);
    }
    for i in [192, 128, 64, 0, 63] {
        right.insert(i);
    }
    left.include(right);
    assert_eq!(left.indices().collect::<Vec<_>>(), [0, 63, 64, 127, 128, 191, 192, 255]);
    assert_eq!(right.indices().collect::<Vec<_>>(), [0, 63, 64, 128, 192]);
}

/// Inserting a shorter length or a new element shape must never move an
/// existing ID. Nominally distinct elements with equal layout stay distinct.
#[test]
fn array_interning_preserves_element_identity() {
    use super::{Builder, Ty, Scalar};
    let source = "(module (struct A (x vec4))(struct B (x vec4))
         (fragment shade () (returns vec4 (location 0)) (return (vec4 0.0))))";
    let checked = Module::validate(&syntax::parse(source).unwrap()).unwrap();
    let mut b = Builder::all(&checked.module).unwrap();
    let array = |ty, n| Ty::Array(Box::new(ty), n);
    let a = array(Ty::Struct(0), 4096);
    let id = b.ty(&a).unwrap();
    let short = b.ty(&array(Ty::Struct(0), 1)).unwrap();
    let other = b.ty(&array(Ty::Struct(1), 4096)).unwrap();
    let scalar = b.ty(&array(Ty::Scalar(Scalar::Float), 4096)).unwrap();
    assert_ne!(short, id);
    assert_ne!(other, id);
    assert_ne!(scalar, id);
    let n = b.rows.types.len();
    assert_eq!(b.ty(&a).unwrap(), id);
    assert_eq!(b.rows.types.len(), n);
    assert_eq!(b.rows.types[id.index as usize].byte_len, 65536);
}

/// Program tables carry an array declaration and constant references.
/// The writer must reject out-of-range elements even when their resource
/// IDs, expression result types and all bulk transfer lengths are valid.
#[test]
fn texture_array_admission_checks_declarations_and_every_element() {
    let source = crate::render::shader::testing::array_source(13);
    let parsed = syntax::parse(&source).unwrap();
    let checked = Module::validate(&parsed).unwrap();
    let selected = select::freeze(&optimize::run(&checked.rows).unwrap(), 2, GpuShaderStage::Fragment, "fs").unwrap();
    let program: ComArc<IShaderProgramV3Abi> = ComArc::new(selected);
    let (header, mut t) = ProgramTables::read(&program).unwrap();
    drop(program);
    assert_eq!(header.resource_count, 3);
    assert!(ProgramView::new(header, &t).is_ok());
    let kind = t.resources[0].type_id.index as usize;
    assert_eq!(
        t.types[kind].kind,
        ProgramType::Texture {
            sampled: crate::render::abi::GpuSampledType::FLOAT_2D,
            count: 3
        }
    );
    use crate::render::abi::{GpuSampledType, GpuSampleType, GpuTextureDimension};
    for sampled in [
        // Both integer classes are legal declarations. Here changing
        // only the declaration invalidates the float read result.
        GpuSampledType {
            sample: GpuSampleType::Sint,
            ..GpuSampledType::FLOAT_2D
        },
        GpuSampledType {
            sample: GpuSampleType::Uint,
            ..GpuSampledType::FLOAT_2D
        },
        GpuSampledType {
            dimension: GpuTextureDimension::D3,
            ..GpuSampledType::FLOAT_2D
        },
        GpuSampledType {
            dimension: GpuTextureDimension::D2Array,
            ..GpuSampledType::FLOAT_2D
        },
        GpuSampledType {
            dimension: GpuTextureDimension::Cube,
            ..GpuSampledType::FLOAT_2D
        },
        GpuSampledType {
            dimension: GpuTextureDimension(255),
            ..GpuSampledType::FLOAT_2D
        },
        GpuSampledType {
            sample: GpuSampleType::Shadow,
            ..GpuSampledType::FLOAT_2D
        },
        GpuSampledType {
            sample: GpuSampleType(255),
            ..GpuSampledType::FLOAT_2D
        },
    ] {
        t.types[kind].kind = ProgramType::Texture { sampled, count: 3 };
        assert!(ProgramView::new(header, &t).is_err());
    }
    for count in [0, 2, 4, 17, u32::MAX] {
        t.types[kind].kind = ProgramType::Texture {
            sampled: crate::render::abi::GpuSampledType::FLOAT_2D,
            count,
        };
        assert!(ProgramView::new(header, &t).is_err());
    }
    t.types[kind].kind = ProgramType::Texture {
        sampled: crate::render::abi::GpuSampledType::FLOAT_2D,
        count: 3,
    };
    t.resources[2].slot = 14;
    assert!(ProgramView::new(header, &t).is_err());
    t.resources[2].slot = 0;
    for (index, element) in [(0, 3), (1, 1), (2, 1), (0, u32::MAX)] {
        let i = t
            .expressions
            .iter()
            .position(|e| matches!(e.kind,ProgramExprKind::Resource(r) if r.index == index))
            .unwrap();
        let original = t.expressions[i].kind;
        t.expressions[i].kind = ProgramExprKind::Resource(ResourceId { index, element });
        assert!(ProgramView::new(header, &t).is_err());
        t.expressions[i].kind = original;
    }
    assert!(ProgramView::new(header, &t).is_ok());
}

/// The sixteenth parameter and locals past it must retain their ranks
/// across a mix of texture and non-texture parameters. Unused image
/// arguments have no value reads, but unused numeric arguments still do.
#[test]
fn opaque_formals_leave_only_concrete_references_in_program_tables() {
    let s = "(module (texture unused fragment 0) (texture images fragment 1 3)
        (texture eager fragment 4)
        (fn tap ((x texture) (y texture) (p ivec2) (a f32) (b f32) (c f32)
                 (d f32) (e f32) (f f32) (g f32) (h f32) (i f32) (j f32)
                 (k f32) (ignored vec4) (z texture)) (returns vec4)
            (let v (load z p)) (let w (load x p))
            (return (+ v w)))
        (fragment fs () (returns vec4 (location 0))
          (return (tap (index images 0) unused (ivec2 0)
            0.0 1.0 2.0 3.0 4.0 5.0 6.0 7.0 8.0 9.0 10.0
            (load eager (ivec2 0)) (index images 2)))))";
    let checked = Module::validate(&syntax::parse(s).unwrap()).unwrap();
    let active = select::active_resources(&checked.rows, 1).unwrap();
    assert_eq!(active.indices().collect::<Vec<_>>(), [1, 2]);
    let stage = GpuShaderStage::Fragment;
    let program = select::freeze(&optimize::run(&checked.rows).unwrap(), 1, stage, "fs").unwrap();
    program.admit(stage, "fs", 1, active).unwrap();
    let program: ComArc<IShaderProgramV3Abi> = ComArc::new(program);
    let (header, t) = ProgramTables::read(&program).unwrap();
    ProgramView::new(header, &t).unwrap();
    assert_eq!(t.functions.len(), 1);
    assert!(t.locals.iter().all(|p| !matches!(t.kind(p.type_id), ProgramType::Texture { .. })));
    let ids = t
        .expressions
        .iter()
        .filter_map(|e| match e.kind {
            ProgramExprKind::Resource(r) => Some((r.index, r.element)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(ids, [(1, 0), (0, 2), (0, 0)]);
}

/// Foreign program rows must retain the literal offset representation
/// even if the source compiler's lexical constant proof was skipped.
#[test]
fn texture_offset_cannot_be_replaced_by_a_dynamic_or_out_of_bounds_lane() {
    let source = "(module (texture image fragment 0)
        (fragment fs ((uv vec2 (location 0))) (returns vec4 (location 0))
          (let n (i32 (. uv x))) (let o (ivec2 -8 7))
          (return (sample-offset image uv (+ o (ivec2 0))))))";
    let module = Module::validate(&syntax::parse(source).unwrap()).unwrap();
    let selected = select::freeze(&optimize::run(&module.rows).unwrap(), 0, GpuShaderStage::Fragment, "fs").unwrap();
    let program: ComArc<IShaderProgramV3Abi> = ComArc::new(selected);
    let (header, mut t) = ProgramTables::read(&program).unwrap();
    ProgramView::new(header, &t).unwrap();
    let args = t
        .expressions
        .iter()
        .find_map(|e| match e.kind {
            ProgramExprKind::Builtin { op: ProgramBuiltin::SampleOffset, args } => Some(args),
            _ => None,
        })
        .unwrap();
    let ProgramExprKind::Construct(span) = t.expression(t.arguments(args)[2]).kind else {
        panic!()
    };
    for (lane, n) in [(0, -9), (1, 8)] {
        let index = t.arguments(span)[lane].index as usize;
        let saved = t.expressions[index];
        t.expressions[index].kind = ProgramExprKind::Literal(ProgramLiteral::Sint(n));
        assert!(ProgramView::new(header, &t).is_err());
        t.expressions[index].kind = ProgramExprKind::Local(LocalId { index: 1 });
        assert_eq!(t.locals[1].type_id, t.expressions[index].type_id);
        assert!(ProgramView::new(header, &t).is_err());
        t.expressions[index] = saved;
    }
    ProgramView::new(header, &t).unwrap();
}

/// A separately supplied V3 table cannot enable implicit LOD in a
/// divergent branch, fabricate gradient types or bypass profile checks.
#[test]
fn texture_operands_and_fragment_control_are_rechecked_at_import() {
    let source = "(module (texture image fragment 0)
        (fragment fs ((xy vec2 (location 0))) (returns vec4 (location 0))
            (if (> (. xy x) 0.0) (then (return (sample-level image xy 0.0))))
            (return (sample-grad image xy xy xy))))";
    let module = Module::validate(&syntax::parse(source).unwrap()).unwrap();
    let selected = select::freeze(&optimize::run(&module.rows).unwrap(), 0, GpuShaderStage::Fragment, "fs").unwrap();
    let program: ComArc<IShaderProgramV3Abi> = ComArc::new(selected);
    let (header, mut t) = ProgramTables::read(&program).unwrap();
    ProgramView::new(header, &t).unwrap();
    let mut probes = 0;
    for (i, e) in t.expressions.clone().iter().enumerate() {
        match e.kind {
            ProgramExprKind::Builtin { op: ProgramBuiltin::SampleLevel, args } => {
                t.expressions[i].kind = ProgramExprKind::Builtin { op: ProgramBuiltin::SampleBias, args };
                assert!(ProgramView::new(header, &t).is_err());
                t.expressions[i] = *e;
            }
            ProgramExprKind::Builtin { op: ProgramBuiltin::SampleGrad, args } => {
                let n = t.arguments(args)[3].index as usize;
                let saved = t.expressions[n];
                let scalar = t.expressions.iter().find(|row| matches!(row.kind, ProgramExprKind::Literal(_))).unwrap();
                t.expressions[n] = *scalar;
                assert!(ProgramView::new(header, &t).is_err());
                t.expressions[n] = saved;
            }
            _ => continue,
        }
        probes += 1;
    }
    assert_eq!(probes, 2);
    ProgramView::new(header, &t).unwrap();
}

/// Resolve declarations before validating expressions. Source diagnostics and
/// independent V3 admission must agree on the operands and literal constraints.
#[test]
fn checked_and_imported_operation_signatures_agree() {
    let s = "(module (texture image fragment 0)
        (struct A (uv vec2)) (struct B (uv vec2))
        (fragment fs () (returns vec4 (location 0))
            (let p (vec2 0.0 1.0))
            (let q (vec3 p 1.0))
            (let basis (mat2 p p))
            (let enabled (bvec2 true))
            (let choice (select p p enabled))
            (let flag (all enabled))
            (let first (A choice)) (let second (A p))
            (let pair ((array A 2) first second))
            (return (sample-level image choice 0.0))))";
    let checked = Module::validate(&syntax::parse(s).unwrap()).unwrap();
    let program = select::freeze(&optimize::run(&checked.rows).unwrap(), 0, GpuShaderStage::Fragment, "fs").unwrap();
    let program: ComArc<IShaderProgramV3Abi> = ComArc::new(program);
    let (header, mut t) = ProgramTables::read(&program).unwrap();
    ProgramView::new(header, &t).unwrap();

    // Preserve every structural edge while changing an argument's type.
    // The IDs remain within this scope and each new local is visible.
    let mut changed = 0;
    for (i, e) in t.expressions.clone().iter().enumerate() {
        let (args, position, wrong_local) = match e.kind {
            ProgramExprKind::Construct(args) if matches!(t.kind(e.type_id), ProgramType::Array { .. }) => (args, 1, 0),
            ProgramExprKind::Builtin { op: ProgramBuiltin::Select, args } => (args, 2, 1),
            ProgramExprKind::Builtin { op: ProgramBuiltin::All, args } => (args, 0, 0),
            ProgramExprKind::Builtin { op: ProgramBuiltin::SampleLevel, args } => (args, 1, 1),
            _ => continue,
        };
        let index = t.arguments(args)[position].index as usize;
        let old = t.expressions[index];
        let wrong = t.locals[wrong_local];
        t.expressions[index].kind = ProgramExprKind::Local(LocalId { index: wrong_local as u32 });
        t.expressions[index].type_id = wrong.type_id;
        assert!(ProgramView::new(header, &t).is_err(), "row {i}");
        t.expressions[index] = old;
        changed += 1;
    }
    assert_eq!(changed, 4);
    ProgramView::new(header, &t).unwrap();
    for (old, invalid) in [
        ("(vec2 0.0 1.0)", "(vec2 0.0 true)"),
        ("(vec3 p 1.0)", "(vec3 p p)"),
        ("(mat2 p p)", "(mat2 p q)"),
        ("(select p p enabled)", "(select p p q)"),
        ("(all enabled)", "(all p)"),
        ("(all enabled)", "(all)"),
        ("(A p)", "(B p)"),
        ("(A p)", "(A q)"),
        ("choice 0.0", "choice 1u"),
    ] {
        let text = s.replace(old, invalid);
        assert!(Module::validate(&syntax::parse(&text).unwrap()).is_err(), "{invalid}");
    }
}

/// Statement calls own their argument occurrences and may reach only
/// preceding, void, type-compatible helpers. Check the bulk ABI first.
#[test]
fn void_statement_calls_check_each_structural_and_type_edge() {
    let s = "(module
        (fragment fs ((p f32 (location 0))) (returns void)
            (call sink p) (call flag true) (call sink (read p)))
        (fn read ((x f32)) (returns f32) (return x))
        (fn sink ((x f32)) (returns void) (let v x))
        (fn flag ((x bool)) (returns void) (return)))";
    let checked = Module::validate(&syntax::parse(s).unwrap()).unwrap();
    let program = select::freeze(&optimize::run(&checked.rows).unwrap(), 0, GpuShaderStage::Fragment, "fs").unwrap();
    let program: ComArc<IShaderProgramV3Abi> = ComArc::new(program);
    let (header, mut t) = ProgramTables::read(&program).unwrap();
    ProgramView::new(header, &t).unwrap();
    let entry = t.functions[header.entry.index as usize];
    assert_eq!(t.kind(entry.result_type), ProgramType::Void);
    assert_eq!(entry.body.count, 4);
    let start = entry.body.first.index as usize;
    let call = t.statements[start];
    let ProgramStatement::Call { function, args } = call else { panic!() };
    assert_eq!(function.index, 1);
    assert_eq!(args.count, 1);
    let ProgramStatement::Return(value) = t.statements[start + 3] else { panic!() };
    assert!(Option::<ExprId>::from(value).is_none());
    for index in [0, 2, header.entry.index, u32::MAX] {
        t.statements[start] = ProgramStatement::Call { function: FunctionId { index }, args };
        assert!(ProgramView::new(header, &t).is_err());
    }
    for span in [
        OperandSpan { count: 0, ..args },
        OperandSpan { first: args.first + 1, ..args },
        OperandSpan { count: u32::MAX, ..args },
        OperandSpan { first: 0, ..args },
    ] {
        if span == args {
            continue;
        }
        t.statements[start] = ProgramStatement::Call { function, args: span };
        assert!(ProgramView::new(header, &t).is_err());
    }
    t.statements[start] = call;
    let binding = t.locals[entry.locals.first.index as usize].binding;
    t.functions[header.entry.index as usize].result_binding = binding;
    assert!(ProgramView::new(header, &t).is_err());
    t.functions[header.entry.index as usize].result_binding = None.into();
    ProgramView::new(header, &t).unwrap();

    // Legal source fallthrough must already be normalized in V3. Remove
    // exactly the final return without leaving any unclaimed table rows.
    let entry = &mut t.functions[header.entry.index as usize];
    entry.body.count -= 1;
    entry.statements.count -= 1;
    t.statements.pop();
    assert!(
        ProgramView::new(
            ProgramHeader {
                statement_count: header.statement_count - 1,
                ..header
            },
            &t
        )
        .is_err()
    );
}

/// An imported call may hide a newly introduced discard. Recompute
/// control effects from the rows even when every type and edge still fits.
#[test]
fn imported_discard_changes_control_after_the_call() {
    for (stage, body, admitted) in [
        (
            GpuShaderStage::Vertex,
            "(vertex fs () (returns vec4 (builtin position)) (call cut 0.5) (return (vec4 0.0)))",
            false,
        ),
        (
            GpuShaderStage::Fragment,
            "(fragment fs ((a f32 (location 0))) (returns vec4 (location 0)) (call cut a) (return (vec4 (dpdx a))))",
            false,
        ),
        (
            GpuShaderStage::Fragment,
            "(fragment fs ((a f32 (location 0))) (returns vec4 (location 0)) (call cut a) (return (vec4 a)))",
            true,
        ),
    ] {
        let source = format!("(module (fn cut ((x f32)) (returns void) (if (< x 0.5) (then (return)))) {body})");
        let checked = Module::validate(&syntax::parse(&source).unwrap()).unwrap();
        let selected = select::freeze(&optimize::run(&checked.rows).unwrap(), 1, stage, "fs").unwrap();
        let program: ComArc<IShaderProgramV3Abi> = ComArc::new(selected);
        let (header, mut t) = ProgramTables::read(&program).unwrap();
        assert!(!ProgramView::new(header, &t).unwrap().uses_discard());
        let i = t.functions[0].statements.first.index as usize;
        assert!(matches!(t.statements[i], ProgramStatement::Return(_)));
        t.statements[i] = ProgramStatement::Discard;
        let view = ProgramView::new(header, &t);
        assert_eq!(view.is_ok(), admitted);
        if let Ok(view) = view {
            assert!(view.uses_discard());
        }
    }
}

/// A forged argument preserves the expression types, row counts and
/// declared resources but changes the predicate inside a void helper.
#[test]
fn imported_uniform_control_depends_on_actual_arguments() {
    let source = "(module
        (fn use_derivative ((p f32) (y f32)) (returns void)
            (if (> p 0.0) (then (let slope (dpdy y)))))
        (fragment fs ((x f32 (location 0))) (returns void)
            (call use_derivative 1.0 x)))";
    let checked = Module::validate(&syntax::parse(source).unwrap()).unwrap();
    let program: ComArc<IShaderProgramV3Abi> = ComArc::new(select::freeze(&optimize::run(&checked.rows).unwrap(), 1, GpuShaderStage::Fragment, "fs").unwrap());
    let (header, mut rows) = ProgramTables::read(&program).unwrap();
    ProgramView::new(header, &rows).unwrap();
    let f = rows.functions[header.entry.index as usize];
    let ProgramStatement::Call { args, .. } = rows.block(f.body)[0] else {
        panic!("missing void call")
    };
    let first = args.first as usize;
    rows.operands.swap(first, first + 1);
    assert_eq!(ProgramView::new(header, &rows).err(), Some(NC_E_INVALID_ARG));
}

/// Rechecking the imported rows also enforces single ownership of every
/// operand and statement added by structured control lowering.
#[test]
fn switch_selector_and_iteration_actions_have_one_occurrence() {
    let source = "(module
        (fn key ((x i32)) (returns i32) (return x))
        (fn next ((n i32)) (returns i32) (return (+ n 1)))
        (fn again ((n i32)) (returns bool) (return (< n 8)))
        (fragment fs () (returns void)
            (for (var i i32 0) (again i) (set i (next i))
                (switch (key i)
                    (case 0 (continue))
                    (case 2 (break))
                    (default (switch i (case 4 (continue)) (case 5 (break))))))))";
    let checked = Module::validate(&syntax::parse(source).unwrap()).unwrap();
    let selected = select::freeze(&optimize::run(&checked.rows).unwrap(), 3, GpuShaderStage::Fragment, "fs").unwrap();
    let program: ComArc<IShaderProgramV3Abi> = ComArc::new(selected);
    let (header, rows) = ProgramTables::read(&program).unwrap();
    ProgramView::new(header, &rows).unwrap();
    let mut calls = [0; 3];
    for expr in &rows.expressions {
        if let ProgramExprKind::Call { function, .. } = expr.kind {
            calls[rows.functions[function.index as usize].symbol_ordinal as usize] += 1;
        }
    }
    assert_eq!(calls, [1, 1, 1]);
}

/// Check the generated COM program after normalization, optimization and
/// selection. No writable path crosses the call and the nested index helper
/// must occur only once despite input and output uses of its result.
#[test]
fn output_arguments_are_snapshots_and_ordered_stores() {
    let source = "(module
        (fn pair ((a f32 (out)) (b f32 (inout))) (returns f32)
            (set a b) (set b (+ b 1.0)) (return 2.0))
        (fn advance ((i i32 (inout))) (returns i32)
            (let old i) (set i (+ i 1)) (return old))
        (fragment fs () (returns vec4 (location 0))
            (var z (array f32 2)) (var i i32 0)
            (let r (pair (index z i) (index z (advance i))))
            (return (vec4 r))))";
    let checked = Module::validate(&syntax::parse(source).unwrap()).unwrap();
    let selected = select::freeze(&optimize::run(&checked.rows).unwrap(), 2, GpuShaderStage::Fragment, "fs").unwrap();
    let program: ComArc<IShaderProgramV3Abi> = ComArc::new(selected);
    let (header, t) = ProgramTables::read(&program).unwrap();
    ProgramView::new(header, &t).unwrap();
    assert_eq!(t.functions.len(), 3);
    for f in &t.functions[..2] {
        assert_eq!(f.parameter_count, 1);
        assert!(!t.declarations(f.locals)[0].mutable);
        let ProgramType::Struct { fields, .. } = t.kind(f.result_type) else {
            panic!("missing return structure")
        };
        assert_eq!(fields.count, if f.symbol_ordinal == 0 { 3 } else { 2 });
    }
    let entry = t.functions[2];
    let mut calls = Vec::new();
    let mut stores = Vec::new();
    let mut snapshots = Vec::new();
    for &s in t.block(entry.body) {
        match s {
            ProgramStatement::Capture { local, value } => {
                if let ProgramExprKind::Call { function, args } = t.expression(value).kind {
                    let ProgramExprKind::Local(input) = t.expression(t.arguments(args)[0]).kind else {
                        panic!("uncaptured call input")
                    };
                    assert!(snapshots.contains(&input));
                    calls.push(t.functions[function.index as usize].symbol_ordinal);
                }
                snapshots.push(local);
            }
            ProgramStatement::Store { destination, value } if matches!(t.expression(destination).kind, ProgramExprKind::Index { .. }) => {
                let ProgramExprKind::Local(captured) = t.expression(value).kind else {
                    panic!("missing guarded store capture")
                };
                let rhs = t
                    .block(entry.body)
                    .iter()
                    .find_map(|&s| match s {
                        ProgramStatement::Capture { local, value } if local == captured => Some(value),
                        _ => None,
                    })
                    .unwrap();
                let ProgramExprKind::Field { member, .. } = t.expression(rhs).kind else {
                    panic!("missing output field")
                };
                stores.push(member.index);
            }
            ProgramStatement::Borrow { .. } => panic!("borrowed writable argument"),
            _ => {}
        }
    }
    assert_eq!(calls, [1, 0]);
    assert_eq!(stores, [1, 2]);
}

/// The generated ordinal range is private even at the top of the type
/// table. A helper can disappear after expansion while its record survives.
#[test]
fn output_arguments_use_only_their_owners_reserved_structure() {
    let source = "(module
        (fn init ((v vec4 (out))) (returns void) (set v (vec4 1.0)))
        (fragment fs () (returns vec4 (location 0)) (var v vec4) (call init v) (return v)))";
    let checked = Module::validate(&syntax::parse(source).unwrap()).unwrap();
    let selected = select::freeze(&optimize::run(&checked.rows).unwrap(), 1, GpuShaderStage::Fragment, "fs").unwrap();
    let (header, mut t) = ProgramTables::read(&ComArc::<IShaderProgramV3Abi>::new(selected)).unwrap();
    ProgramView::new(header, &t).unwrap();
    let result = t.functions[0].result_type;
    let i = result.index as usize;
    let ProgramType::Struct { fields, symbol_ordinal } = t.types[i].kind else {
        panic!()
    };
    assert_eq!(symbol_ordinal, 254);
    for ordinal in [255, 256] {
        t.types[i].kind = ProgramType::Struct { fields, symbol_ordinal: ordinal };
        assert_eq!(ProgramView::new(header, &t).err(), Some(NC_E_INVALID_ARG));
    }
    t.types[i].kind = ProgramType::Struct { fields, symbol_ordinal };
    t.fields[fields.first as usize].binding = t.functions[1].result_binding;
    assert_eq!(ProgramView::new(header, &t).err(), Some(NC_E_INVALID_ARG));
    t.fields[fields.first as usize].binding = None.into();
    ProgramView::new(header, &t).unwrap();
}

/// Admission must reject an unsupported tag, incorrect result or missing
/// runtime marker even when every other transferred row is well-formed.
#[test]
fn extended_math_rechecks_the_wire_contract() {
    let source = "(module (fragment fs () (returns vec4 (location 0)) (return (sinh (vec4 1.0)))))";
    let checked = Module::validate(&syntax::parse(source).unwrap()).unwrap();
    let selected = select::freeze(&optimize::run(&checked.rows).unwrap(), 0, GpuShaderStage::Fragment, "fs").unwrap();
    let (header, mut t) = ProgramTables::read(&ComArc::<IShaderProgramV3Abi>::new(selected)).unwrap();
    ProgramView::new(header, &t).unwrap();
    let i = t.expressions.iter().position(|e| matches!(e.kind, ProgramExprKind::Builtin { .. })).unwrap();
    let ProgramExprKind::Builtin { args, .. } = t.expressions[i].kind else {
        unreachable!()
    };
    for op in [ProgramBuiltin::IsNan, ProgramBuiltin::Step, ProgramBuiltin::Transpose, ProgramBuiltin::Sinh] {
        t.expressions[i].kind = ProgramExprKind::Builtin { op, args };
        if op == ProgramBuiltin::Sinh {
            t.expressions[i].runtime_operand = None.into();
        }
        assert_eq!(ProgramView::new(header, &t).err(), Some(NC_E_INVALID_ARG));
    }
}

/// Private modf records occupy their own domain, independent of helper
/// and source declarations. Mutating a same-shaped ordinary result into
/// an intrinsic result must fail before writer dispatch.
#[test]
fn modf_result_requires_the_exact_private_type() {
    let source = "(module
        (struct Pair (fraction vec2) (whole vec2))
        (fragment fs () (returns vec4 (location 0))
            (let a (modf (vec2 -1.5 1.5)))
            (let b (Pair (. a fraction) (. a whole)))
            (return (vec4 (. b fraction) (. b whole)))))";
    let checked = Module::validate(&syntax::parse(source).unwrap()).unwrap();
    let selected = select::freeze(&optimize::run(&checked.rows).unwrap(), 0, GpuShaderStage::Fragment, "fs").unwrap();
    let (header, mut t) = ProgramTables::read(&ComArc::<IShaderProgramV3Abi>::new(selected)).unwrap();
    ProgramView::new(header, &t).unwrap();
    let i = t
        .expressions
        .iter()
        .position(|e| matches!(e.kind, ProgramExprKind::Builtin { op: ProgramBuiltin::Modf, .. }))
        .unwrap();
    let j = t.expressions[i].type_id.index as usize;
    let ProgramType::Struct { fields, symbol_ordinal } = t.types[j].kind else {
        unreachable!()
    };
    assert_eq!(symbol_ordinal, 257);
    for ordinal in [1, 255, 256, 258, 260] {
        t.types[j].kind = ProgramType::Struct { fields, symbol_ordinal: ordinal };
        assert_eq!(ProgramView::new(header, &t).err(), Some(NC_E_INVALID_ARG));
    }
    t.types[j].kind = ProgramType::Struct { fields, symbol_ordinal };
    t.fields[fields.first as usize].binding = t.functions[0].result_binding;
    assert_eq!(ProgramView::new(header, &t).err(), Some(NC_E_INVALID_ARG));
    t.fields[fields.first as usize].binding = None.into();
    ProgramView::new(header, &t).unwrap();
}

/// The V3 reader must protect writers independently of source validation.
/// Keep the two unbound float fields intact and change only the nominal type.
#[test]
fn imported_arrays_cannot_contain_private_results() {
    use neocogi_platform_contracts::render::shader::ast::MODF_BASE;
    let source = "(module
        (struct Pair (fraction f32) (whole f32))
        (fragment fs ((x f32 (location 0))) (returns vec4 (location 0))
            (let xs ((array Pair 1) (Pair x x)))
            (return (vec4 (. (index xs 0) whole)))))";
    let checked = Module::validate(&syntax::parse(source).unwrap()).unwrap();
    let selected = select::freeze(&optimize::run(&checked.rows).unwrap(), 0, GpuShaderStage::Fragment, "fs").unwrap();
    let (header, mut t) = ProgramTables::read(&ComArc::<IShaderProgramV3Abi>::new(selected)).unwrap();
    ProgramView::new(header, &t).unwrap();
    let element = t
        .types
        .iter()
        .find_map(|ty| match ty.kind {
            ProgramType::Array { element_type, .. } => Some(element_type),
            _ => None,
        })
        .unwrap();
    let ProgramType::Struct { symbol_ordinal, .. } = &mut t.types[element.index as usize].kind else {
        panic!("expected an array of Pair");
    };
    assert_eq!(*symbol_ordinal, 0);
    *symbol_ordinal = MODF_BASE;
    assert_eq!(ProgramView::new(header, &t).err(), Some(NC_E_INVALID_ARG));
}

/// An imported scalar depth is only legal on a fragment result. Reject
/// wrong directions before writer dispatch.
#[test]
fn fragment_depth_is_recomputed_from_selected_bindings() {
    let source = "(module (fragment fs ((x f32 (location 0))) (returns f32 (builtin frag_depth)) (return x)))";
    let checked = Module::validate(&syntax::parse(source).unwrap()).unwrap();
    let selected = select::freeze(&optimize::run(&checked.rows).unwrap(), 0, GpuShaderStage::Fragment, "fs").unwrap();
    let (header, mut t) = ProgramTables::read(&ComArc::<IShaderProgramV3Abi>::new(selected)).unwrap();
    let view = ProgramView::new(header, &t).unwrap();
    assert!(view.writes_builtin(ProgramBuiltinIo::FragDepth));
    assert!(!view.writes_builtin(ProgramBuiltinIo::Position));
    let input = t.locals[0].binding;
    t.locals[0].binding = t.functions[0].result_binding;
    assert_eq!(ProgramView::new(header, &t).err(), Some(NC_E_INVALID_ARG));
    t.locals[0].binding = input;
    // Replacing the depth binding with location zero now produces
    // an ordinary scalar color. A vertex-only builtin is still invalid.
    t.functions[0].result_binding = input;
    assert!(!ProgramView::new(header, &t).unwrap().writes_builtin(ProgramBuiltinIo::FragDepth));
    t.functions[0].result_binding = Some(ProgramBinding::Builtin(ProgramBuiltinIo::PointSize)).into();
    assert_eq!(ProgramView::new(header, &t).err(), Some(NC_E_INVALID_ARG));
}

/// Recheck occupied output spans on the independent V3 reader. The
/// tag and type are valid, only the end of the range is out of bounds.
#[test]
fn sparse_fragment_colors_reject_an_array_past_the_last_attachment() {
    let source = "(module
        (fragment fs () (returns (array vec4 2) (location 2))
            (return ((array vec4 2) (vec4 1.0) (vec4 2.0)))))";
    let checked = Module::validate(&syntax::parse(source).unwrap()).unwrap();
    let selected = select::freeze(&optimize::run(&checked.rows).unwrap(), 0, GpuShaderStage::Fragment, "fs").unwrap();
    let (header, mut t) = ProgramTables::read(&ComArc::<IShaderProgramV3Abi>::new(selected)).unwrap();
    ProgramView::new(header, &t).unwrap();
    let mut binding = Option::<ProgramBinding>::from(t.functions[0].result_binding).unwrap();
    let ProgramBinding::Location { ref mut location, .. } = binding else {
        panic!()
    };
    *location = 3;
    t.functions[0].result_binding = Some(binding).into();
    assert_eq!(ProgramView::new(header, &t).err(), Some(NC_E_INVALID_ARG));
}

/// Project real selected programs across the generated ABI, then change
/// the received constraints independently of the frontend's type choices.
#[test]
fn writer_revalidates_format_shape_and_direction() {
    use GpuVertexFormat as F;
    let load = |stage, source: &str| {
        let checked = Module::validate(&syntax::parse(source).unwrap()).unwrap();
        let selected = select::freeze(&optimize::run(&checked.rows).unwrap(), 0, stage, "main").unwrap();
        let (header, rows) = ProgramTables::read(&ComArc::<IShaderProgramV3Abi>::new(selected)).unwrap();
        ProgramView::new(header, &rows).unwrap();
        (header, rows)
    };
    let binding = |location, format| {
        Some(ProgramBinding::Location {
            location,
            qualifier: ShaderQualifier::Flat,
            vertex_format: Some(format).into(),
        })
        .into()
    };
    let (header, rows) = load(
        GpuShaderStage::Vertex,
        "(module
            (struct Input (ids uint8x4 (location 2)))
            (vertex main ((v Input) (p snorm8x4 (location 3)) (q (array vec4 1) (location 4)))
                (returns vec4 (builtin position))
                (return (+ (+ (vec4 (. v ids)) p) (index q 0)))))",
    );
    assert_eq!(rows.fields[0].binding, binding(2, F::Uint8x4));
    for format in [F::Sint8x4, F::Uint8x2, F::from_raw(u8::MAX)] {
        let mut malformed = rows.clone();
        malformed.fields[0].binding = binding(2, format);
        assert_eq!(ProgramView::new(header, &malformed).err(), Some(NC_E_INVALID_ARG));
    }
    // A one-element array occupies just one location but still cannot
    // acquire a scalar or vector storage annotation through a raw program.
    for (index, format) in [(1, F::Uint8x4), (1, F::Float16x2), (2, F::Float16x4)] {
        let mut malformed = rows.clone();
        malformed.locals[index].binding = binding(2 + index as u32, format);
        assert_eq!(ProgramView::new(header, &malformed).err(), Some(NC_E_INVALID_ARG));
    }
    let (header, mut rows) = load(
        GpuShaderStage::Fragment,
        "(module (fragment main ((p vec4 (location 0))) (returns vec4 (location 0)) (return p)))",
    );
    let input = rows.locals[0].binding;
    rows.locals[0].binding = binding(0, F::Unorm8x4);
    assert_eq!(ProgramView::new(header, &rows).err(), Some(NC_E_INVALID_ARG));
    rows.locals[0].binding = input;
    rows.functions[0].result_binding = binding(0, F::Unorm8x4);
    assert_eq!(ProgramView::new(header, &rows).err(), Some(NC_E_INVALID_ARG));

    // A well-formed record cannot smuggle an unused fetch annotation
    // into a selected fragment program.
    rows.functions[0].result_binding = input;
    let value = rows.types[rows.locals[0].type_id.index as usize];
    rows.fields.push(ProgramField {
        type_id: rows.locals[0].type_id,
        binding: binding(0, F::Snorm8x4),
        byte_offset: 0,
    });
    rows.types.push(ProgramTypeInfo {
        kind: ProgramType::Struct {
            fields: FieldSpan { first: 0, count: 1 },
            symbol_ordinal: 0,
        },
        ..value
    });
    let header = rows.header(header.stage, header.entry, header.original_function_count).unwrap();
    assert_eq!(ProgramView::new(header, &rows).err(), Some(NC_E_INVALID_ARG));
    rows.fields[0].binding = input;
    ProgramView::new(header, &rows).unwrap();
}
