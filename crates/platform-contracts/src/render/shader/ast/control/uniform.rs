//! Extended fragment uniformity. Summarize a helper once in terms of
//! its formal arguments. A caller substitutes its own dependency sets,
//! including any local loop-carried writes, without expanding the callee.
use super::*;
use ProgramExprKind as E;
use ProgramStatement as S;

/// Bits 0..15 are formal parameters. Entry inputs and unproven values
/// carry the top bit. Remaining bits name whole mutable locals.
const VARYING: u32 = 1 << 31;
/// Bounded per-function dataflow. Additional mutable values are unknown.
const MUTABLE: u32 = 0x7fff_0000;

/// Evaluate a set of local dependencies once per referenced slot.
fn each_slot(mut set: u32, mut visit: impl FnMut(usize)) {
    set = (set & MUTABLE) >> 16;
    while set != 0 {
        visit(set.trailing_zeros() as usize);
        set &= set - 1;
    }
}

/// Dependencies of all possible writes, including controlling predicates.
/// A varying write to one member conservatively affects the whole aggregate.
#[derive(Default)]
struct Writes([u32; 15]);

impl Writes {
    /// Add one data or control edge to all affected mutable values.
    fn add(&mut self, affected: u32, dependencies: u32) {
        each_slot(affected, |i| self.0[i] |= dependencies);
    }

    /// Compute the transitive inputs of a result. Self edges and cycles
    /// between counters are uniform unless fed by a varying source.
    fn resolve(&self, mut deps: u32) -> u32 {
        let mut seen = 0;
        while deps & MUTABLE & !seen != 0 {
            let next = deps & MUTABLE & !seen;
            seen |= next;
            each_slot(next, |i| deps |= self.0[i]);
        }
        deps & !MUTABLE
    }
}

/// One postorder summary. An unconditional exit has a flag and zero
/// dependencies. Return, discard and loop control rejoin at different sites.
#[derive(Default, Clone, Copy)]
struct Paths {
    /// Potential effects, independent of the controlling value.
    effects: Flow,
    /// Expression result, or union of the block's return values.
    value: u32,
    /// Conditions that must be uniform for a derivative to execute.
    required: u32,
    /// Conditions that can take a return or discard edge.
    exit: u32,
    /// Subset of exits that also terminate the caller.
    kill: u32,
    /// Conditions that can skip the rest of a loop iteration.
    jump: u32,
    /// Local slots written on any path, including partial writes.
    writes: u32,
}

impl Paths {
    /// Start with a pure expression.
    fn pure(value: u32) -> Self {
        Self { value, ..Self::default() }
    }

    /// Discard only the computed result. Preserve evaluated side effects.
    fn evaluated(self) -> Self {
        Self { value: 0, ..self }
    }

    /// Sibling paths are alternatives. A return on one does not guard
    /// evaluation of the other.
    fn union(self, other: Self) -> Self {
        Self {
            effects: Flow(self.effects.0 | other.effects.0),
            value: self.value | other.value,
            required: self.required | other.required,
            exit: self.exit | other.exit,
            kill: self.kill | other.kill,
            jump: self.jump | other.jump,
            writes: self.writes | other.writes,
        }
    }

    /// Add a predicate to observable effects in the controlled region.
    fn under(mut self, control: u32, writes: &mut Writes) -> Self {
        if self.effects.contains(Flow::DERIVATIVE) {
            self.required |= control;
        }
        if self.effects.contains(Flow::EXIT) {
            self.exit |= control;
        }
        if self.effects.contains(Flow::DISCARD) {
            self.kill |= control;
        }
        if self.effects.contains(Flow::JUMP) {
            self.jump |= control;
        }
        writes.add(self.writes, control);
        self
    }

    /// The next operation executes only for invocations still active.
    fn then(self, next: Self, writes: &mut Writes) -> Self {
        self.union(next.under(self.exit | self.jump, writes))
    }

    /// Consume loop-local exits. Conditions, breaks and continues can
    /// change the set of invocations reaching the next test or iteration.
    fn repeat(mut self, condition: u32, writes: &mut Writes) -> Self {
        self = self.under(condition | self.exit | self.jump, writes);
        self.effects.0 &= !Flow::JUMP.0;
        self.jump = 0;
        self
    }
}

/// Local sources are indexed by semantic ID. V2 expression trees can
/// appear in any order relative to one another.
#[derive(Clone, Copy)]
enum Binding {
    /// Entry, parameter, mutable slot or unknown origin.
    Inputs(u32),
    /// An entry record is varying as a whole, but this direct member
    /// is the viewport's depth range and is identical across the draw.
    DepthMember(u32),
    /// An immutable local takes the dependencies of its initializer.
    Initializer(ExprId),
}

/// State for one program. The two independent validation passes each
/// construct their own instance from that generation's checked tables.
#[derive(Default)]
pub struct UniformControl {
    /// Final callee summaries with local dependencies eliminated.
    functions: Vec<Option<Paths>>,
}

