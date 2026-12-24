//! Resolved source symbols, semantic type keys and transitional writer values.
//! Checked statement and expression bodies live in the generated arena.
use neocogi_platform_contracts::render::abi::GpuShaderStage;
pub(crate) use super::super::semantics::*;

/// Shared upper bound for declaration-indexed maps after source validation.
pub(super) const MAX_DECLARATIONS: usize = 256;

/// Source declarations are capped at 256. A fixed bit set records sparse
/// references without allocating per edge or cloning trees during propagation.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Declarations([u64; MAX_DECLARATIONS / 64]);
impl Declarations {
    /// Mark an already resolved source ordinal.
    pub(super) fn insert(&mut self, id: usize) {
        self.0[id / 64] |= 1u64 << (id % 64);
    }
    /// Query one declaration without scanning unrelated slots.
    pub(super) fn contains(&self, id: usize) -> bool {
        self.0[id / 64] & (1u64 << (id % 64)) != 0
    }
    /// Propagate a resolved callee's complete set at once.
    pub(super) fn include(&mut self, other: Self) {
        for (dst, bits) in self.0.iter_mut().zip(other.0) {
            *dst |= bits;
        }
    }
    /// Enumerate in source order regardless of the order of first use.
    pub(super) fn indices(self) -> impl Iterator<Item = usize> {
        self.0.into_iter().enumerate().flat_map(|(i, mut bits)| {
            std::iter::from_fn(move || {
                if bits == 0 {
                    return None;
                }
                let index = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                Some(i * 64 + index)
            })
        })
    }
}

/// Named typed field, parameter, or return value with optional interface binding.
#[derive(Clone, Debug)]
pub(crate) struct Field {
    /// Source member or parameter name; writers use resolved indices instead.
    pub name: String,
    /// Validated finite value type.
    pub ty: Ty,
    /// Optional explicit graphics interface contract.
    pub binding: Option<Binding>,
    /// Source byte offset for binding/type diagnostics.
    pub offset: usize,
}
/// A finite structure with ordered fields; layout is derived from types.
#[derive(Clone, Debug)]
pub(crate) struct Structure {
    /// Unique source type name used during resolution.
    pub name: String,
    /// Ordered members; their order defines construction, offsets, and member indices.
    pub fields: Vec<Field>,
}
/// Read-only, stage-local binding. A texture declaration owns its implicit paired sampler.
#[derive(Clone, Debug)]
pub(crate) struct Resource {
    /// Unique source binding name.
    pub name: String,
    /// Uniform structure type or the opaque paired texture type.
    pub ty: Ty,
    /// The sole stage authorized to read this binding.
    pub stage: GpuShaderStage,
    /// Portable stage-local slot, always below four.
    pub slot: u32,
    /// Declaration offset used for stage and pairing failures.
    pub offset: usize,
}
/// Fully typed expression. References use resolved numeric indices, never writer lookups.
#[derive(Debug)]
pub(crate) struct Expr {
    /// Exact result type, established before any writer runs.
    pub ty: Ty,
    /// Resolved operation and owned operand tree.
    pub kind: ExprKind,
    /// Operand whose validity depends on runtime data. Keep this at the
    /// operation so substituting or capturing its arguments preserves it.
    // Only the transitional text writer reads this field.
    #[cfg_attr(all(feature = "vulkan", not(any(test, feature = "test-support"))), allow(dead_code))]
    pub runtime_operand: Option<u8>,
}

