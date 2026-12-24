//! Bounded, backend-independent expansion of aggregate helper arguments.
//!
//! Helpers cannot write resources or caller locals. Their immutable aggregate
//! parameters may therefore borrow caller storage during an expanded call rather
//! than copying a complete palette. Ordinary lets and returned snapshots keep
//! their value semantics. Validation always precedes this pass.
use super::{access, arena, check::Checked, ir::*};
use neocogi_platform_contracts::render::shader::{access as projection, ast::ProgramTables, ir::*};

/// Limits additional IR work, independent of source size and helper-call fanout.
pub(super) const EXPANSION_BUDGET: usize = 65_536;
/// Deep or large helpers retain ordinary calls rather than expanding exponentially.
pub(super) const MAX_DEPTH: usize = 8;
/// Small helpers cover projection/selection utilities without duplicating large algorithms.
pub(super) const MAX_HELPER_COST: usize = 512;

/// Types whose dynamic projection otherwise requires native aggregate storage.
fn aggregate(module: &Module, ty: &Ty) -> bool {
    match ty {
        Ty::Array(..) | Ty::Matrix(..) => true,
        Ty::Struct(i) => module.structures[*i].fields.iter().any(|field| aggregate(module, &field.ty)),
        _ => false,
    }
}

/// Whole-module admission metadata remains authoritative. Only call reachability
/// changes; original reflection and derivative/stage validation are preserved.
pub(super) fn run(checked: Checked) -> Module {
    let Checked { mut module, rows } = checked;
    // Only occurrences count. Spans and arguments describe edges, not extra
    // semantic work. Inactive bodies still participate in the shared budget.
    let costs: Vec<_> = rows.functions.iter().map(cost).collect();
    let mut remaining = EXPANSION_BUDGET;
    let mut rewritten = Vec::with_capacity(module.functions.len());
    for (index, original) in module.functions.iter().enumerate() {
        let mut rewrite = Rewrite {
            module: &module,
            source: &rows,
            original_locals: original.locals.len(),
            costs: &costs,
            locals: Vec::new(),
            remaining: &mut remaining,
            depth: 0,
        };
        let ids: Vec<_> = (0..original.locals.len()).collect();
        let scope = Scope {
            ids: &ids,
            function: index,
            exit: None,
            expanded: false,
        };
        let body = rewrite.block(rows.block(rows.functions[index].body), &scope);
        rewritten.push((body, rewrite.locals));
    }
    // Retain source declarations and their identity until every expansion
    // is complete. Only then install new bodies and fresh temporaries.
    for (function, (body, temps)) in module.functions.iter_mut().zip(rewritten) {
        function.locals.extend(temps);
        function.body = body;
        function.calls = Declarations::default();
        visit_block(&function.body, &mut |e| {
            if let ExprKind::Call(index, _) = e.kind {
                function.calls.insert(index);
            }
        });
    }
    module
}

/// Work charged at each inline site, independent of table capacity.
pub(super) fn cost(f: &ProgramFunction) -> usize {
    f.expressions.count as usize + f.statements.count as usize + 4 * f.locals.count as usize + 8
}