impl UniformControl {
    /// Analyze a structurally checked function after all of its callees.
    /// Entry values can vary except for the viewport depth interval.
    pub fn function(&mut self, t: &ProgramTables, index: usize, entry: bool) -> Result<FunctionEffects> {
        let f = t.functions[index];
        if self.functions.is_empty() {
            self.functions = filled(t.functions.len(), None)?;
        }
        let mut body = Body::new(t, f, entry, &self.functions)?;
        let mut writes = Writes::default();
        for e in &t.expressions[f.expressions.first.index as usize..][..f.expressions.count as usize] {
            let paths = body.expression(e.kind, &mut writes)?;
            body.expressions.push(paths);
        }
        for &s in t.block(f.statements) {
            let paths = body.statement(s, &mut writes)?;
            body.statements.push(paths);
        }
        let paths = body.block(f.body, &mut writes);
        let required = writes.resolve(paths.required);
        require(required & VARYING == 0)?;
        let derivatives = paths.effects.contains(Flow::DERIVATIVE);
        let uses_discard = paths.effects.contains(Flow::DISCARD);
        // A return rejoins the caller but may select a different result.
        // Only discarded invocations are missing at the next call site.
        let kill = writes.resolve(paths.kill);
        let mut effects = if derivatives { Flow::DERIVATIVE } else { Flow::default() };
        if uses_discard {
            effects.0 |= Flow::DISCARD.0;
        }
        self.functions[index] = Some(Paths {
            effects,
            required,
            kill,
            exit: kill,
            value: writes.resolve(paths.value | paths.exit),
            ..Paths::default()
        });
        Ok(FunctionEffects { derivatives, uses_discard })
    }
}

/// Scratch storage for one function. All child edges point at checked
/// rows. No native stack depth depends on the shape of the program.
struct Body<'a> {
    /// Borrowed input generation.
    t: &'a ProgramTables,
    /// Contiguous ownership spans.
    f: ProgramFunction,
    /// Only earlier callees in dependency order have a summary.
    functions: &'a [Option<Paths>],
    /// Origin of each local, in function-local order.
    locals: Vec<Binding>,
    /// Postorder expression summaries.
    expressions: Vec<Paths>,
    /// Postorder statement summaries.
    statements: Vec<Paths>,
}

impl<'a> Body<'a> {
    /// Collect all declaration origins before reading expression rows.
    fn new(t: &'a ProgramTables, f: ProgramFunction, entry: bool, functions: &'a [Option<Paths>]) -> Result<Self> {
        let mut locals = filled(f.locals.count as usize, Binding::Inputs(VARYING))?;
        let mut mutable = 1u32 << 16;
        for (i, local) in t.declarations(f.locals).iter().enumerate() {
            if i < f.parameter_count as usize {
                if !entry {
                    locals[i] = Binding::Inputs(1 << i);
                } else if !local.mutable {
                    let range = Some(ProgramBinding::Builtin(ProgramBuiltinIo::DepthRange));
                    if Option::<ProgramBinding>::from(local.binding) == range {
                        locals[i] = Binding::Inputs(0);
                    } else if let ProgramType::Struct { fields, .. } = t.kind(local.type_id)
                        && let Some(j) = t.members(fields).iter().position(|m| Option::<ProgramBinding>::from(m.binding) == range)
                    {
                        locals[i] = Binding::DepthMember(j as u32);
                    }
                }
            } else if local.mutable && mutable < VARYING {
                locals[i] = Binding::Inputs(mutable);
                mutable <<= 1;
            }
        }
        for &s in t.block(f.statements) {
            let (id, source) = match s {
                S::Let { local, initializer } if !t.locals[local.index as usize].mutable => (local, Option::from(initializer)),
                S::Borrow { local, source } | S::Capture { local, value: source } => (local, Some(source)),
                _ => continue,
            };
            if let Some(id_expr) = source {
                locals[(id.index - f.locals.first.index) as usize] = Binding::Initializer(id_expr);
            }
        }
        let mut expressions = Vec::new();
        let mut statements = Vec::new();
        expressions.try_reserve_exact(f.expressions.count as usize).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        statements.try_reserve_exact(f.statements.count as usize).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        Ok(Self {
            t,
            f,
            functions,
            locals,
            expressions,
            statements,
        })
    }

    /// Translate a global expression ID to the current scratch row.
    fn offset(&self, id: ExprId) -> usize {
        (id.index - self.f.expressions.first.index) as usize
    }

    /// Fetch a previously analyzed child expression.
    fn expr(&self, id: ExprId) -> Paths {
        self.expressions[self.offset(id)]
    }

    /// An initializer encountered later in the storage order is unknown.
    fn local(&self, id: LocalId) -> u32 {
        match self.locals[(id.index - self.f.locals.first.index) as usize] {
            Binding::Inputs(value) => value,
            Binding::DepthMember(_) => VARYING,
            Binding::Initializer(e) => self.expressions.get(self.offset(e)).map_or(VARYING, |p| p.value),
        }
    }

    /// Eager evaluation of arguments always precedes a callee's effects.
    fn arguments(&self, span: OperandSpan, writes: &mut Writes) -> Paths {
        self.t.arguments(span).iter().fold(Paths::default(), |p, &id| p.then(self.expr(id), writes))
    }

