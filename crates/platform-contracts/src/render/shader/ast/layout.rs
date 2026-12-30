//! Derive natural layouts and std140 eligibility in one dependency-ordered pass.
//! Referencing an already checked type is constant work even for a deeply
//! shared structure. Never expand a composite recursively to check its size.
use super::*;
use crate::render::shader::{IoLocation, IoShape, ShaderScalar};
use ProgramScalar as S;
use ProgramType as T;
use ProgramBuiltinIo as Io;

/// Round a checked member size up to a nonzero, previously derived alignment.
/// Values are at most 64 KiB and each structure has at most 64 members.
fn round(value: u32, alignment: u32) -> u32 {
    value.div_ceil(alignment) * alignment
}

/// Usage constraints accumulated in type order. A root uniform block may
/// have short final padding. A fetch annotation makes a record input-only.
#[derive(Clone, Copy, Default)]
struct Eligibility {
    /// Eligible as a top-level uniform block.
    root: bool,
    /// Valid as a field or array element under both layout conventions.
    nested: bool,
    /// Only valid as a direct vertex entry parameter.
    vertex_record: bool,
}

/// A previous type row has already had its own layout and dependencies checked.
fn earlier(t: &ProgramTables, id: TypeId, limit: usize) -> Result<ProgramTypeInfo> {
    require((id.index as usize) < limit)?;
    let ty = t.types[id.index as usize];
    require(!matches!(ty.kind, T::Void | T::Texture { .. }))?;
    Ok(ty)
}

/// The portable component set is closed even though the generated scalar
/// wrapper can represent unknown raw values in a directly borrowed arena.
fn scalar(value: S) -> Result<()> {
    require(matches!(value, S::Float | S::Sint | S::Uint | S::Bool))
}

