//! Resolved source symbols, semantic type keys and transitive effects.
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
    /// Stage-local slot validated against its binding class.
    pub slot: u32,
    /// Declaration offset used for stage and pairing failures.
    pub offset: usize,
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
#[derive(Debug, Default)]
pub(crate) struct Module {
    /// Declaration-ordered, nonrecursive value structures.
    pub structures: Vec<Structure>,
    /// Read-only stage/slot bindings, independent of selected output.
    pub resources: Vec<Resource>,
    /// All validated helpers and entries, including inactive declarations.
    pub functions: Vec<Function>,
}
