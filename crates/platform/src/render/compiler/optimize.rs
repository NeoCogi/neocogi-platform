//! Rewrite immutable checked occurrences into a fresh generation. Type,
//! resource and function identities remain fixed until selection. Expression,
//! local, statement and operand IDs always belong to just one generation.
use super::{
    arena::{count, push, append, reserve},
    CompileError,
};
use neocogi_platform_contracts::render::shader::{access, ast::ProgramTables, ir::*};
use ProgramExprKind as E;
use ProgramStatement as S;

#[cfg(feature = "extended-rendering")]
mod outputs;
#[cfg(feature = "extended-rendering")]
mod textures;
#[cfg(feature = "extended-rendering")]
use super::ir::Function;

/// Limits additional IR work, independent of source size and helper-call fanout.
pub(super) const EXPANSION_BUDGET: usize = 65_536;
/// Deep or large helpers retain ordinary calls rather than expanding exponentially.
pub(super) const MAX_DEPTH: usize = 8;
/// Guarding a lexical suffix adds one nested block to the emitted program.
/// Limit active guards across expanded bodies even for long, flat source.
#[cfg(feature = "extended-rendering")]
const MAX_RETURN_GUARDS: usize = 64;
/// Small helpers cover projection/selection utilities without duplicating large algorithms.
pub(super) const MAX_HELPER_COST: usize = 512;
/// Work charged at each inline site, independent of table capacity.
pub(super) fn cost(f: &ProgramFunction) -> usize {
    f.expressions.count as usize + f.statements.count as usize + 4 * f.locals.count as usize + 8
}

/// Lowering propagates allocation and length failures to the request.
type Result<T> = std::result::Result<T, CompileError>;

/// A lowered expression's statements execute at the exact evaluation site.
/// A short-circuit child or loop condition owns its own prefix.
type Lowered = (Vec<S>, ExprId);

/// Only a nontrivial expanded helper needs an early return flag.
#[derive(Clone, Copy)]
struct Exit {
    /// Mutable scalar set by each return.
    returned: LocalId,
    /// Mutable result copied before setting the flag for a value helper.
    result: Option<LocalId>,
}

/// All value locals in an expansion are consecutive, including shadowed and
/// unused declarations. Specialized texture parameters occupy no value slots.
#[derive(Clone, Copy)]
struct Scope {
    /// Original range including the callee's parameters.
    source: LocalSpan,
    /// Absolute destination of its first local in the caller.
    first: LocalId,
    /// Expanded helpers can borrow stable arguments.
    expanded: bool,
    /// Nontrivial expanded returns branch around the rest of the helper.
    exit: Option<Exit>,
    /// Original parameter positions bound to concrete resources in this expansion.
    #[cfg(feature = "extended-rendering")]
    textures: u16,
    /// Start of the corresponding run in `Rewrite::bindings`.
    #[cfg(feature = "extended-rendering")]
    first_binding: usize,
}
impl Scope {
    /// Discard this mapping on return from the expansion.
    fn local(self, id: LocalId) -> LocalId {
        let offset = id.index - self.source.first.index;
        debug_assert!(offset < self.source.count);
        #[cfg(feature = "extended-rendering")]
        let offset = offset - self.preceding_textures(offset);
        LocalId { index: self.first.index + offset }
    }
}

/// Checked source nesting is bounded. This query never follows a call.
fn returns(t: &ProgramTables, s: S) -> bool {
    match s {
        S::Return(_) => true,
        S::If { then_block, else_block, .. } => t.block(then_block).iter().chain(t.block(else_block)).any(|x| returns(t, *x)),
        S::While { body, .. } => t.block(body).iter().any(|x| returns(t, *x)),
        _ => false,
    }
}

/// Extend an evaluation prefix, retaining its original order.
fn extend(dst: &mut Vec<S>, more: Vec<S>) -> Result<()> {
    append(dst, more)?;
    Ok(())
}