/// Verify interned type identity, byte offsets, strides, ordered declarations,
/// stage-local storage and all direct bindings before checking expressions.
pub(super) fn validate(t: &ProgramTables, h: &ProgramHeader) -> Result<()> {
    let mut eligible = filled(t.types.len(), Eligibility::default())?;
    let mut keys = Vec::new();
    keys.try_reserve_exact(t.types.len()).map_err(|_| NC_E_OUT_OF_MEMORY)?;
    let mut fields = 0usize;
    let mut previous = None;
    for (i, ty) in t.types.iter().enumerate() {
        let (align, size, nested, key) = match ty.kind {
            T::Scalar(s) => {
                scalar(s)?;
                (4, 4, s != S::Bool, (0, u32::from(s.raw()), 0))
            }
            T::Vector { scalar: s, lanes } => {
                scalar(s)?;
                require((2..=4).contains(&lanes))?;
                (
                    if lanes == 2 { 8 } else { 16 },
                    u32::from(lanes) * 4,
                    s != S::Bool,
                    (1, u32::from(s.raw()), u32::from(lanes)),
                )
            }
            T::Matrix { columns, rows, column_stride } => {
                require((2..=4).contains(&columns) && (2..=4).contains(&rows))?;
                let stride = if rows == 2 { 8 } else { 16 };
                require(column_stride == stride)?;
                (stride, stride * u32::from(columns), rows >= 3, (2, u32::from(columns), u32::from(rows)))
            }
            T::Array { element_type, count, stride } => {
                let element = earlier(t, element_type, i)?;
                require(!eligible[element_type.index as usize].vertex_record)?;
                require(!matches!(element.kind, T::Array { .. }) && (1..=4096).contains(&count))?;
                require(stride == round(element.byte_len, element.alignment))?;
                (
                    element.alignment,
                    stride * count,
                    eligible[element_type.index as usize].nested && stride.is_multiple_of(16),
                    (3, element_type.index, count),
                )
            }
            T::Struct { fields: members, symbol_ordinal } => {
                require((symbol_ordinal as usize) < STRUCTURE_LIMIT && previous.is_none_or(|old| old < symbol_ordinal))?;
                previous = Some(symbol_ordinal);
                require(members.first as usize == fields && (1..=64).contains(&members.count))?;
                let end = fields + members.count as usize;
                let mut align = 1;
                let mut offset = 0;
                let mut uniform = true;
                let mut bindings = Interface::default();
                let members = t.fields.get(fields..end).ok_or(NC_E_INVALID_ARG)?;
                let vertex_record = members.iter().any(ProgramField::has_vertex_format);
                if vertex_record {
                    // Selection retains only reachable declarations. Do not let
                    // an orphaned type avoid the entry's stage and slot checks.
                    let entry = &t.functions[h.entry.index as usize];
                    let params = &t.declarations(entry.locals)[..entry.parameter_count as usize];
                    require(h.stage == GpuShaderStage::Vertex && params.iter().any(|param| param.type_id.index as usize == i))?;
                }
                eligible[i].vertex_record = vertex_record;
                for field in members {
                    let child = earlier(t, field.type_id, i)?;
                    require(!eligible[field.type_id.index as usize].vertex_record)?;
                    let pos = round(offset, child.alignment);
                    require(field.byte_offset == pos)?;
                    if let Some(binding) = Option::<ProgramBinding>::from(field.binding) {
                        bindings.add(t, child.kind, binding, vertex_record.then_some((GpuShaderStage::Vertex, true)))?;
                        uniform = false;
                    } else {
                        require(!vertex_record)?;
                    }
                    let block_align = if matches!(child.kind, T::Array { .. } | T::Struct { .. }) {
                        child.alignment.max(16)
                    } else {
                        child.alignment
                    };
                    uniform &= eligible[field.type_id.index as usize].nested && pos == round(offset, block_align);
                    align = align.max(child.alignment);
                    offset = pos + child.byte_len;
                }
                fields = end;
                let size = round(offset, align);
                eligible[i].root = uniform;
                (align, size, uniform && size.is_multiple_of(16), (4, symbol_ordinal, 0))
            }
            T::Void => (1, 0, false, (5, 0, 0)),
            T::Texture { sampled, count } => {
                require(sampled.valid_shader_type())?;
                require(count != 0 && count <= 16)?;
                (1, 0, false, (6, count, (u32::from(sampled.dimension.0) << 8) | u32::from(sampled.sample.0)))
            }
        };
        bound(size <= 65536)?;
        require(ty.alignment == align && ty.byte_len == size)?;
        eligible[i].nested = nested;
        keys.push(key);
    }
    require(fields == t.fields.len())?;
    keys.sort_unstable();
    require(!keys.windows(2).any(|pair| pair[0] == pair[1]))?;
    let limits = crate::render::shader::BindingLimits::MAX;
    let mut slots = [0u16; 2];
    let mut previous = None;
    for r in &t.resources {
        require(r.stage == h.stage && r.symbol_ordinal < 2 * limits.total() && previous.is_none_or(|old| old < r.symbol_ordinal))?;
        previous = Some(r.symbol_ordinal);
        let ty = t.types.get(r.type_id.index as usize).ok_or(NC_E_INVALID_ARG)?;
        require(ty.byte_len == r.byte_len && r.byte_len <= 16384)?;
        let (texture, mask) = if let T::Texture { count, .. } = ty.kind {
            (
                true,
                crate::render::shader::BindingLimits::mask(r.slot, count, limits.textures).ok_or(NC_E_INVALID_ARG)?,
            )
        } else {
            require(eligible[r.type_id.index as usize].root && r.slot < limits.uniforms)?;
            (false, 1u16 << r.slot)
        };
        let occupied = &mut slots[usize::from(texture)];
        require(*occupied & mask == 0)?;
        *occupied |= mask;
    }
    // Original ordinals include declarations removed by reachability.
    let resources = previous.map_or(0, |last| last + 1);

    for local in &t.locals {
        require(!matches!(t.kind(local.type_id), T::Void | T::Texture { .. }))?;
    }
    for (i, f) in t.functions.iter().enumerate() {
        let entry = i == h.entry.index as usize;
        require(!matches!(t.kind(f.result_type), T::Texture { .. }))?;
        require(!eligible[f.result_type.index as usize].vertex_record)?;
        let mut input = Interface::default();
        let mut previous = None;
        for (index, local) in t.declarations(f.locals).iter().enumerate() {
            require(local.symbol_ordinal < MAX_NODES && previous.is_none_or(|old| old < local.symbol_ordinal))?;
            previous = Some(local.symbol_ordinal);
            let parameter = index < f.parameter_count as usize;
            require(!parameter || (!local.mutable && local.symbol_ordinal == index as u32))?;
            if entry && parameter {
                input.field(t, local.type_id, local.binding.into(), h.stage, true)?;
            } else {
                require(!eligible[local.type_id.index as usize].vertex_record)?;
                require(Option::<ProgramBinding>::from(local.binding).is_none())?;
            }
        }
        if entry {
            let mut output = Interface::default();
            if h.stage == GpuShaderStage::Fragment && t.kind(f.result_type) == T::Void {
                require(Option::<ProgramBinding>::from(f.result_binding).is_none())?;
                continue;
            }
            output.field(t, f.result_type, f.result_binding.into(), h.stage, false)?;

            if h.stage == GpuShaderStage::Vertex {
                require(input.locations <= u64::from(u16::MAX))?;
                require(output.builtins & (1 << Io::Position.raw()) != 0)?;
            } else {
                // Holes between declarations are legal. Each array occupies
                // a consecutive interval entirely inside the color domain.
                require(output.locations < (1 << IoLocation::limit(h.stage, false)))?;
                require(output.locations != 0 || output.builtins & (1 << Io::FragDepth.raw()) != 0)?;
            }
        } else {
            require(Option::<ProgramBinding>::from(f.result_binding).is_none())?;
        }
    }
    output_records(t, h, resources)?;
    Ok(())
}