impl Expr {
    /// Most expressions need no protection from native constant evaluation.
    pub fn new(ty: Ty, kind: ExprKind) -> Self {
        Self { ty, kind, runtime_operand: None }
    }
}
/// Expressions cannot carry writes or untyped payloads.
#[derive(Debug)]
pub(crate) enum ExprKind {
    /// Typed scalar constant, with no runtime lookup.
    Literal(Literal),
    /// Resolved index into the current function's locals.
    Local(usize),
    /// Resolved read-only module binding.
    Resource(usize),
    /// Structure value and validated member index.
    Field(Box<Expr>, usize),
    /// Vector value and one to four in-range lane indices.
    Swizzle(Box<Expr>, Vec<u8>),
    /// Aggregate, integer index, and authoritative element count for guards.
    Index(Box<Expr>, Box<Expr>, u32),
    /// Checked unary operation and its operand.
    Unary(Unary, Box<Expr>),
    /// Checked binary operation and ordered operands.
    Binary(Binary, Box<Expr>, Box<Expr>),
    /// Result-type-directed aggregate packing or explicit numeric conversion.
    Construct(Vec<Expr>),
    /// Resolved helper index and ordered value arguments.
    Call(usize, Vec<Expr>),
    /// Validated intrinsic and its ordered operands.
    Builtin(Builtin, Vec<Expr>),
}
/// Lexical local declaration. Parameters occupy the initial indices and are immutable.
#[derive(Clone, Debug)]
pub(crate) struct Local {
    /// Source name used only for lexical resolution.
    pub name: String,
    /// Concrete value type shared by declaration and every use.
    pub ty: Ty,
    /// Only mutable local paths may appear on the left of a store.
    pub mutable: bool,
}
/// Structured statements with validated lvalues and return paths.
#[derive(Debug)]
pub(crate) enum Stmt {
    /// Local index and optional initializer; absence means zero initialization.
    Let(usize, Option<Expr>),
    /// Optimizer-only immutable parameter view. The expanded callee cannot write
    /// caller storage; the caller is suspended until that expansion completes.
    /// A view retains its origin's stability so escaping values still snapshot
    /// mutable storage instead of accidentally aliasing it.
    Borrow(usize, Expr),
    /// Optimizer-only capture of one complete store operand at this program point.
    /// It owns a typed value even when the expression could alias stable storage.
    Capture(usize, Expr),
    /// Validated mutable path and same-typed value. After lowering, a store that
    /// can skip its write references a captured RHS and captured dynamic indices.
    Store(Expr, Expr),
    /// Scalar condition and two lexical branches.
    If(Expr, Vec<Stmt>, Vec<Stmt>),
    /// Optional result matching the function signature.
    Return(Option<Expr>),
    /// Reevaluated scalar condition and lexical body.
    While(Expr, Vec<Stmt>),
    /// Exit the innermost while loop.
    Break,
    /// Resume the innermost while condition.
    Continue,
}
/// Count IR nodes and visit every expression, including store destinations,
/// synthesized captures and conditional children. Shared by the optimizer
/// and text writers so traversal stays exhaustive as the IR evolves.
pub(super) fn visit_block(statements: &[Stmt], visit: &mut impl FnMut(&Expr)) -> usize {
    /// Visit one expression tree without following references into callees.
    fn walk(expr: &Expr, visit: &mut impl FnMut(&Expr)) -> usize {
        visit(expr);
        1 + match &expr.kind {
            ExprKind::Literal(_) | ExprKind::Local(_) | ExprKind::Resource(_) => 0,
            ExprKind::Field(base, _) | ExprKind::Swizzle(base, _) | ExprKind::Unary(_, base) => walk(base, visit),
            ExprKind::Index(a, b, _) | ExprKind::Binary(_, a, b) => walk(a, visit) + walk(b, visit),
            ExprKind::Call(_, args) | ExprKind::Construct(args) | ExprKind::Builtin(_, args) => args.iter().map(|arg| walk(arg, visit)).sum(),
        }
    }
    statements
        .iter()
        .map(|stmt| {
            1 + match stmt {
                Stmt::Let(_, value) | Stmt::Return(value) => value.as_ref().map_or(0, |e| walk(e, visit)),
                Stmt::Borrow(_, value) | Stmt::Capture(_, value) => walk(value, visit),
                Stmt::Store(target, value) => walk(target, visit) + walk(value, visit),
                Stmt::If(condition, yes, no) => walk(condition, visit) + visit_block(yes, visit) + visit_block(no, visit),
                Stmt::While(condition, body) => walk(condition, visit) + visit_block(body, visit),
                Stmt::Break | Stmt::Continue => 0,
            }
        })
        .sum()
}

/// Function with complete transitive resource/call metadata derived during validation.
#[derive(Debug)]
pub(crate) struct Function {
    /// Unique source helper or entry name.
    pub name: String,
    /// Ordered immutable parameters, occupying the initial local indices.
    pub params: Vec<Field>,
    /// Return type and optional entry binding.
    pub result: Field,
    /// Some only for an externally selectable graphics entry.
    pub stage: Option<GpuShaderStage>,
    /// Parameters and lexically resolved locals with stable function-local indices.
    pub locals: Vec<Local>,
    /// Structured statements with validated types and return paths.
    pub body: Vec<Stmt>,
    /// Transitive module resource indices read by this function.
    pub resources: Declarations,
    /// Direct module function indices, with recursion and entry calls excluded.
    pub calls: Declarations,
    /// Transitive derivatives or implicit samples require fragment execution.
    pub fragment_only: bool,
    /// Transitive texture indices participating in actual sample operations.
    pub sampled: Declarations,
    /// Function declaration offset for control-flow and entry diagnostics.
    pub offset: usize,
}
/// Names, declarations and effects needed by resolution and optimization.
/// Only the transitional writer path fills the old function bodies.
#[derive(Debug, Default)]
pub(crate) struct Module {
    /// Declaration-ordered, nonrecursive value structures.
    pub structures: Vec<Structure>,
    /// Read-only stage/slot bindings, independent of selected output.
    pub resources: Vec<Resource>,
    /// All validated helpers and entries, including inactive declarations.
    pub functions: Vec<Function>,
}
