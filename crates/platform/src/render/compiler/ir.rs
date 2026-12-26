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
    /// Declaration offset used for cross-stage diagnostics.
    pub offset: usize,
}
/// Lookup information for a single declared value. Both indices refer to
/// the original module, before selection renumbers the reachable resources.
#[cfg(feature = "extended-rendering")]
#[derive(Clone, Debug)]
pub(super) struct ValueUniform {
    /// Physical block in the resource list.
    pub(super) resource: usize,
    /// Position of this declaration in the block.
    pub(super) member: usize,
    /// Type seen by source expressions before physical padding.
    pub(super) logical: Ty,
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
/// Source-only helper parameter qualifiers. Each bit denotes one of
/// sixteen source arguments. V2 receives only immutable inputs and
/// returns one value containing the result and all output members.
#[cfg(feature = "extended-rendering")]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Outputs {
    /// Both output modes write into the caller at completion.
    pub writable: u16,
    /// Pure out parameters have no incoming value.
    pub out: u16,
    /// Nominal result structure. Only functions with writable arguments
    /// need an extra type.
    pub structure: Option<usize>,
}
#[cfg(feature = "extended-rendering")]
impl Outputs {
    /// Does argument i need a destination?
    pub fn writes(self, i: usize) -> bool {
        self.writable & (1 << i) != 0
    }
    /// Does argument i need a value on entry?
    pub fn reads(self, i: usize) -> bool {
        self.out & (1 << i) == 0
    }
    /// The V2 input prefix excludes pure out arguments.
    pub fn input_count(self, count: usize) -> usize {
        count - self.out.count_ones() as usize
    }
    /// Position of an input after dropping preceding pure out arguments.
    pub fn input(self, i: usize) -> usize {
        i - (self.out & ((1u16 << i) - 1)).count_ones() as usize
    }
    /// An output shadows the source name immediately after the inputs.
    pub fn local(self, count: usize, i: usize) -> usize {
        self.input_count(count) + (self.writable & ((1u16 << i) - 1)).count_ones() as usize
    }
}
/// Function with complete transitive resource/call metadata derived during validation.
#[derive(Debug)]
pub(crate) struct Function {
    /// Unique source helper or entry name.
    pub name: String,
    /// Source signature in call argument order.
    #[cfg(feature = "extended-rendering")]
    pub outputs: Outputs,
    /// Input and output parameters as written, before normalization.
    pub params: Vec<Field>,
    /// Return type and optional entry binding.
    pub result: Field,
    /// Some only for an externally selectable graphics entry.
    pub stage: Option<GpuShaderStage>,
    /// Transitive module resource indices read by this function.
    pub resources: Declarations,
    /// Direct module function indices, with recursion and entry calls excluded.
    pub calls: Declarations,
    /// Function declaration offset for control-flow and entry diagnostics.
    pub offset: usize,
}
/// Names, declarations and effects needed by resolution and optimization.
#[derive(Debug, Default)]
pub(crate) struct Module {
    /// Declaration-ordered, nonrecursive value structures.
    pub structures: Vec<Structure>,
    /// First of four private `modf` records when the source needs them.
    #[cfg(feature = "extended-rendering")]
    pub modf_base: Option<usize>,
    /// Read-only stage/slot bindings, independent of selected output.
    pub resources: Vec<Resource>,
    /// Names of fields in stage-local packed uniform blocks.
    #[cfg(feature = "extended-rendering")]
    pub(super) values: Vec<ValueUniform>,
    /// All validated helpers and entries, including inactive declarations.
    pub functions: Vec<Function>,
}
