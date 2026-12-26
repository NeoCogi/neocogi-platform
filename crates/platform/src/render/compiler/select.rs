//! Select the rewritten entry without rebuilding a tree. Calls may target
//! earlier or later source functions. The destination is always callee first.
use super::{
    arena::{count, push, reserve},
    CompileError,
    ir::MAX_DECLARATIONS,
    program::Program,
};
use neocogi_platform_contracts::render::shader::{ast::ProgramTables, ir::*};

/// Failures discard the unpublished destination and every ID map.
type Result<T> = std::result::Result<T, CompileError>;

/// Expression interval occupied by one complete checked or rewritten body.
fn expressions(t: &ProgramTables, f: ProgramFunction) -> &[ProgramExpression] {
    let start = f.expressions.first.index as usize;
    &t.expressions[start..start + f.expressions.count as usize]
}

/// Recompute surviving edges after inlining. The declaration ceiling also
/// bounds the call stack. Visiting siblings in ascending source order keeps
/// output stable even for reversed first use and shared callees.
fn visit(t: &ProgramTables, index: usize, seen: &mut [bool; MAX_DECLARATIONS], order: &mut Vec<usize>) {
    if std::mem::replace(&mut seen[index], true) {
        return;
    }
    let mut calls = [false; MAX_DECLARATIONS];
    for expr in expressions(t, t.functions[index]) {
        if let ProgramExprKind::Call { function, .. } = expr.kind {
            calls[function.index as usize] = true;
        }
    }
    #[cfg(feature = "extended-rendering")]
    for &s in t.block(t.functions[index].statements) {
        if let ProgramStatement::Call { function, .. } = s {
            calls[function.index as usize] = true;
        }
    }
    for (callee, &active) in calls[..t.functions.len()].iter().enumerate() {
        if active {
            visit(t, callee, seen, order);
        }
    }
    order.push(index);
}

/// Compute expected reflection from checked source, independently of rewriting.
/// Stage validation includes every argument. For reflection, forwarding an
/// unused texture never evaluates a read. Process each reachable body once in
/// callee-first order so its callers know which parameters reach an image op.
#[cfg(feature = "extended-rendering")]
pub(super) fn active_resources(t: &ProgramTables, index: usize) -> Result<super::ir::Declarations> {
    use ProgramExprKind as E;
    let mut order = Vec::new();
    reserve(&mut order, t.functions.len())?;
    visit(t, index, &mut [false; MAX_DECLARATIONS], &mut order);
    let mut active = super::ir::Declarations::default();
    let mut consumed = [0u16; MAX_DECLARATIONS];
    for i in order {
        let f = t.functions[i];
        let mut parameters = 0u16;
        let mut observe = |args: OperandSpan, mask: u16| -> Result<()> {
            for (position, &id) in t.arguments(args).iter().enumerate() {
                if mask & (1 << position) == 0 || !matches!(t.result(id), ProgramType::Texture { .. }) {
                    continue;
                }
                match t.expression(id).kind {
                    E::Resource(r) => active.insert(r.index as usize),
                    E::Local(l) => parameters |= 1 << (l.index - f.locals.first.index),
                    _ => return Err(CompileError::Invalid("invalid texture argument".into())),
                }
            }
            Ok(())
        };
        for e in expressions(t, f) {
            let (args, mask) = match e.kind {
                E::Call { function, args } => (args, consumed[function.index as usize]),
                E::Builtin { args, .. } => (args, 1),
                _ => continue,
            };
            observe(args, mask)?;
        }
        for &s in t.block(f.statements) {
            if let ProgramStatement::Call { function, args } = s {
                observe(args, consumed[function.index as usize])?;
            }
        }
        consumed[i] = parameters;
        for e in expressions(t, f) {
            if let E::Resource(r) = e.kind
                && !matches!(t.kind(e.type_id), ProgramType::Texture { .. })
            {
                active.insert(r.index as usize);
            }
        }
    }
    Ok(active)
}

