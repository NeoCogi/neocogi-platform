//! Fragment effects in evaluation order. Both the source checker and
//! receiving writer visit callees before callers. All child expressions
//! and sub-blocks have earlier rows, so neither walk needs recursion.
use super::*;

mod uniform;
pub use uniform::UniformControl;

/// Operations requiring uniform execution among surviving fragment invocations.
pub fn requires_uniform_control(op: ProgramBuiltin) -> bool {
    matches!(op, ProgramBuiltin::Dpdx | ProgramBuiltin::Dpdy | ProgramBuiltin::Fwidth) || TextureOp::from_tag(op).is_some_and(TextureOp::implicit)
}

/// One byte per structural occurrence. A discard also exits the current
/// function, whereas a return has no termination effect on its caller.
#[derive(Default, Clone, Copy)]
struct Flow(u8);

impl Flow {
    /// May evaluate an implicit LOD sample or an explicit derivative.
    const DERIVATIVE: Self = Self(1);
    /// At least one path leaves the current function.
    const EXIT: Self = Self(2);
    /// Break or continue inside the nearest loop.
    const JUMP: Self = Self(8);
    /// Termination persists across calls.
    const DISCARD: Self = Self(Self::EXIT.0 | 4);

    /// Whether this occurrence or a child has the specified effect.
    fn contains(self, effect: Self) -> bool {
        self.0 & effect.0 == effect.0
    }

    /// A partial exit changes the control context of subsequent operations.
    fn then(self, next: Self) -> Result<Self> {
        require(!(self.contains(Self::EXIT) && next.contains(Self::DERIVATIVE)))?;
        Ok(Self(self.0 | next.0))
    }

    /// Compact artifacts admit unconditional derivatives only.
    fn conditional(self) -> Result<Self> {
        require(!self.contains(Self::DERIVATIVE))?;
        Ok(self)
    }
}

/// Derived execution requirements of one complete checked function.
#[derive(Clone, Copy, Default)]
pub struct FunctionEffects {
    /// Includes explicit derivatives and implicit fragment LOD sampling.
    pub derivatives: bool,
    /// Includes discards reached through value calls and statement calls.
    pub uses_discard: bool,
}

/// Compact profile per-generation call summaries and scratch rows reused for each body.
/// Checked source may have forward calls. Validated V2 rows are callee first.
#[derive(Default)]
pub struct ControlFlow {
    /// Indexed by semantic function ID. A missing callee is an order error.
    functions: Vec<Option<FunctionEffects>>,
    /// Postorder effects of this function's expression occurrences.
    expressions: Vec<Flow>,
    /// Postorder effects of this function's lexical statements.
    statements: Vec<Flow>,
}

impl ControlFlow {
    /// Returns from a helper rejoin its caller. Discarded lanes never do.
    fn call(&self, id: FunctionId) -> Result<Flow> {
        let f = self.functions[id.index as usize].ok_or(NC_E_INVALID_ARG)?;
        let control = if f.derivatives { Flow::DERIVATIVE } else { Flow::default() };
        if f.uses_discard { control.then(Flow::DISCARD) } else { Ok(control) }
    }

    /// Analyze one body of a single program generation. All local IDs, spans
    /// and child edges must already be structurally checked. Each callee
    /// must have been checked on this instance before its caller.
    pub fn function(&mut self, t: &ProgramTables, index: usize) -> Result<FunctionEffects> {
        use ProgramExprKind as E;
        use ProgramStatement as S;
        let f = t.functions[index];
        if self.functions.is_empty() {
            self.functions = filled(t.functions.len(), None)?;
        }
        self.expressions.clear();
        self.statements.clear();
        self.expressions.try_reserve(f.expressions.count as usize).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.statements.try_reserve(f.statements.count as usize).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        let first = f.expressions.first.index;
        for e in &t.expressions[first as usize..][..f.expressions.count as usize] {
            let expr = |id: ExprId| self.expressions[(id.index - first) as usize];
            let args = |span| t.arguments(span).iter().try_fold(Flow::default(), |a, &id| a.then(expr(id)));
            let effect = match e.kind {
                E::Literal(_) | E::Resource(_) | E::Local(_) => Flow::default(),
                E::Field { base, .. } | E::Swizzle { base, .. } | E::Unary { operand: base, .. } => expr(base),
                E::Index { base, index, .. } => expr(base).then(expr(index))?,
                E::Binary { op, left, right } => {
                    let rhs = if matches!(op, ProgramBinary::And | ProgramBinary::Or) {
                        expr(right).conditional()?
                    } else {
                        expr(right)
                    };
                    expr(left).then(rhs)?
                }
                E::Construct(span) => args(span)?,
                E::Call { function, args: span } => args(span)?.then(self.call(function)?)?,
                E::Builtin { op, args: span } => {
                    let values = args(span)?;
                    if requires_uniform_control(op) {
                        values.then(Flow::DERIVATIVE)?
                    } else {
                        values
                    }
                }
            };
            self.expressions.push(effect);
        }
        let expr = |id: ExprId| self.expressions[(id.index - first) as usize];
        let offset = f.statements.first.index;
        let block = |rows: &[Flow], span: StatementSpan| {
            if span.count == 0 {
                return Ok(Flow::default());
            }
            rows[(span.first.index - offset) as usize..][..span.count as usize]
                .iter()
                .copied()
                .try_fold(Flow::default(), Flow::then)
        };
        for &stmt in t.block(f.statements) {
            let effect = match stmt {
                S::Let { initializer, .. } => Option::<ExprId>::from(initializer).map(expr).unwrap_or_default(),
                S::Borrow { source, .. } | S::Capture { value: source, .. } => expr(source),
                S::Store { value, destination } => expr(value).then(expr(destination))?,
                S::If { condition, then_block, else_block } => expr(condition)
                    .then(block(&self.statements, then_block)?.conditional()?)?
                    .then(block(&self.statements, else_block)?.conditional()?)?,
                S::While { condition, body } => expr(condition).then(block(&self.statements, body)?)?.conditional()?,
                S::Call { function, args } => t
                    .arguments(args)
                    .iter()
                    .try_fold(Flow::default(), |a, &id| a.then(expr(id)))?
                    .then(self.call(function)?)?,
                S::Return(v) => Option::<ExprId>::from(v).map(expr).unwrap_or_default().then(Flow::EXIT)?,
                S::Discard => Flow::DISCARD,
                S::Break | S::Continue => Flow::default(),
            };
            self.statements.push(effect);
        }
        let body = block(&self.statements, f.body)?;
        let summary = FunctionEffects {
            derivatives: body.contains(Flow::DERIVATIVE),
            uses_discard: body.contains(Flow::DISCARD),
        };
        self.functions[index] = Some(summary);
        Ok(summary)
    }
}
