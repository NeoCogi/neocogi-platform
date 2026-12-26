//! Borrow a checked program for one CPU emission. Only semantic type keys
//! and nominal member ranges are cached. Bodies remain in the input arena.
use crate::render::{compiler::CompileError, semantics::*};
use neocogi_platform_contracts::render::shader::{
    ast::{ProgramTables, ProgramView},
    ir::*,
};

/// Scalar of a previously validated native image type. Compact
/// programs admit only float, with the same untyped sampler object.
pub(super) fn sample_scalar(_sampled: crate::render::abi::GpuSampledType) -> Scalar {
    #[cfg(feature = "extended-rendering")]
    match _sampled.sample {
        crate::render::abi::GpuSampleType::Sint => return Scalar::Sint,
        crate::render::abi::GpuSampleType::Uint => return Scalar::Uint,
        _ => {}
    }
    Scalar::Float
}

/// Entry parameter, result or IO structure member during native lowering.
#[derive(Clone)]
pub(super) struct Field {
    /// Semantic type of the whole value.
    pub ty: Ty,
    /// Builtin or normalized location on a bound leaf.
    pub binding: Option<Binding>,
}

#[cfg(feature = "extended-rendering")]
impl Field {
    /// One array element or matrix column per child. Keep the original
    /// declaration shape on each child, advancing only its logical ID.
    /// An array of matrices takes two steps before reaching a vector.
    pub(super) fn split(&self) -> Option<impl Iterator<Item = Self>> {
        let Some(Binding::Location(origin)) = &self.binding else { return None };
        let (child, count, stride) = match &self.ty {
            Ty::Array(element, n) => (element.as_ref().clone(), *n, u32::from(origin.columns)),
            Ty::Matrix(c, r) => (Ty::Vector(Scalar::Float, *r), u32::from(*c), 1),
            _ => return None,
        };
        let origin = *origin;
        Some((0..count).map(move |i| {
            let mut leaf = origin;
            leaf.location += i * stride;
            Self {
                ty: child.clone(),
                binding: Some(Binding::Location(leaf)),
            }
        }))
    }
}

/// At most one declaration per stage-local slot after expansion.
#[cfg(feature = "extended-rendering")]
const MAX_BINDINGS: usize = crate::render::shader::BindingLimits::profile(true).total() as usize;

/// Profile-dependent index includes reserved arithmetic result records.
const STRUCTURES: usize = neocogi_platform_contracts::render::shader::ast::structure_limit(cfg!(feature = "extended-rendering"));