/// A pass borrows the source for its entire lifetime. No destructor or
/// error path can publish partially rewritten rows.
struct Rewrite<'a> {
    /// All source declarations including inactive functions, in authored order.
    src: &'a ProgramTables,
    /// Private destination whose structural tables start empty.
    dst: ProgramTables,
    /// Whether a type can benefit from immutable aggregate borrowing.
    aggregate: Vec<bool>,
    /// Scalar boolean ID shared by synthetic loop and return guards.
    boolean: TypeId,
    /// Shared inline work budget across the complete module.
    remaining: usize,
    /// Number of inlined helper frames currently active.
    depth: usize,
    /// Absolute base of the outer function, used to derive local ordinals.
    base: u32,
    /// Populated only during the source pass that converts writable
    /// arguments into value inputs and a single result structure.
    #[cfg(feature = "extended-rendering")]
    signatures: &'a [Function],
    /// Optional expansion is disabled on a retry after loss of uniformity.
    #[cfg(feature = "extended-rendering")]
    inline_aggregates: bool,
    /// Concrete texture arguments of active expansions, in formal order.
    #[cfg(feature = "extended-rendering")]
    bindings: Vec<ResourceId>,
    /// While copying an uninstantiated definition, preserve its calls. All
    /// reachable instances are expanded from the original source instead.
    #[cfg(feature = "extended-rendering")]
    template: bool,
    /// Lexical suffixes enclosing the current statement, including outer helpers.
    #[cfg(feature = "extended-rendering")]
    return_guards: usize,
}

/// Copy only declaration tables. Their internal references continue to
/// identify the same rows, even for nominally distinct equal layouts.
fn declarations<T: Copy>(src: &[T]) -> Result<Vec<T>> {
    let mut out = Vec::new();
    reserve(&mut out, src.len())?;
    out.extend_from_slice(src);
    Ok(out)
}

/// Charge the original helper exactly once per expansion. Never use
/// allocation sizes, argument slot counts or rewritten costs for admission.
pub(super) fn run(src: &ProgramTables) -> Result<ProgramTables> {
    rewrite(src, true)
}

/// The retry still specializes opaque arguments under the original limits.
pub(super) fn rewrite(src: &ProgramTables, inline_aggregates: bool) -> Result<ProgramTables> {
    rebuild(
        src,
        inline_aggregates,
        #[cfg(feature = "extended-rendering")]
        &[],
    )
}

/// Normalize call sites before analyzing control or selecting any entry.
/// No inlining or texture substitution is allowed in this pass.
#[cfg(feature = "extended-rendering")]
pub(super) fn normalize_outputs(src: &ProgramTables, functions: &[Function]) -> Result<ProgramTables> {
    rebuild(src, false, functions)
}

/// Rebuild all ownership spans and retain original function identities.
fn rebuild(src: &ProgramTables, inline_aggregates: bool, #[cfg(feature = "extended-rendering")] signatures: &[Function]) -> Result<ProgramTables> {
    #[cfg(not(feature = "extended-rendering"))]
    let _ = inline_aggregates;
    let mut dst = ProgramTables {
        types: declarations(&src.types)?,
        fields: declarations(&src.fields)?,
        resources: declarations(&src.resources)?,
        ..Default::default()
    };
    let bool_kind = ProgramType::Scalar(ProgramScalar::Bool);
    let boolean = TypeId {
        index: match src.types.iter().position(|t| t.kind == bool_kind) {
            Some(i) => count(i)?,
            None => push(
                &mut dst.types,
                ProgramTypeInfo {
                    kind: bool_kind,
                    alignment: 4,
                    byte_len: 4,
                },
            )?,
        },
    };
    let mut aggregate = Vec::new();
    reserve(&mut aggregate, dst.types.len())?;
    for ty in &dst.types {
        aggregate.push(match ty.kind {
            ProgramType::Array { .. } | ProgramType::Matrix { .. } => true,
            ProgramType::Struct { fields, .. } => src.members(fields).iter().any(|f| aggregate[f.type_id.index as usize]),
            _ => false,
        });
    }
    let mut r = Rewrite {
        src,
        dst,
        aggregate,
        boolean,
        remaining: EXPANSION_BUDGET,
        depth: 0,
        base: 0,
        #[cfg(feature = "extended-rendering")]
        signatures,
        #[cfg(feature = "extended-rendering")]
        inline_aggregates,
        #[cfg(feature = "extended-rendering")]
        bindings: Vec::new(),
        #[cfg(feature = "extended-rendering")]
        template: false,
        #[cfg(feature = "extended-rendering")]
        return_guards: 0,
    };
    for &f in &src.functions {
        r.function(f)?;
    }
    Ok(r.dst)
}