/// The type and function spans have already been checked. The top
/// source ordinals belong to helper results. An owner may have been
/// expanded away. Four further slots identify the private `modf` types.
fn output_records(t: &ProgramTables, h: &ProgramHeader, resources: u32) -> Result<()> {
    let base = output_structure_base(h.original_function_count).ok_or(NC_E_INVALID_ARG)?;
    let mut ordinary = 0;
    let generated = |id| matches!(t.kind(id), T::Struct { symbol_ordinal, .. } if symbol_ordinal >= base);
    let mut owners = [None; DECLARATIONS as usize];
    for (i, f) in t.functions.iter().enumerate() {
        owners[f.symbol_ordinal as usize] = Some(f.result_type);
        if let T::Struct { symbol_ordinal, .. } = t.kind(f.result_type)
            && symbol_ordinal >= base
        {
            require(i != h.entry.index as usize && symbol_ordinal - base == f.symbol_ordinal)?;
        }
        for param in &t.declarations(f.locals)[..f.parameter_count as usize] {
            require(!generated(param.type_id))?;
        }
    }
    for r in &t.resources {
        require(!generated(r.type_id))?;
    }
    for (i, ty) in t.types.iter().enumerate() {
        match ty.kind {
            T::Array { element_type, .. } => require(!generated(element_type))?,
            T::Struct { fields, symbol_ordinal } => {
                let result = symbol_ordinal >= base;
                if symbol_ordinal >= MODF_BASE {
                    // The bounds check in the first pass guarantees width
                    // 1 through 4. This namespace has no function owner.
                    let width = (symbol_ordinal - MODF_BASE + 1) as u8;
                    require(fields.count == 2)?;
                    for member in t.members(fields) {
                        let ty = t.kind(member.type_id);
                        require(ty.component() == Some(S::Float) && ty.width() == Some(width))?;
                    }
                } else if result {
                    let owner = symbol_ordinal - base;
                    require(fields.count <= 17 && owner != t.functions[h.entry.index as usize].symbol_ordinal)?;
                    require(owners[owner as usize].is_none_or(|id| id.index as usize == i))?;
                } else {
                    ordinary = symbol_ordinal + 1;
                }
                for field in t.members(fields) {
                    require(!generated(field.type_id) && (!result || Option::<ProgramBinding>::from(field.binding).is_none()))?;
                }
            }
            _ => {}
        }
    }
    require(ordinary + resources <= base)
}

