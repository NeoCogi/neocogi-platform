//! Selected shader programs and bounded arena admission.
//!
//! A frontend builds ordinary vectors of generated records. At the writer
//! boundary those same rows can instead arrive through one COM call per
//! nonempty table. Neither route can create a checked view by fiat.
use super::ir::*;
use neocogi_com_sdk::{ComValue, NcOutputBuffer, NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_RANGE, NC_E_OUT_OF_MEMORY};

/// Wire format of the selected arena. Writers advertise this before accepting a program.
pub const PROGRAM_REVISION: u32 = 2;
/// Source validation admits 256 structures, functions and resources combined.
const DECLARATIONS: u32 = 256;

/// One private `modf` result per floating-point width, outside all source
/// and generated helper ordinals. These can never be declared by name.
pub const MODF_BASE: u32 = DECLARATIONS;
/// Size of the nominal structure index used by writers in this profile.
pub const fn structure_limit(extended: bool) -> usize {
    if extended { (MODF_BASE + 4) as usize } else { DECLARATIONS as usize }
}

/// Extended V2 reserves the top nominal structure ordinals for helper
/// result types in source function order. Every such structure replaces
/// the declaration slot of its helper in this namespace.
pub fn output_structure_base(original_function_count: u32) -> Option<u32> {
    DECLARATIONS.checked_sub(original_function_count)
}
/// Each source has at most 100,000 syntax nodes. Inlining spends 65,536
/// semantic units. Captures, loop guards and branch exits can add multiple
/// rows per unit. Count the actual lowered nodes independently of source depth.
const MAX_NODES: u32 = 1 << 20;
/// Independent ceilings on total decoded rows, wire bytes, and one conversion
/// scratch buffer. Each call drops its conversion buffer before the next call.
pub const MAX_PROGRAM_BYTES: u64 = 64 * 1024 * 1024;

/// Malformed rows use INVALID_ARG. Limits and arithmetic overflow use
/// OUT_OF_RANGE. A failed native allocation or COM getter keeps its own status.
type Result<T> = std::result::Result<T, NcStatus>;

/// Enforce a structural or semantic requirement without changing transport errors.
fn require(valid: bool) -> Result<()> {
    valid.then_some(()).ok_or(NC_E_INVALID_ARG)
}

/// Check a row count before narrowing or reserving any storage.
fn bound(valid: bool) -> Result<()> {
    valid.then_some(()).ok_or(NC_E_OUT_OF_RANGE)
}

/// The working set for importing one program, excluding the fixed header,
/// allocator padding and the separate validation and artifact workspaces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProgramStorage {
    /// Sum of the nine wire payloads in bytes.
    pub wire_bytes: u64,
    /// Sum of all decoded table lengths times their native row sizes.
    pub decoded_bytes: u64,
    /// Largest individual wire payload, an upper bound for temporary conversion storage.
    pub scratch_bytes: u64,
}

impl ProgramStorage {
    /// Wire and decoded sizes can differ for payload enums, options and nested records.
    fn charge<T: ComValue>(&mut self, count: u32, maximum: u32) -> Result<()> {
        bound(count <= maximum)?;
        let bytes = |size: usize| u64::from(count).checked_mul(size as u64).ok_or(NC_E_OUT_OF_RANGE);
        let wire = bytes(size_of::<T::AbiRepr>())?;
        self.wire_bytes = self.wire_bytes.checked_add(wire).ok_or(NC_E_OUT_OF_RANGE)?;
        self.decoded_bytes = self.decoded_bytes.checked_add(bytes(size_of::<T>())?).ok_or(NC_E_OUT_OF_RANGE)?;
        self.scratch_bytes = self.scratch_bytes.max(wire);
        bound(self.wire_bytes <= MAX_PROGRAM_BYTES && self.decoded_bytes <= MAX_PROGRAM_BYTES && self.scratch_bytes <= MAX_PROGRAM_BYTES)
    }
}