impl Rewrite<'_> {
    /// Rebuild the four contiguous ownership ranges from their actual cursors.
    fn function(&mut self, mut f: ProgramFunction) -> Result<()> {
        #[cfg(feature = "extended-rendering")]
        {
            self.template = !self.signatures.is_empty() || self.has_textures(f);
        }
        self.base = count(self.dst.locals.len())?;
        let s = count(self.dst.statements.len())?;
        let x = count(self.dst.expressions.len())?;
        let o = count(self.dst.operands.len())?;
        let scope = self.bind(f.locals, false)?;
        let body = self.block(self.src.block(f.body), scope)?;
        f.body = self.statements(body)?;
        f.locals = LocalSpan {
            first: scope.first,
            count: count(self.dst.locals.len())? - self.base,
        };
        f.statements = StatementSpan {
            first: StmtId { index: s },
            count: count(self.dst.statements.len())? - s,
        };
        f.expressions = ExprSpan {
            first: ExprId { index: x },
            count: count(self.dst.expressions.len())? - x,
        };
        f.operands = OperandSpan {
            first: o,
            count: count(self.dst.operands.len())? - o,
        };
        push(&mut self.dst.functions, f)?;
        Ok(())
    }
    /// Original locals precede all expansion temporaries and retain their
    /// parameter bindings. Callees have no entry bindings.
    fn bind(&mut self, source: LocalSpan, expanded: bool) -> Result<Scope> {
        let first = LocalId {
            index: reserve(&mut self.dst.locals, source.count as usize)?,
        };
        #[cfg(feature = "extended-rendering")]
        let mut textures = 0u16;
        for &local in self.src.declarations(source) {
            #[cfg(feature = "extended-rendering")]
            if expanded && matches!(self.src.kind(local.type_id), ProgramType::Texture { .. }) {
                textures |= 1 << local.symbol_ordinal;
                continue;
            }
            let symbol_ordinal = count(self.dst.locals.len())? - self.base;
            self.dst.locals.push(ProgramLocal { symbol_ordinal, ..local });
        }
        Ok(Scope {
            source,
            first,
            expanded,
            exit: None,
            #[cfg(feature = "extended-rendering")]
            textures,
            #[cfg(feature = "extended-rendering")]
            first_binding: self.bindings.len() - textures.count_ones() as usize,
        })
    }
    /// Synthesized declarations have no source name or interface binding.
    fn temporary(&mut self, type_id: TypeId, mutable: bool) -> Result<LocalId> {
        let symbol_ordinal = count(self.dst.locals.len())? - self.base;
        let row = ProgramLocal {
            type_id,
            mutable,
            symbol_ordinal,
            binding: None.into(),
        };
        Ok(LocalId { index: push(&mut self.dst.locals, row)? })
    }
    /// A new ID is required even for repeated reads of one declaration.
    fn emit(&mut self, kind: E, type_id: TypeId, runtime: Option<u8>) -> Result<ExprId> {
        let row = ProgramExpression {
            type_id,
            kind,
            runtime_operand: runtime.into(),
        };
        Ok(ExprId {
            index: push(&mut self.dst.expressions, row)?,
        })
    }
    /// Resolve types against the destination, never the source.
    fn local(&mut self, id: LocalId) -> Result<ExprId> {
        self.emit(E::Local(id), self.dst.locals[id.index as usize].type_id, None)
    }
    /// One occurrence of a synthetic control constant.
    fn boolean(&mut self, value: bool) -> Result<ExprId> {
        self.emit(E::Literal(ProgramLiteral::Bool(value)), self.boolean, None)
    }
    /// Invert a guard at its use site.
    fn negate(&mut self, operand: ExprId) -> Result<ExprId> {
        self.emit(E::Unary { op: ProgramUnary::Not, operand }, self.boolean, None)
    }
    /// Append a block after all nested blocks.
    fn statements(&mut self, body: Vec<S>) -> Result<StatementSpan> {
        let count = count(body.len())?;
        let first = StmtId {
            index: append(&mut self.dst.statements, body)?,
        };
        Ok(StatementSpan { first, count })
    }
    /// The empty else branch owns no rows.
    fn guard(&mut self, condition: ExprId, body: Vec<S>) -> Result<S> {
        let then_block = self.statements(body)?;
        let else_block = self.statements(Vec::new())?;
        Ok(S::If { condition, then_block, else_block })
    }
    /// Allocate the direct slots only after nested calls finish.
    fn arguments(&mut self, args: Vec<ExprId>) -> Result<OperandSpan> {
        let count = count(args.len())?;
        let first = append(&mut self.dst.operands, args)?;
        Ok(OperandSpan { first, count })
    }

    /// Lower all children in their original order before assigning spill
    /// locals. A later prefix forces earlier nonliteral values into bindings.
    /// Textures identify declarations and must never be materialized.
    fn operands(&mut self, ids: &[ExprId], scope: Scope, out: &mut Vec<S>) -> Result<Vec<ExprId>> {
        let mut lowered = Vec::new();
        reserve(&mut lowered, ids.len())?;
        for &id in ids {
            lowered.push(self.expression(id, scope)?);
        }
        let last = lowered.iter().rposition(|(prefix, _)| !prefix.is_empty());
        let mut args = Vec::new();
        reserve(&mut args, ids.len())?;
        for (i, (before, mut value)) in lowered.into_iter().enumerate() {
            extend(out, before)?;
            let e = self.dst.expression(value);
            if last.is_some_and(|l| i < l) && !matches!(e.kind, E::Literal(_)) && !matches!(self.dst.kind(e.type_id), ProgramType::Texture { .. }) {
                let local = self.temporary(e.type_id, false)?;
                let spill = if self.aggregate[e.type_id.index as usize] {
                    S::Borrow { local, source: value }
                } else {
                    S::Let { local, initializer: Some(value).into() }
                };
                // During normalization a later prefix can write back to
                // the root of an earlier aggregate operand. Own that value.
                #[cfg(feature = "extended-rendering")]
                let spill = if self.signatures.is_empty() { spill } else { S::Capture { local, value } };
                push(out, spill)?;
                value = self.local(local)?;
            }
            args.push(value);
        }
        Ok(args)
    }

    /// Preserve the runtime marker on the operation after rewriting children.
    fn expression(&mut self, id: ExprId, scope: Scope) -> Result<Lowered> {
        let t = self.src;
        let e = t.expression(id);
        let mut out = Vec::new();
        let kind = match e.kind {
            #[cfg(feature = "extended-rendering")]
            E::Local(local) if scope.is_texture(local) => {
                let r = self.binding(scope, local);
                return Ok((out, self.emit(E::Resource(r), t.resources[r.index as usize].type_id, None)?));
            }
            E::Local(local) => E::Local(scope.local(local)),
            E::Literal(_) | E::Resource(_) => e.kind,
            E::Field { base, member } => {
                let (before, base) = self.expression(base, scope)?;
                out = before;
                E::Field { base, member }
            }
            E::Swizzle { base, lanes, count } => {
                let (before, base) = self.expression(base, scope)?;
                out = before;
                E::Swizzle { base, lanes, count }
            }
            E::Unary { op, operand } => {
                let (before, operand) = self.expression(operand, scope)?;
                out = before;
                E::Unary { op, operand }
            }
            E::Index { base, index, count } => {
                let pair = self.operands(&[base, index], scope, &mut out)?;
                E::Index { base: pair[0], index: pair[1], count }
            }
            E::Binary { op, left, right } if matches!(op, ProgramBinary::And | ProgramBinary::Or) => {
                let (before, left) = self.expression(left, scope)?;
                out = before;
                let (mut branch, right) = self.expression(right, scope)?;
                if !branch.is_empty() {
                    let local = self.temporary(e.type_id, true)?;
                    push(&mut out, S::Let { local, initializer: Some(left).into() })?;
                    push(
                        &mut branch,
                        S::Store {
                            destination: self.local(local)?,
                            value: right,
                        },
                    )?;
                    let test = self.local(local)?;
                    let condition = if op == ProgramBinary::And { test } else { self.negate(test)? };
                    push(&mut out, self.guard(condition, branch)?)?;
                    return Ok((out, self.local(local)?));
                }
                E::Binary { op, left, right }
            }
            E::Binary { op, left, right } => {
                let pair = self.operands(&[left, right], scope, &mut out)?;
                E::Binary { op, left: pair[0], right: pair[1] }
            }
            E::Construct(args) => {
                let values = self.operands(t.arguments(args), scope, &mut out)?;
                E::Construct(self.arguments(values)?)
            }
            E::Builtin { op, args } => {
                let values = self.operands(t.arguments(args), scope, &mut out)?;
                E::Builtin { op, args: self.arguments(values)? }
            }
            E::Call { function, args } => {
                let f = t.functions[function.index as usize];
                #[cfg(feature = "extended-rendering")]
                if self.has_outputs(function) {
                    let (body, value) = self.output_call(function, args, scope)?;
                    return Ok((body, value.expect("checked value call")));
                }
                #[cfg(feature = "extended-rendering")]
                if !self.template && self.has_textures(f) {
                    let (before, value) = self.specialize(f, t.arguments(args), scope)?;
                    return Ok((before, value.expect("checked value call")));
                }
                let values = self.operands(t.arguments(args), scope, &mut out)?;
                let charge = cost(&f);
                let expand = self.depth < MAX_DEPTH
                    && charge <= MAX_HELPER_COST
                    && charge <= self.remaining
                    && t.kind(f.result_type) != ProgramType::Void
                    && t.declarations(f.locals)[..f.parameter_count as usize]
                        .iter()
                        .any(|p| self.aggregate[p.type_id.index as usize]);
                #[cfg(feature = "extended-rendering")]
                let expand = expand && self.inline_aggregates && self.optional_expansion_fits(f);
                if expand {
                    self.remaining -= charge;
                    let result = self.expand(f, values, &mut out)?.expect("checked aggregate call");
                    return Ok((out, result));
                }
                E::Call { function, args: self.arguments(values)? }
            }
        };
        Ok((out, self.emit(kind, e.type_id, e.runtime_operand.into())?))
    }

    /// Inline only helpers admitted by the shared budget. Scoped parameters
    /// of value type get one fresh local and one eager binding. Results escape
    /// only after the caller's result has been established.
    fn expand(&mut self, f: ProgramFunction, args: Vec<ExprId>, out: &mut Vec<S>) -> Result<Option<ExprId>> {
        let mut scope = self.bind(f.locals, true)?;
        for (i, value) in args.into_iter().enumerate() {
            let local = LocalId { index: scope.first.index + count(i)? };
            let aggregate = self.aggregate[self.dst.expression(value).type_id.index as usize];
            push(
                out,
                if aggregate {
                    S::Borrow { local, source: value }
                } else {
                    S::Let { local, initializer: Some(value).into() }
                },
            )?;
        }
        let stmts = self.src.block(f.body);
        self.depth += 1;
        let result = if let Some((&S::Return(value), prefix)) = stmts.split_last()
            && let Some(id) = Option::<ExprId>::from(value)
            && prefix.iter().all(|s| matches!(s, S::Let { .. } | S::Store { .. }))
        {
            extend(out, self.block(prefix, scope)?)?;
            let (before, value) = self.expression(id, scope)?;
            extend(out, before)?;
            Some(value)
        } else {
            let returned = self.temporary(self.boolean, true)?;
            push(
                out,
                S::Let {
                    local: returned,
                    initializer: Some(self.boolean(false)?).into(),
                },
            )?;
            let result = if cfg!(feature = "extended-rendering") && self.src.kind(f.result_type) == ProgramType::Void {
                None
            } else {
                let local = self.temporary(f.result_type, true)?;
                push(out, S::Let { local, initializer: None.into() })?;
                Some(local)
            };
            scope.exit = Some(Exit { returned, result });
            extend(out, self.block(stmts, scope)?)?;
            result.map(|id| self.local(id)).transpose()?
        };
        self.depth -= 1;
        Ok(result)
    }

    /// Capture the complete value before evaluating later store operands.
    fn capture(&mut self, value: ExprId, out: &mut Vec<S>) -> Result<ExprId> {
        let local = self.temporary(self.dst.expression(value).type_id, false)?;
        push(out, S::Capture { local, value })?;
        self.local(local)
    }

    /// A write target must retain its mutable root. Index computations may
    /// have prefixes even when the rewritten index is a literal constant.
    fn lvalue(&mut self, id: ExprId, scope: Scope, out: &mut Vec<S>) -> Result<ExprId> {
        let row = self.src.expression(id);
        let kind = match row.kind {
            E::Local(id) => E::Local(scope.local(id)),
            E::Field { base, member } => E::Field {
                base: self.lvalue(base, scope, out)?,
                member,
            },
            E::Swizzle { base, lanes, count } => E::Swizzle {
                base: self.lvalue(base, scope, out)?,
                lanes,
                count,
            },
            E::Index { base, index, count } => {
                let base = self.lvalue(base, scope, out)?;
                let (before, index) = self.expression(index, scope)?;
                extend(out, before)?;
                let index = if access::constant_index(&self.dst, index).is_some() {
                    index
                } else {
                    self.capture(index, out)?
                };
                E::Index { base, index, count }
            }
            _ => unreachable!("checked assignment path"),
        };
        self.emit(kind, row.type_id, row.runtime_operand.into())
    }

    /// Lower one lexical block. Every eager prefix stays with its expression.
    /// Conditional returns guard the complete remaining lexical suffix.
    fn block(&mut self, stmts: &[S], scope: Scope) -> Result<Vec<S>> {
        let t = self.src;
        let mut out = Vec::new();
        // Repeated early returns split this slice into disjoint blocks.
        // Reserving every remaining suffix would retain quadratic capacity.
        if scope.exit.is_none() {
            reserve(&mut out, stmts.len())?;
        }
        for (i, &s) in stmts.iter().enumerate() {
            match s {
                S::Let { local, initializer } => {
                    let original = Option::<ExprId>::from(initializer);
                    let initializer = if let Some(id) = original {
                        let (before, value) = self.expression(id, scope)?;
                        extend(&mut out, before)?;
                        Some(value)
                    } else {
                        None
                    };
                    let borrow = scope.expanded
                        && !t.locals[local.index as usize].mutable
                        && original.and_then(|id| access::path(t, id)).is_some_and(|p| match p.root {
                            access::Root::Uniform(_) => true,
                            access::Root::Local(id) => !t.locals[id.index as usize].mutable,
                        });
                    let local = scope.local(local);
                    push(
                        &mut out,
                        if borrow {
                            S::Borrow { local, source: initializer.unwrap() }
                        } else {
                            S::Let { local, initializer: initializer.into() }
                        },
                    )?;
                }
                #[cfg(feature = "extended-rendering")]
                S::Capture { local, value } => {
                    let (before, value) = self.expression(value, scope)?;
                    extend(&mut out, before)?;
                    push(&mut out, S::Capture { local: scope.local(local), value })?;
                }
                #[cfg(not(feature = "extended-rendering"))]
                S::Capture { .. } => unreachable!("no compact source captures"),
                S::Borrow { .. } => unreachable!("a borrow can only be introduced during expansion"),
                S::Store { destination, value } => {
                    let (before, value) = self.expression(value, scope)?;
                    extend(&mut out, before)?;
                    let guarded = access::path(t, destination).expect("checked write path").guarded;
                    let value = if guarded { self.capture(value, &mut out)? } else { value };
                    let destination = self.lvalue(destination, scope, &mut out)?;
                    push(&mut out, S::Store { destination, value })?;
                }
                S::Call { function, args } => {
                    #[cfg(feature = "extended-rendering")]
                    {
                        let f = t.functions[function.index as usize];
                        if self.has_outputs(function) {
                            let (body, value) = self.output_call(function, args, scope)?;
                            debug_assert!(value.is_none());
                            extend(&mut out, body)?;
                        } else if !self.template && self.has_textures(f) {
                            let (body, value) = self.specialize(f, t.arguments(args), scope)?;
                            debug_assert!(value.is_none());
                            extend(&mut out, body)?;
                        } else {
                            let values = self.operands(t.arguments(args), scope, &mut out)?;
                            push(&mut out, S::Call { function, args: self.arguments(values)? })?;
                        }
                    }
                    #[cfg(not(feature = "extended-rendering"))]
                    {
                        let _ = (function, args);
                        return Err(CompileError::Unavailable);
                    }
                }
                S::Return(value) => {
                    let value = if let Some(id) = Option::<ExprId>::from(value) {
                        let (before, value) = self.expression(id, scope)?;
                        extend(&mut out, before)?;
                        Some(value)
                    } else {
                        None
                    };
                    if let Some(exit) = scope.exit {
                        if let Some(result) = exit.result {
                            push(
                                &mut out,
                                S::Store {
                                    destination: self.local(result)?,
                                    value: value.expect("expanded nonvoid helper"),
                                },
                            )?;
                        }
                        push(
                            &mut out,
                            S::Store {
                                destination: self.local(exit.returned)?,
                                value: self.boolean(true)?,
                            },
                        )?;
                    } else {
                        push(&mut out, S::Return(value.into()))?;
                    }
                }
                S::If { condition, then_block, else_block } => {
                    let (before, condition) = self.expression(condition, scope)?;
                    extend(&mut out, before)?;
                    let yes = self.block(t.block(then_block), scope)?;
                    let then_block = self.statements(yes)?;
                    let no = self.block(t.block(else_block), scope)?;
                    let else_block = self.statements(no)?;
                    push(&mut out, S::If { condition, then_block, else_block })?;
                }
                S::While { condition, body } => {
                    // Keep the condition prefix inside the loop, so Continue
                    // executes it again. An early return bypasses that work.
                    let (prefix, test) = self.expression(condition, scope)?;
                    #[cfg(feature = "extended-rendering")]
                    if !self.signatures.is_empty() && prefix.is_empty() {
                        // Preserve a mandatory first iteration and explicit
                        // exit edges until output assignment is checked.
                        let body = self.block(t.block(body), scope)?;
                        push(
                            &mut out,
                            S::While {
                                condition: test,
                                body: self.statements(body)?,
                            },
                        )?;
                        continue;
                    }
                    let mut before = Vec::new();
                    if let Some(exit) = scope.exit {
                        let value = self.local(exit.returned)?;
                        push(&mut before, self.break_if(value)?)?;
                    }
                    extend(&mut before, prefix)?;
                    let inverted = self.negate(test)?;
                    push(&mut before, self.break_if(inverted)?)?;
                    extend(&mut before, self.block(t.block(body), scope)?)?;
                    let body = self.statements(before)?;
                    push(&mut out, S::While { condition: self.boolean(true)?, body })?;
                }
                S::Discard => {
                    // A caller may still have a lexical suffix when the callee
                    // terminates on every path. Keep it outside the kill block.
                    if let Some(exit) = scope.exit {
                        let returned = self.local(exit.returned)?;
                        let active = self.negate(returned)?;
                        let mut body = Vec::new();
                        push(&mut body, s)?;
                        push(&mut out, self.guard(active, body)?)?;
                    } else {
                        push(&mut out, s)?;
                    }
                }
                S::Break | S::Continue => {
                    push(&mut out, s)?;
                }
            }
            if let Some(exit) = scope.exit
                && returns(t, s)
            {
                let suffix = &stmts[i + 1..];
                if !suffix.is_empty() {
                    // Check before descending. Successive guards must enclose
                    // each other so later statements can see earlier locals.
                    #[cfg(feature = "extended-rendering")]
                    {
                        if self.return_guards >= MAX_RETURN_GUARDS {
                            return Err(CompileError::Invalid("expanded helper exceeds the nested return guard limit".into()));
                        }
                        self.return_guards += 1;
                    }
                    let flag = self.local(exit.returned)?;
                    let condition = self.negate(flag)?;
                    let suffix = self.block(suffix, scope)?;
                    #[cfg(feature = "extended-rendering")]
                    {
                        self.return_guards -= 1;
                    }
                    push(&mut out, self.guard(condition, suffix)?)?;
                }
                break;
            }
        }
        Ok(out)
    }

    /// Use a distinct break statement for every loop guard.
    fn break_if(&mut self, condition: ExprId) -> Result<S> {
        let mut body = Vec::new();
        push(&mut body, S::Break)?;
        self.guard(condition, body)
    }
}

/// Expanding the coordinate must actually take place without materializing the texture.
#[test]
fn expanded_sample_keeps_opaque_resource_out_of_locals() {
    let source = "(module (texture image fragment 0)
        (fn uv ((m mat2)) (returns vec2) (return (index m 0)))
        (fragment fs () (returns vec4 (location 0))
          (return (sample image (uv (mat2 (vec2 0.5) (vec2 0.0)))))))";

    let checked = super::ir::Module::validate(&super::syntax::parse(source).unwrap()).unwrap();
    let original = checked.rows.functions[1].locals.count;
    let rows = run(&checked.rows).unwrap();
    let entry = rows.functions[1];
    let start = entry.expressions.first.index as usize;
    assert!(entry.locals.count > original);
    assert!(
        !rows.expressions[start..start + entry.expressions.count as usize]
            .iter()
            .any(|e| matches!(e.kind, E::Call { .. }))
    );
    assert!(
        rows.declarations(entry.locals)
            .iter()
            .all(|local| !matches!(rows.kind(local.type_id), ProgramType::Texture { .. }))
    );
}