/// Distinct locations and builtins for one structure or entry direction.
#[derive(Default)]
struct Interface {
    /// One bit per logical user location. Check the domain before shifting.
    locations: u64,
    /// One bit per admitted builtin.
    builtins: u8,
}
impl Interface {
    /// An unbound parameter or return value must be a flat, bound structure.
    fn field(&mut self, t: &ProgramTables, id: TypeId, binding: Option<ProgramBinding>, stage: GpuShaderStage, input: bool) -> Result<()> {
        let direction = Some((stage, input));
        match (binding, t.kind(id)) {
            (Some(binding), ty) => self.add(t, ty, binding, direction),
            (None, T::Struct { fields, .. }) => {
                for member in t.members(fields) {
                    self.add(
                        t,
                        t.kind(member.type_id),
                        Option::<ProgramBinding>::from(member.binding).ok_or(NC_E_INVALID_ARG)?,
                        direction,
                    )?;
                }
                Ok(())
            }
            _ => Err(NC_E_INVALID_ARG),
        }
    }

    /// Validate direct binding shape even when the structure is only used locally.
    fn add(&mut self, t: &ProgramTables, ty: T, binding: ProgramBinding, direction: Option<(GpuShaderStage, bool)>) -> Result<()> {
        match binding {
            ProgramBinding::Location { location, qualifier, vertex_format } => {
                let (element, elements) = match ty {
                    T::Array { element_type, count, .. } => (t.kind(element_type), u8::try_from(count).map_err(|_| NC_E_INVALID_ARG)?),
                    _ => (ty, 1),
                };
                let (scalar, components, columns) = match element {
                    T::Scalar(s) => (s, 1, 1),
                    T::Vector { scalar, lanes } => (scalar, lanes, 1),
                    T::Matrix { columns, rows, .. } => (S::Float, rows, columns),
                    _ => return Err(NC_E_INVALID_ARG),
                };
                let kind = match scalar {
                    S::Float => ShaderScalar::Float32,
                    S::Uint => ShaderScalar::Uint32,
                    S::Sint => ShaderScalar::Sint32,
                    _ => return Err(NC_E_INVALID_ARG),
                };
                let io = IoLocation {
                    location,
                    first_location: location,
                    columns,
                    elements,
                    shape: IoShape { kind, components },
                    qualifier,
                    vertex_format: vertex_format.into(),
                };
                if io.vertex_format.is_some() {
                    // Even a one-element array looks like a single leaf in reflection.
                    require(ty.width().is_some() && direction == Some((GpuShaderStage::Vertex, true)))?;
                }
                if direction == Some((GpuShaderStage::Fragment, false)) {
                    require(columns == 1)?;
                }
                let mask = io.mask().ok_or(NC_E_INVALID_ARG)?;
                require(self.locations & mask == 0)?;
                self.locations |= mask;
            }
            ProgramBinding::Builtin(b) => {
                let (expected, allowed) = match b {
                    Io::Position => (
                        T::Vector { scalar: S::Float, lanes: 4 },
                        direction.is_none_or(|(stage, input)| input == (stage == GpuShaderStage::Fragment)),
                    ),
                    Io::VertexIndex | Io::InstanceIndex => (T::Scalar(S::Uint), direction.is_none_or(|pair| pair == (GpuShaderStage::Vertex, true))),
                    Io::FrontFacing => (T::Scalar(S::Bool), direction.is_none_or(|pair| pair == (GpuShaderStage::Fragment, true))),
                    Io::PointSize => (T::Scalar(S::Float), direction.is_none_or(|pair| pair == (GpuShaderStage::Vertex, false))),
                    Io::DepthRange => (T::Vector { scalar: S::Float, lanes: 3 }, direction.is_none_or(|(_, input)| input)),
                    Io::PointCoord => (
                        T::Vector { scalar: S::Float, lanes: 2 },
                        direction.is_none_or(|pair| pair == (GpuShaderStage::Fragment, true)),
                    ),
                    Io::FragDepth => (T::Scalar(S::Float), direction.is_none_or(|pair| pair == (GpuShaderStage::Fragment, false))),
                    _ => return Err(NC_E_INVALID_ARG),
                };
                require(expected == ty && allowed && self.builtins & (1 << b.raw()) == 0)?;
                self.builtins |= 1 << b.raw();
            }
        }
        Ok(())
    }
}