/// Expanded returns write a result and terminate the remaining callee work via a flag.
#[derive(Clone, Copy)]
struct Exit {
    /// Mutable boolean local initialized false at the call site.
    returned: usize,
    /// Mutable result local, initialized before any conditional return.
    result: usize,
}
/// Source-local indices map to fresh caller indices; only an expanded call has an exit flag.
struct Scope<'a> {
    /// Complete local-index map for this source body.
    ids: &'a [usize],
    /// Original function supplying mutability and parameter declarations.
    function: usize,
    /// None for a native function or straight-line expansion.
    exit: Option<Exit>,
    /// Immutable aliases of callee parameters may borrow for the call's duration.
    expanded: bool,
}
/// One function owns its rewritten local table; all source bodies are immutable borrows.
struct Rewrite<'a> {
    /// Immutable checked generation. No ID from it survives in the output.
    source: &'a ProgramTables,
    /// Structural type declarations used to classify aggregate parameters.
    module: &'a Module,
    /// Original caller locals remain the prefix of its rewritten declarations.
    original_locals: usize,
    /// Finite per-helper expansion charges computed once.
    costs: &'a [usize],
    /// Only the new declarations allocated during this rewrite.
    locals: Vec<Local>,
    /// Shared whole-module budget; exhaustion preserves an ordinary call.
    remaining: &'a mut usize,
    /// Current expansion depth, independent of the source call graph's size.
    depth: usize,
}
/// Typed local reference; generated names are diagnostic-only, writers use indices.
fn local(index: usize, ty: &Ty) -> Expr {
    Expr::new(ty.clone(), ExprKind::Local(index))
}
/// Boolean control constants never require host floating-point folding.
fn boolean(value: bool) -> Expr {
    Expr::new(Ty::Scalar(Scalar::Bool), ExprKind::Literal(Literal::Bool(value)))
}
/// Negation retains scalar-bool typing established for generated control locals.
fn not(value: Expr) -> Expr {
    Expr::new(value.ty.clone(), ExprKind::Unary(Unary::Not, Box::new(value)))
}
/// A source statement may exit from any nested branch or loop.
fn returns(t: &ProgramTables, statement: ProgramStatement) -> bool {
    use ProgramStatement::*;
    match statement {
        Return(_) => true,
        If { then_block, else_block, .. } => t.block(then_block).iter().chain(t.block(else_block)).any(|s| returns(t, *s)),
        While { body, .. } => t.block(body).iter().any(|s| returns(t, *s)),
        _ => false,
    }
}