/// Function-local structural IDs retain relative positions across compaction.
/// Named declaration IDs use separate maps and keep their symbol ordinals.
struct Move {
    /// The complete pre-selection function descriptor.
    old: ProgramFunction,
    /// Absolute bases in the selected generation, with the same span counts.
    new: ProgramFunction,
}
impl Move {
    /// All input IDs belong to the source function by construction.
    fn expr(&self, id: ExprId) -> ExprId {
        ExprId {
            index: self.new.expressions.first.index + (id.index - self.old.expressions.first.index),
        }
    }
    /// A declaration and every reference to it undergo the same translation.
    fn local(&self, id: LocalId) -> LocalId {
        LocalId {
            index: self.new.locals.first.index + (id.index - self.old.locals.first.index),
        }
    }
    /// Argument lists remain contiguous, including empty helper calls.
    fn operands(&self, span: OperandSpan) -> OperandSpan {
        OperandSpan {
            first: self.new.operands.first + (span.first - self.old.operands.first),
            ..span
        }
    }
    /// Empty branches can start at the end of this function's interval.
    fn block(&self, span: StatementSpan) -> StatementSpan {
        let index = self.new.statements.first.index + (span.first.index - self.old.statements.first.index);
        StatementSpan { first: StmtId { index }, ..span }
    }
    /// Translate every structural edge. No source-local ID survives.
    fn statement(&self, s: ProgramStatement, functions: &[Option<FunctionId>]) -> Result<ProgramStatement> {
        use ProgramStatement::*;
        Ok(match s {
            Call { function, args } => Call {
                function: mapped(functions, function.index)?,
                args: self.operands(args),
            },
            Let { local, initializer } => Let {
                local: self.local(local),
                initializer: Option::<ExprId>::from(initializer).map(|v| self.expr(v)).into(),
            },
            Borrow { local, source } => Borrow {
                local: self.local(local),
                source: self.expr(source),
            },
            Capture { local, value } => Capture {
                local: self.local(local),
                value: self.expr(value),
            },
            Store { destination, value } => Store {
                destination: self.expr(destination),
                value: self.expr(value),
            },
            Return(v) => Return(Option::<ExprId>::from(v).map(|v| self.expr(v)).into()),
            If { condition, then_block, else_block } => If {
                condition: self.expr(condition),
                then_block: self.block(then_block),
                else_block: self.block(else_block),
            },
            While { condition, body } => While {
                condition: self.expr(condition),
                body: self.block(body),
            },
            Break | Continue | Discard => s,
        })
    }
}

/// Missing entries must never silently resolve to the first declaration.
fn mapped<T: Copy>(map: &[Option<T>], index: u32) -> Result<T> {
    map.get(index as usize)
        .copied()
        .flatten()
        .ok_or_else(|| CompileError::Invalid("missing selected declaration".into()))
}

/// Resources from both stages share one declaration ordinal space before
/// selecting the entry and removing unreachable rows.
const MODULE_RESOURCES: usize = 2 * crate::render::shader::BindingLimits::profile(cfg!(feature = "extended-rendering")).total() as usize;