/// One unchecked generation. Declaration references can be shared. Structural
/// references are unique expression and statement occurrences. The caller owns
/// these vectors and can drop an incomplete generation without publishing it.
#[derive(Clone, Debug, Default)]
pub struct ProgramTables {
    /// Semantic types in dependency order.
    pub types: Vec<ProgramTypeInfo>,
    /// Direct members of nominal structures.
    pub fields: Vec<ProgramField>,
    /// Stage-local bindings in source declaration order.
    pub resources: Vec<ProgramResource>,
    /// Selected helper functions followed by the entry.
    pub functions: Vec<ProgramFunction>,
    /// Parameters and local declarations partitioned by function.
    pub locals: Vec<ProgramLocal>,
    /// Direct blocks appended after any nested blocks.
    pub statements: Vec<ProgramStatement>,
    /// Expression occurrences appended after all children.
    pub expressions: Vec<ProgramExpression>,
    /// Contiguous lists of direct argument IDs in evaluation order.
    pub operands: Vec<ExprId>,
    /// In revision two the selected entry is the only retained string.
    pub strings: Vec<u8>,
}

impl ProgramHeader {
    /// Compute independent upper bounds before trusting the reported table bytes.
    fn dimensions(&self) -> Result<ProgramStorage> {
        require(self.revision == PROGRAM_REVISION && matches!(self.stage, GpuShaderStage::Vertex | GpuShaderStage::Fragment))?;
        bound(self.original_function_count <= DECLARATIONS)?;
        require(self.function_count <= self.original_function_count && self.entry.index < self.function_count)?;
        require(self.entry_name.first == 0 && self.entry_name.count == self.string_bytes && self.string_bytes != 0)?;
        let mut size = ProgramStorage::default();
        size.charge::<ProgramTypeInfo>(self.type_count, 100_000)?;
        size.charge::<ProgramField>(self.field_count, DECLARATIONS * 64)?;
        size.charge::<ProgramResource>(self.resource_count, super::BindingLimits::profile(true).total())?;
        size.charge::<ProgramFunction>(self.function_count, DECLARATIONS)?;
        size.charge::<ProgramLocal>(self.local_count, MAX_NODES)?;
        size.charge::<ProgramStatement>(self.statement_count, MAX_NODES)?;
        size.charge::<ProgramExpression>(self.expression_count, MAX_NODES)?;
        size.charge::<ExprId>(self.operand_count, self.expression_count)?;
        size.charge::<u8>(self.string_bytes, 128)?;
        Ok(size)
    }

    /// Validate the advertised totals independently of any actual storage.
    pub fn storage(&self) -> Result<ProgramStorage> {
        let storage = self.dimensions()?;
        require(storage.wire_bytes == self.table_bytes)?;
        Ok(storage)
    }
}

impl ProgramTables {
    /// Describe the completed generation, using checked lengths and ABI sizes.
    /// The input function count includes declarations discarded during selection.
    pub fn header(&self, stage: GpuShaderStage, entry: FunctionId, original_function_count: u32) -> Result<ProgramHeader> {
        fn count(n: usize) -> Result<u32> {
            u32::try_from(n).map_err(|_| NC_E_OUT_OF_RANGE)
        }
        let string_bytes = count(self.strings.len())?;
        let mut header = ProgramHeader {
            revision: PROGRAM_REVISION,
            stage,
            entry,
            original_function_count,
            entry_name: StringSpan { first: 0, count: string_bytes },
            function_count: count(self.functions.len())?,
            resource_count: count(self.resources.len())?,
            type_count: count(self.types.len())?,
            field_count: count(self.fields.len())?,
            local_count: count(self.locals.len())?,
            expression_count: count(self.expressions.len())?,
            operand_count: count(self.operands.len())?,
            statement_count: count(self.statements.len())?,
            string_bytes,
            table_bytes: 0,
        };
        header.table_bytes = header.dimensions()?.wire_bytes;
        Ok(header)
    }