impl Rewrite<'_> {
    /// Resolve the correct function-relative slot before entering the current
    /// expansion map. A raw absolute ID could otherwise alias a caller local.
    fn slot(&self, scope: &Scope<'_>, id: LocalId) -> usize {
        (id.index - self.source.functions[scope.function].locals.first.index) as usize
    }
    /// Generated locals use fresh indices; helper lexical names cannot collide with the caller.
    fn new_local(&mut self, ty: Ty, mutable: bool) -> usize {
        let index = self.original_locals + self.locals.len();
        self.locals.push(Local {
            name: format!("inline{index}"),
            ty,
            mutable,
        });
        index
    }
    /// Preserve left-to-right operand evaluation when a later operand expands into statements.
    fn operands(&mut self, values: &[ExprId], scope: &Scope<'_>) -> (Vec<Stmt>, Vec<Expr>) {
        let lowered: Vec<_> = values.iter().map(|value| self.expression(*value, scope)).collect();
        let mut before = Vec::new();
        let mut expressions = Vec::with_capacity(values.len());
        let last_prefix = lowered.iter().rposition(|(prefix, _)| !prefix.is_empty());
        for (i, (prefix, mut value)) in lowered.into_iter().enumerate() {
            before.extend(prefix);
            // An image operand identifies a declaration, even across inserted statements.
            // It has no first-class value a local could capture. Uniform reads still do.
            let capture = last_prefix.is_some_and(|last| i < last)
                && !matches!((&value.ty, &value.kind), (_, ExprKind::Literal(_)) | (Ty::Texture, ExprKind::Resource(_)));
            if capture {
                let id = self.new_local(value.ty.clone(), false);
                let reference = local(id, &value.ty);
                before.push(if aggregate(self.module, &value.ty) {
                    Stmt::Borrow(id, value)
                } else {
                    Stmt::Let(id, Some(value))
                });
                value = reference;
            }
            expressions.push(value);
        }
        (before, expressions)
    }
    /// Each expression returns the statements that must execute immediately before it.
    fn expression(&mut self, id: ExprId, scope: &Scope<'_>) -> (Vec<Stmt>, Expr) {
        use ProgramExprKind as K;
        let source = self.source;
        let row = source.expression(id);
        let ty = arena::semantic(source, row.type_id);
        let mut prefix = Vec::new();
        let kind = match row.kind {
            K::Literal(v) => ExprKind::Literal(v.into()),
            K::Local(local) => ExprKind::Local(scope.ids[self.slot(scope, local)]),
            K::Resource(r) => ExprKind::Resource(r.index as usize),
            K::Field { base, member } => {
                let (before, value) = self.expression(base, scope);
                prefix = before;
                ExprKind::Field(Box::new(value), member.index as usize)
            }
            K::Swizzle { base, count, lanes } => {
                let (before, value) = self.expression(base, scope);
                prefix = before;
                ExprKind::Swizzle(Box::new(value), lanes[..count as usize].to_vec())
            }
            K::Unary { op, operand } => {
                let (before, value) = self.expression(operand, scope);
                prefix = before;
                ExprKind::Unary(Unary::from_tag(op), Box::new(value))
            }
            K::Index { base, index, count } => {
                let (before, mut values) = self.operands(&[base, index], scope);
                prefix = before;
                let index = values.pop().unwrap();
                ExprKind::Index(Box::new(values.pop().unwrap()), Box::new(index), count)
            }
            K::Binary { op, left, right } if matches!(op, ProgramBinary::And | ProgramBinary::Or) => {
                let (before, left) = self.expression(left, scope);
                prefix = before;
                let (mut conditional, right) = self.expression(right, scope);
                if conditional.is_empty() {
                    ExprKind::Binary(Binary::from_tag(op), Box::new(left), Box::new(right))
                } else {
                    let id = self.new_local(ty.clone(), true);
                    prefix.push(Stmt::Let(id, Some(left)));
                    conditional.push(Stmt::Store(local(id, &ty), right));
                    prefix.push(Stmt::If(
                        if op == ProgramBinary::And { local(id, &ty) } else { not(local(id, &ty)) },
                        conditional,
                        Vec::new(),
                    ));
                    return (prefix, local(id, &ty));
                }
            }
            K::Binary { op, left, right } => {
                let (before, mut values) = self.operands(&[left, right], scope);
                prefix = before;
                let right = values.pop().unwrap();
                ExprKind::Binary(Binary::from_tag(op), Box::new(values.pop().unwrap()), Box::new(right))
            }
            K::Construct(args) => {
                let (before, args) = self.operands(source.arguments(args), scope);
                prefix = before;
                ExprKind::Construct(args)
            }
            K::Builtin { op, args } => {
                let (before, args) = self.operands(source.arguments(args), scope);
                prefix = before;
                ExprKind::Builtin(Builtin::from_tag(op), args)
            }
            K::Call { function, args } => {
                let index = function.index as usize;
                let (before, args) = self.operands(source.arguments(args), scope);
                prefix = before;
                let f = &self.module.functions[index];
                let cost = self.costs[index];
                if f.stage.is_none()
                    && f.result.ty != Ty::Void
                    && self.depth < MAX_DEPTH
                    && cost <= MAX_HELPER_COST
                    && cost <= *self.remaining
                    && f.params.iter().any(|p| aggregate(self.module, &p.ty))
                {
                    *self.remaining -= cost;
                    let (body, result) = self.expand(index, args);
                    prefix.extend(body);
                    return (prefix, result);
                }
                ExprKind::Call(index, args)
            }
        };
        (
            prefix,
            Expr {
                ty,
                kind,
                runtime_operand: row.runtime_operand.into(),
            },
        )
    }
    /// Aggregate parameters borrow only while the caller is suspended. Scalar
    /// arguments still capture eagerly, including unused derivative/sample results.
    fn expand(&mut self, index: usize, args: Vec<Expr>) -> (Vec<Stmt>, Expr) {
        let function = &self.module.functions[index];
        let ids: Vec<_> = function.locals.iter().map(|source| self.new_local(source.ty.clone(), source.mutable)).collect();
        let mut body = Vec::new();
        for (i, value) in args.into_iter().enumerate() {
            body.push(if aggregate(self.module, &value.ty) {
                Stmt::Borrow(ids[i], value)
            } else {
                Stmt::Let(ids[i], Some(value))
            });
        }
        self.depth += 1;
        let original = self.source.block(self.source.functions[index].body);
        let straight = matches!(original.last(),Some(ProgramStatement::Return(value)) if Option::<ExprId>::from(*value).is_some())
            && original[..original.len() - 1]
                .iter()
                .all(|s| matches!(s, ProgramStatement::Let { .. } | ProgramStatement::Store { .. }));
        let result = if straight {
            let scope = Scope {
                ids: &ids,
                function: index,
                exit: None,
                expanded: true,
            };
            body.extend(self.block(&original[..original.len() - 1], &scope));
            let ProgramStatement::Return(value) = *original.last().unwrap() else {
                unreachable!()
            };
            let (before, value) = self.expression(Option::<ExprId>::from(value).unwrap(), &scope);
            body.extend(before);
            value
        } else {
            let returned = self.new_local(Ty::Scalar(Scalar::Bool), true);
            let result = self.new_local(function.result.ty.clone(), true);
            body.push(Stmt::Let(returned, Some(boolean(false))));
            body.push(Stmt::Let(result, None));
            let scope = Scope {
                ids: &ids,
                function: index,
                exit: Some(Exit { returned, result }),
                expanded: true,
            };
            body.extend(self.block(original, &scope));
            local(result, &function.result.ty)
        };
        self.depth -= 1;
        (body, result)
    }
    /// Snapshot a store operand, leaving an immutable reference for the writers.
    fn capture(&mut self, value: Expr, output: &mut Vec<Stmt>) -> Expr {
        let id = self.new_local(value.ty.clone(), false);
        let result = local(id, &value.ty);
        output.push(Stmt::Capture(id, value));
        result
    }

    /// Preserve the mutable root. Capture each dynamic index immediately after
    /// its expansion, before visiting the next projection, even through invalid ancestors.
    fn lvalue(&mut self, id: ExprId, scope: &Scope<'_>, output: &mut Vec<Stmt>) -> Expr {
        use ProgramExprKind as K;
        let row = self.source.expression(id);
        let kind = match row.kind {
            K::Local(i) => ExprKind::Local(scope.ids[self.slot(scope, i)]),
            K::Field { base, member } => ExprKind::Field(Box::new(self.lvalue(base, scope, output)), member.index as usize),
            K::Swizzle { base, lanes, count } => ExprKind::Swizzle(Box::new(self.lvalue(base, scope, output)), lanes[..count as usize].to_vec()),
            K::Index { base, index, count } => {
                let base = self.lvalue(base, scope, output);
                let (prefix, index) = self.expression(index, scope);
                output.extend(prefix);
                // An expanded helper may leave a constant after its prefix.
                let index = if access::constant_index(&index).is_some() {
                    index
                } else {
                    self.capture(index, output)
                };
                ExprKind::Index(Box::new(base), Box::new(index), count)
            }
            _ => unreachable!("validated mutable path"),
        };
        Expr {
            ty: arena::semantic(self.source, row.type_id),
            kind,
            runtime_operand: row.runtime_operand.into(),
        }
    }
    /// Keep lexical suffixes together after an early return. Loop conditions and
    /// their expanded calls remain inside the loop, including across continue.
    fn block(&mut self, statements: &[ProgramStatement], scope: &Scope<'_>) -> Vec<Stmt> {
        let mut output = Vec::new();
        use ProgramStatement as S;
        let t = self.source;
        for (position, &statement) in statements.iter().enumerate() {
            match statement {
                S::Let { local, initializer } => {
                    let index = self.slot(scope, local);
                    let original = Option::<ExprId>::from(initializer);
                    let value = original.map(|id| {
                        let (prefix, value) = self.expression(id, scope);
                        output.extend(prefix);
                        value
                    });
                    let borrow = scope.expanded
                        && !t.locals[local.index as usize].mutable
                        && original.and_then(|id| projection::path(t, id)).is_some_and(|path| match path.root {
                            projection::Root::Uniform(_) => true,
                            projection::Root::Local(i) => !t.locals[i.index as usize].mutable,
                        });
                    output.push(if borrow {
                        Stmt::Borrow(scope.ids[index], value.unwrap())
                    } else {
                        Stmt::Let(scope.ids[index], value)
                    });
                }
                S::Borrow { .. } | S::Capture { .. } => unreachable!("only the optimizer creates operand bindings"),
                S::Store { destination: target, value } => {
                    let (before, value) = self.expression(value, scope);
                    output.extend(before);
                    let path = projection::path(t, target).expect("validated mutable declaration path");
                    let value = if path.guarded { self.capture(value, &mut output) } else { value };
                    let target = self.lvalue(target, scope, &mut output);
                    output.push(Stmt::Store(target, value));
                }
                S::Return(value) => {
                    let value = Option::<ExprId>::from(value).map(|value| {
                        let (prefix, value) = self.expression(value, scope);
                        output.extend(prefix);
                        value
                    });
                    if let Some(exit) = scope.exit {
                        let value = value.expect("expanded helpers return a value");
                        output.push(Stmt::Store(local(exit.result, &value.ty), value));
                        output.push(Stmt::Store(local(exit.returned, &Ty::Scalar(Scalar::Bool)), boolean(true)));
                    } else {
                        output.push(Stmt::Return(value));
                    }
                }
                S::If {
                    condition,
                    then_block: yes,
                    else_block: no,
                } => {
                    let (before, condition) = self.expression(condition, scope);
                    output.extend(before);
                    output.push(Stmt::If(condition, self.block(t.block(yes), scope), self.block(t.block(no), scope)));
                }
                S::While { condition, body } => {
                    let (mut before, condition) = self.expression(condition, scope);
                    if let Some(exit) = scope.exit {
                        before.insert(0, Stmt::If(local(exit.returned, &Ty::Scalar(Scalar::Bool)), vec![Stmt::Break], Vec::new()));
                    }
                    before.push(Stmt::If(not(condition), vec![Stmt::Break], Vec::new()));
                    before.extend(self.block(t.block(body), scope));
                    output.push(Stmt::While(boolean(true), before));
                }
                S::Break => output.push(Stmt::Break),
                S::Continue => output.push(Stmt::Continue),
            }
            if let Some(exit) = scope.exit
                && returns(t, statement)
            {
                let suffix = &statements[position + 1..];
                if !suffix.is_empty() {
                    output.push(Stmt::If(
                        not(local(exit.returned, &Ty::Scalar(Scalar::Bool))),
                        self.block(suffix, scope),
                        Vec::new(),
                    ));
                }
                break;
            }
        }
        output
    }
}

/// Expanding the coordinate must actually take place without materializing the texture.
#[test]
fn expanded_sample_keeps_opaque_resource_out_of_locals() {
    let source = "(module (texture image fragment 0)
        (fn uv ((m mat2)) (returns vec2) (return (index m 0)))
        (fragment fs () (returns vec4 (location 0))
          (return (sample image (uv (mat2 (vec2 0.5) (vec2 0.0)))))))";
    let checked = Module::validate(&super::syntax::parse(source).unwrap()).unwrap();
    let original = checked.module.functions[1].locals.len();
    let module = run(checked);
    let entry = &module.functions[1];
    assert!(entry.calls.indices().next().is_none() && entry.locals.len() > original);
    assert!(entry.locals.iter().all(|local| local.ty != Ty::Texture));
}