    /// Substitute actual dependencies only for the formals used by
    /// each part of the summary. Unused arguments still execute.
    fn call(&self, id: FunctionId, span: OperandSpan, writes: &mut Writes) -> Result<Paths> {
        let mut call = self.functions[id.index as usize].ok_or(NC_E_INVALID_ARG)?;
        let inputs = |mask: u32| {
            let mut deps = mask & VARYING;
            for (i, &arg) in self.t.arguments(span).iter().enumerate() {
                if mask & (1 << i) != 0 {
                    deps |= self.expr(arg).value;
                }
            }
            deps
        };
        call.value = inputs(call.value);
        call.required = inputs(call.required);
        call.kill = inputs(call.kill);
        call.exit = call.kill;
        Ok(self.arguments(span, writes).evaluated().then(call, writes))
    }

    /// Reconstruct evaluation order for a single expression occurrence.
    fn expression(&self, kind: E, writes: &mut Writes) -> Result<Paths> {
        Ok(match kind {
            E::Literal(_) | E::Resource(_) => Paths::default(),
            E::Local(id) => Paths::pure(self.local(id)),
            E::Field { base, member }
                if matches!(self.t.expression(base).kind,E::Local(id) if
                    matches!(self.locals[(id.index - self.f.locals.first.index) as usize],Binding::DepthMember(i) if i == member.index)) =>
            {
                Paths::default()
            }
            E::Field { base, .. } | E::Swizzle { base, .. } | E::Unary { operand: base, .. } => self.expr(base),
            E::Index { base, index, .. } => self.expr(base).then(self.expr(index), writes),
            E::Binary { op, left, right } => {
                let a = self.expr(left);
                let mut b = self.expr(right);
                if matches!(op, ProgramBinary::And | ProgramBinary::Or) {
                    b = b.under(a.value, writes);
                }
                a.then(b, writes)
            }
            E::Construct(span) => self.arguments(span, writes),
            E::Call { function, args } => self.call(function, args, writes)?,
            E::Builtin { op, args } => {
                let mut p = self.arguments(args, writes);
                if requires_uniform_control(op) {
                    p = p.then(
                        Paths {
                            effects: Flow::DERIVATIVE,
                            ..Paths::pure(VARYING)
                        },
                        writes,
                    );
                } else if TextureOp::from_tag(op).is_some_and(|op| op != TextureOp::Dimensions) {
                    p.value = VARYING;
                }
                p
            }
        })
    }

    /// Sequence only direct siblings of this block.
    fn block(&self, span: StatementSpan, writes: &mut Writes) -> Paths {
        if span.count == 0 {
            return Paths::default();
        }
        let start = (span.first.index - self.f.statements.first.index) as usize;
        self.statements[start..][..span.count as usize]
            .iter()
            .fold(Paths::default(), |p, &s| p.then(s, writes))
    }

    /// The destination root is the written slot. Its subscripts also
    /// contribute dependencies to the whole value after the write.
    fn destination(&self, mut id: ExprId) -> Result<u32> {
        loop {
            id = match self.t.expression(id).kind {
                E::Local(local) => return Ok(self.local(local)),
                E::Field { base, .. } | E::Swizzle { base, .. } | E::Index { base, .. } => base,
                _ => return Err(NC_E_INVALID_ARG),
            };
        }
    }

    /// A statement contributes returned values, never an unused operand.
    fn statement(&self, stmt: S, writes: &mut Writes) -> Result<Paths> {
        Ok(match stmt {
            S::Let { local, initializer } => {
                let mut p = Option::<ExprId>::from(initializer).map(|e| self.expr(e)).unwrap_or_default();
                if self.t.locals[local.index as usize].mutable {
                    p.writes = self.local(local);
                    writes.add(p.writes, p.value);
                }
                p.evaluated()
            }
            S::Borrow { source, .. } | S::Capture { value: source, .. } => self.expr(source).evaluated(),
            S::Store { destination, value } => {
                let mut p = self.expr(value).then(self.expr(destination), writes);
                p.writes = self.destination(destination)?;
                writes.add(p.writes, p.value);
                p.evaluated()
            }
            S::If { condition, then_block, else_block } => {
                let c = self.expr(condition);
                let branches = self.block(then_block, writes).union(self.block(else_block, writes));
                c.evaluated().then(branches.under(c.value, writes), writes)
            }
            S::While { condition, body } => {
                let c = self.expr(condition);
                c.evaluated().then(self.block(body, writes), writes).repeat(c.value, writes)
            }
            S::Call { function, args } => self.call(function, args, writes)?.evaluated(),
            S::Return(v) => {
                let p = Option::<ExprId>::from(v).map(|id| self.expr(id)).unwrap_or_default();
                p.then(Paths { effects: Flow::EXIT, ..Paths::default() }, writes)
            }
            S::Discard => Paths {
                effects: Flow::DISCARD,
                ..Paths::default()
            },
            S::Break | S::Continue => Paths { effects: Flow::JUMP, ..Paths::default() },
        })
    }
}