    /// Import a single immutable generation without retaining the producer.
    /// A failed getter discards every prior row. Structural and semantic
    /// validation still precede use of this storage by a writer.
    pub fn read(program: &IShaderProgramV2Wrapper) -> Result<(ProgramHeader, Self)> {
        let header = program.header().into_result()?;
        header.storage()?;
        // The SDK reserves both native and wire storage fallibly. Transfer
        // each finished native vector and release conversion scratch immediately.
        macro_rules! read {
            ($method:ident, $count:ident) => {{
                let count = header.$count as usize;
                let mut out = NcOutputBuffer::new();
                if count != 0 {
                    program.$method(out.output(0, count)).into_result()?;
                    require(out.len() == count)?;
                }
                out.into_vec()
            }};
        }
        Ok((
            header,
            Self {
                types: read!(types, type_count),
                fields: read!(fields, field_count),
                resources: read!(resources, resource_count),
                functions: read!(functions, function_count),
                locals: read!(locals, local_count),
                statements: read!(statements, statement_count),
                expressions: read!(expressions, expression_count),
                operands: read!(operands, operand_count),
                strings: read!(strings, string_bytes),
            },
        ))
    }
}

/// Allocate validation scratch without aborting on an oversized request.
fn filled<T: Copy>(len: usize, value: T) -> Result<Vec<T>> {
    let mut data = Vec::new();
    data.try_reserve_exact(len).map_err(|_| NC_E_OUT_OF_MEMORY)?;
    data.resize(len, value);
    Ok(data)
}

mod control;
pub use control::{ControlFlow, FunctionEffects, UniformControl, requires_uniform_control};
mod expression;
mod scope;
mod shape;
pub use expression::{
    math::Math,
    texture::{TextureLod, TextureOp},
    binary_type, builtin_type, modf_ordinal, valid_constructor,
};
mod layout;

/// Immutable, validated program borrowed for one emission. Both the direct
/// compiler and a COM writer use this constructor on their own native storage.
#[derive(Clone, Copy, Debug)]
pub struct ProgramView<'a> {
    /// Verified metadata for the same immutable generation.
    header: ProgramHeader,
    /// Per-slot image operations derived while validating the selected code.
    images: ImageUses,
    /// Fragment termination recomputed across the selected call graph.
    discard: bool,
    /// Source spelling checked for the portable identifier grammar.
    name: &'a str,
    /// This borrow prevents replacing a row while a view is being traversed.
    tables: &'a ProgramTables,
}
/// Each bit addresses the first paired slot of a selected declaration.
/// The stage and class are fixed by the selected entry and image operation.
#[derive(Clone, Copy, Debug, Default)]
struct ImageUses {
    /// Filtering or explicit LOD sampling.
    samples: u16,
    /// Integer texel reads independent of filtering.
    loads: u16,
    /// Source queries only. Writer-inserted bounds checks do not count.
    dimensions: u16,
}
impl<'a> ProgramView<'a> {
    /// Validate the complete program before handing out any checked references.
    pub fn new(header: ProgramHeader, tables: &'a ProgramTables) -> Result<Self> {
        Self::for_writer(header, tables, true)
    }