/// Map from each complete module declaration to its retained ID if reachable.
struct Selection<'a> {
    /// Post-optimization generation, still in source order.
    src: &'a ProgramTables,
    /// Sole owner of all retained rows and the selected name.
    dst: ProgramTables,
    /// Dependency-ordered semantic type ID map.
    types: Vec<Option<TypeId>>,
    /// Selected resources keep their original relative order.
    resources: [Option<u32>; MODULE_RESOURCES],
    /// Call sites can only refer to already emitted functions.
    functions: [Option<FunctionId>; MAX_DECLARATIONS],
}
impl Selection<'_> {
    /// Seed from all occurrences including unconstrained temporaries, then
    /// close transitively through arrays and structures in one reverse pass.
    fn declarations(&mut self, order: &[usize]) -> Result<()> {
        let t = self.src;
        let mut used = Vec::new();
        reserve(&mut used, t.types.len())?;
        used.resize(t.types.len(), false);
        let mut resources = [false; MODULE_RESOURCES];
        for &index in order {
            let f = t.functions[index];
            used[f.result_type.index as usize] = true;
            for l in t.declarations(f.locals) {
                used[l.type_id.index as usize] = true;
            }
            for e in expressions(t, f) {
                used[e.type_id.index as usize] = true;
                if let ProgramExprKind::Resource(r) = e.kind {
                    resources[r.index as usize] = true;
                }
            }
        }
        for (i, ty) in t.types.iter().enumerate().rev() {
            if !used[i] {
                continue;
            }
            match ty.kind {
                ProgramType::Array { element_type, .. } => used[element_type.index as usize] = true,
                ProgramType::Struct { fields, .. } => {
                    for member in t.members(fields) {
                        used[member.type_id.index as usize] = true;
                    }
                }
                _ => {}
            }
        }
        reserve(&mut self.types, t.types.len())?;
        for (&active, &ty) in used.iter().zip(&t.types) {
            if !active {
                self.types.push(None);
                continue;
            }
            let kind = match ty.kind {
                ProgramType::Array { element_type, count, stride } => ProgramType::Array {
                    element_type: mapped(&self.types, element_type.index)?,
                    count,
                    stride,
                },
                ProgramType::Struct { fields, symbol_ordinal } => {
                    let first = reserve(&mut self.dst.fields, fields.count as usize)?;
                    for &field in t.members(fields) {
                        self.dst.fields.push(ProgramField {
                            type_id: mapped(&self.types, field.type_id.index)?,
                            ..field
                        });
                    }
                    ProgramType::Struct {
                        fields: FieldSpan { first, ..fields },
                        symbol_ordinal,
                    }
                }
                kind => kind,
            };
            let index = push(&mut self.dst.types, ProgramTypeInfo { kind, ..ty })?;
            self.types.push(Some(TypeId { index }));
        }
        for (i, &r) in t.resources.iter().enumerate() {
            if resources[i] {
                let row = ProgramResource {
                    type_id: mapped(&self.types, r.type_id.index)?,
                    ..r
                };
                self.resources[i] = Some(push(&mut self.dst.resources, row)?);
            }
        }
        Ok(())
    }

    /// Move a whole body without allocating any per-expression remapping
    /// arrays. Structural intervals are disjoint even across nested blocks.
    fn function(&mut self, i: usize) -> Result<FunctionId> {
        use ProgramExprKind::*;
        let src = self.src;
        let old = src.functions[i];
        let d = &mut self.dst;
        let mut new = old;
        new.result_type = mapped(&self.types, old.result_type.index)?;
        new.locals.first.index = reserve(&mut d.locals, old.locals.count as usize)?;
        new.operands.first = reserve(&mut d.operands, old.operands.count as usize)?;
        new.expressions.first.index = reserve(&mut d.expressions, old.expressions.count as usize)?;
        new.statements.first.index = reserve(&mut d.statements, old.statements.count as usize)?;
        let m = Move { old, new };
        new.body = m.block(old.body);
        for &local in src.declarations(old.locals) {
            d.locals.push(ProgramLocal {
                type_id: mapped(&self.types, local.type_id.index)?,
                ..local
            });
        }
        d.operands.extend(src.arguments(old.operands).iter().map(|&id| m.expr(id)));
        for &expr in expressions(src, old) {
            let kind = match expr.kind {
                Literal(_) => expr.kind,
                Local(id) => Local(m.local(id)),
                Resource(id) => Resource(ResourceId {
                    index: mapped(&self.resources, id.index)?,
                    element: id.element,
                }),
                Field { base, member } => Field { base: m.expr(base), member },
                Swizzle { base, lanes, count } => Swizzle { base: m.expr(base), lanes, count },
                Index { base, index, count } => Index {
                    base: m.expr(base),
                    index: m.expr(index),
                    count,
                },
                Unary { op, operand } => Unary { op, operand: m.expr(operand) },
                Binary { op, left, right } => Binary {
                    op,
                    left: m.expr(left),
                    right: m.expr(right),
                },
                Construct(args) => Construct(m.operands(args)),
                Call { function, args } => Call {
                    function: mapped(&self.functions, function.index)?,
                    args: m.operands(args),
                },
                Builtin { op, args } => Builtin { op, args: m.operands(args) },
            };
            d.expressions.push(ProgramExpression {
                kind,
                type_id: mapped(&self.types, expr.type_id.index)?,
                ..expr
            });
        }
        for &s in src.block(old.statements) {
            d.statements.push(m.statement(s, &self.functions)?);
        }
        let id = FunctionId { index: push(&mut d.functions, new)? };
        self.functions[i] = Some(id);
        Ok(id)
    }
}

/// Release all inactive rows before publishing the frozen owner.
pub(super) fn freeze(src: &ProgramTables, index: usize, stage: GpuShaderStage, name: &str) -> Result<Program> {
    let mut order = Vec::new();
    reserve(&mut order, src.functions.len())?;
    visit(src, index, &mut [false; MAX_DECLARATIONS], &mut order);
    let mut selection = Selection {
        src,
        dst: ProgramTables::default(),
        types: Vec::new(),
        resources: [None; MODULE_RESOURCES],
        functions: [None; MAX_DECLARATIONS],
    };
    selection.declarations(&order)?;
    for i in order {
        selection.function(i)?;
    }
    let entry = mapped(&selection.functions, count(index)?)?;
    reserve(&mut selection.dst.strings, name.len())?;
    selection.dst.strings.extend_from_slice(name.as_bytes());
    Program::new(selection.dst, stage, entry, count(src.functions.len())?)
}