/// Index support shared by text and binary emission.
pub(super) struct Context<'a> {
    /// Validated source, owned by the caller until emission completes.
    pub view: ProgramView<'a>,
    /// Direct immutable access to the same validated rows.
    pub rows: &'a ProgramTables,
    /// Expanded rows for the native binding tables. Scalar-only writers
    /// can borrow the original rows directly.
    #[cfg(feature = "extended-rendering")]
    bindings: Vec<ProgramResource>,
    /// Index of the first native row for each logical declaration.
    #[cfg(feature = "extended-rendering")]
    first_binding: [u8; MAX_BINDINGS],
    /// One native cache key per type. Ordering never depends on the row ID.
    keys: Vec<Ty>,
    /// Original structure ordinal to retained declaration.
    structures: [Option<TypeId>; STRUCTURES],
}
impl<'a> Context<'a> {
    /// Retain no module, frontend or mutable compile session.
    pub fn new(view: ProgramView<'a>) -> Result<Self, CompileError> {
        let rows = view.tables();
        let mut keys = Vec::new();
        keys.try_reserve_exact(rows.types.len()).map_err(|_| CompileError::Allocation)?;
        let mut structures = [None; STRUCTURES];
        for (i, ty) in rows.types.iter().enumerate() {
            let id = TypeId { index: i as u32 };
            if let ProgramType::Struct { symbol_ordinal, .. } = ty.kind {
                structures[symbol_ordinal as usize] = Some(id);
            }
            keys.push(semantic(rows, id));
        }
        #[cfg(feature = "extended-rendering")]
        let (bindings, first_binding) = {
            let mut first = [0u8; MAX_BINDINGS];
            let mut expanded = Vec::new();
            expanded.try_reserve_exact(MAX_BINDINGS).map_err(|_| CompileError::Allocation)?;
            for (i, &row) in rows.resources.iter().enumerate() {
                first[i] = expanded.len() as u8;
                let count = match rows.kind(row.type_id) {
                    ProgramType::Texture { count, .. } => count,
                    _ => 1,
                };
                for element in 0..count {
                    // Preserve element zero's symbol. Higher elements use
                    // disjoint ranges above both stages' module ordinals.
                    expanded.push(ProgramResource {
                        slot: row.slot + element,
                        symbol_ordinal: row.symbol_ordinal + element * (2 * MAX_BINDINGS as u32),
                        ..row
                    });
                }
            }
            (expanded, first)
        };
        Ok(Self {
            view,
            rows,
            keys,
            structures,
            #[cfg(feature = "extended-rendering")]
            bindings,
            #[cfg(feature = "extended-rendering")]
            first_binding,
        })
    }
    /// Text writers need private state for stages with sampled resources.
    #[cfg(all(
        feature = "extended-rendering",
        any(feature = "wgpu", feature = "glow", feature = "webgl", feature = "test-support", test)
    ))]
    pub fn has_textures(&self) -> bool {
        self.bindings().iter().any(|r| matches!(self.ty(r.type_id), Ty::Texture(..)))
    }
    /// Bindings in stable declaration order, then increasing element index.
    pub fn bindings(&self) -> &[ProgramResource] {
        #[cfg(feature = "extended-rendering")]
        {
            &self.bindings
        }
        #[cfg(not(feature = "extended-rendering"))]
        {
            &self.rows.resources
        }
    }
    /// Resolve one validated reference after expansion of all preceding arrays.
    pub fn binding_index(&self, id: ResourceId) -> usize {
        #[cfg(feature = "extended-rendering")]
        {
            usize::from(self.first_binding[id.index as usize]) + id.element as usize
        }
        #[cfg(not(feature = "extended-rendering"))]
        {
            id.index as usize
        }
    }
    /// Native slot and symbol assigned to a single constant element.
    #[cfg(any(test, feature = "test-support", feature = "wgpu", feature = "glow", feature = "webgl"))]
    pub fn binding(&self, id: ResourceId) -> ProgramResource {
        self.bindings()[self.binding_index(id)]
    }
    /// Native type key for a checked declaration or expression.
    pub fn ty(&self, id: TypeId) -> &Ty {
        &self.keys[id.index as usize]
    }
    /// Native result type of a single expression occurrence.
    pub fn result(&self, id: ExprId) -> &Ty {
        self.ty(self.rows.expression(id).type_id)
    }
    /// Exact declaration identified by a nominal symbol.
    fn structure(&self, ordinal: usize) -> ProgramTypeInfo {
        let id = self.structures[ordinal].expect("checked nominal type");
        self.rows.types[id.index as usize]
    }
    /// Direct members in declaration order. A member index is always
    /// relative to this slice, even after pruning unrelated structures.
    pub fn members(&self, ordinal: usize) -> &'a [ProgramField] {
        let ProgramType::Struct { fields, .. } = self.structure(ordinal).kind else {
            unreachable!()
        };
        self.rows.members(fields)
    }
    /// Convert the selected entry's bound fields only. Other declarations
    /// are consumed directly from the typed arrays.
    pub fn field(&self, id: TypeId, binding: Option<ProgramBinding>) -> Field {
        let ty = self.ty(id).clone();
        let binding = binding.map(|b| match b {
            ProgramBinding::Builtin(io) => Binding::Builtin(BuiltinIo::from_tag(io)),
            ProgramBinding::Location { location, qualifier } => Binding::Location(ty.location(location, Some(qualifier)).expect("checked location")),
        });
        Field { ty, binding }
    }
    /// Entry inputs are exactly the parameter prefix.
    pub fn params(&self, f: ProgramFunction) -> impl Iterator<Item = Field> + '_ {
        self.rows.declarations(f.locals)[..f.parameter_count as usize]
            .iter()
            .map(|p| self.field(p.type_id, p.binding.into()))
    }

    /// Compute the stride only for an array's non-array element. Every
    /// eligible element has a fixed natural alignment and rounded size.
    #[cfg(feature = "vulkan")]
    pub fn stride(&self, element: &Ty) -> u32 {
        match *element {
            Ty::Scalar(_) => 4,
            Ty::Vector(_, 2) => 8,
            Ty::Vector(..) => 16,
            Ty::Matrix(c, r) => u32::from(c) * if r == 2 { 8 } else { 16 },
            Ty::Struct(i) => self.structure(i).byte_len,
            _ => unreachable!("checked array element"),
        }
    }
}

#[cfg(any(test, feature = "test-support", feature = "wgpu", feature = "glow", feature = "webgl"))]
mod output;
#[cfg(any(test, feature = "test-support", feature = "wgpu", feature = "glow", feature = "webgl"))]
pub(crate) mod traversal;

pub(crate) mod abi;