    /// Admit a program for a specific writer. A standalone-only writer
    /// needs a directly addressable row for each declared varying.
    pub fn for_writer(header: ProgramHeader, tables: &'a ProgramTables, extended: bool) -> Result<Self> {
        require(header == tables.header(header.stage, header.entry, header.original_function_count)?)?;
        let name = std::str::from_utf8(&tables.strings).map_err(|_| NC_E_INVALID_ARG)?;
        require(!name.as_bytes()[0].is_ascii_digit() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))?;
        shape::validate(tables, &header, extended)?;
        layout::validate(tables, &header, extended)?;
        for &expression in &tables.expressions {
            expression::validate(tables, expression, extended)?;
        }
        let images = scope::validate(tables)?;
        let mut compact = ControlFlow::default();
        let mut uniform = UniformControl::default();
        let mut discard = false;
        for i in 0..tables.functions.len() {
            let effects = if extended {
                uniform.function(tables, i, i == header.entry.index as usize)?
            } else {
                compact.function(tables, i)?
            };
            require(header.stage == GpuShaderStage::Fragment || !(effects.derivatives || effects.uses_discard))?;
            discard |= effects.uses_discard;
        }
        Ok(Self { header, name, tables, images, discard })
    }
    /// True when a selected function can terminate this fragment invocation.
    pub fn uses_discard(self) -> bool {
        self.discard
    }
    /// Determine whether the selected result writes a built-in directly
    /// or through one of the fields of its flat interface structure.
    pub fn writes_builtin(self, builtin: ProgramBuiltinIo) -> bool {
        let entry = self.tables.functions[self.header.entry.index as usize];
        let matches = |binding| Option::<ProgramBinding>::from(binding) == Some(ProgramBinding::Builtin(builtin));
        if let ProgramType::Struct { fields, .. } = self.tables.kind(entry.result_type) {
            self.tables.members(fields).iter().any(|field| matches(field.binding))
        } else {
            matches(entry.result_binding)
        }
    }
    /// Search only the selected entry's input declarations, including
    /// one level of directly bound structure members. Other entries may
    /// have different capabilities even in the same source module.
    pub fn reads_builtin(self, builtin: ProgramBuiltinIo) -> bool {
        let entry = self.tables.functions[self.header.entry.index as usize];
        let matches = |binding| Option::<ProgramBinding>::from(binding) == Some(ProgramBinding::Builtin(builtin));
        self.tables.declarations(entry.locals)[..entry.parameter_count as usize].iter().any(|param| {
            if let ProgramType::Struct { fields, .. } = self.tables.kind(param.type_id) {
                self.tables.members(fields).iter().any(|field| matches(field.binding))
            } else {
                matches(param.binding)
            }
        })
    }
    /// Return reflection for an image declaration. No matching operation
    /// means the requested declaration does not belong to a reachable image.
    pub fn sampled_texture(&self, id: u32) -> Option<crate::render::abi::ShaderSampledTextureInfo> {
        let row = self.tables.resources.get(id as usize)?;
        let ProgramType::Texture { sampled, count } = self.tables.kind(row.type_id) else {
            return None;
        };
        let slot = row.slot;
        let bit = 1u16 << slot;
        let uses = self.images;
        ((uses.samples | uses.loads | uses.dimensions) & bit != 0).then_some(crate::render::abi::ShaderSampledTextureInfo {
            sampled,
            stage: self.header.stage,
            slot,
            count,
            uses_sample: uses.samples & bit != 0,
            uses_load: uses.loads & bit != 0,
            uses_dimensions: uses.dimensions & bit != 0,
        })
    }
    /// Selected stage, dense entry index, original function count and validated dimensions.
    pub fn header(self) -> ProgramHeader {
        self.header
    }
    /// Entry name in this generation, independent of native linker spelling.
    pub fn entry_name(self) -> &'a str {
        self.name
    }
    /// Read-only native rows for traversal without additional COM calls.
    pub fn tables(self) -> &'a ProgramTables {
        self.tables
    }
    /// Access a function by its program-local identity.
    pub fn function(self, id: FunctionId) -> Option<&'a ProgramFunction> {
        self.tables.functions.get(id.index as usize)
    }
}

impl ProgramTables {
    /// Resolve a type in a generation where its ID has already been admitted.
    /// Panics on an out-of-range ID, like indexing a slice.
    pub fn kind(&self, id: TypeId) -> ProgramType {
        self.types[id.index as usize].kind
    }
    /// Direct structure fields in source order. Requires an admitted span.
    pub fn members(&self, span: FieldSpan) -> &[ProgramField] {
        &self.fields[span.first as usize..][..span.count as usize]
    }
    /// Ordered parameters and local declarations of a checked function.
    pub fn declarations(&self, span: LocalSpan) -> &[ProgramLocal] {
        &self.locals[span.first.index as usize..][..span.count as usize]
    }
    /// Direct arguments, excluding any nested argument lists. Requires an admitted span.
    pub fn arguments(&self, span: OperandSpan) -> &[ExprId] {
        &self.operands[span.first as usize..][..span.count as usize]
    }
    /// Ordered statements of a checked block. Nested blocks occupy their own spans.
    pub fn block(&self, span: StatementSpan) -> &[ProgramStatement] {
        &self.statements[span.first.index as usize..][..span.count as usize]
    }
    /// Resolve an expression occurrence using an ID of this generation.
    pub fn expression(&self, id: ExprId) -> ProgramExpression {
        self.expressions[id.index as usize]
    }
    /// Semantic result of a previously admitted expression ID.
    pub fn result(&self, id: ExprId) -> ProgramType {
        self.kind(self.expression(id).type_id)
    }
}
