//! Construct checked module rows.
//! Declarations share IDs. Each expression use has a distinct postorder row.
use super::{CompileError, ir::*};
use neocogi_platform_contracts::render::shader::{ast::ProgramTables, ir::*};

/// No partially built arena escapes on an error.
type Result<T> = std::result::Result<T, CompileError>;

/// The containing field or local already owns the IO type.
pub(super) fn binding(value: &Option<Binding>) -> Option<ProgramBinding> {
    Some(match value.as_ref()? {
        Binding::Builtin(io) => ProgramBinding::Builtin((*io).into()),
        Binding::Location(io) => ProgramBinding::Location {
            location: io.location,
            qualifier: io.qualifier,
        },
    })
}

/// Lengths are checked at the append boundary, including temporary spans.
pub(super) fn count(n: usize) -> Result<u32> {
    u32::try_from(n).map_err(|_| CompileError::Limit)
}

/// Reserve a complete span before exposing any of its rows to the builder.
pub(super) fn reserve<T>(rows: &mut Vec<T>, n: usize) -> Result<u32> {
    let first = count(rows.len())?;
    first.checked_add(count(n)?).ok_or(CompileError::Limit)?;
    rows.try_reserve(n).map_err(|_| CompileError::Allocation)?;
    Ok(first)
}

/// Reserve and return the absolute ID of a new occurrence.
pub(super) fn push<T>(rows: &mut Vec<T>, value: T) -> Result<u32> {
    let index = reserve(rows, 1)?;
    rows.push(value);
    Ok(index)
}

/// Append direct children together, after any nested argument lists or blocks.
pub(super) fn append<T>(rows: &mut Vec<T>, mut children: Vec<T>) -> Result<u32> {
    let first = reserve(rows, children.len())?;
    rows.append(&mut children);
    Ok(first)
}

/// Positions at the start of a function. Only the local base is needed by
/// the checker. Structural cursors are consumed together at completion.
pub(super) struct Start {
    /// Absolute index of the first parameter or local.
    pub base: u32,
    /// First statement row.
    s: u32,
    /// First expression row.
    x: u32,
    /// First argument slot.
    o: u32,
}

/// Array elements cannot be arrays. Keep at most one row per plain shape
/// (27 builtin shapes plus structures) and intern lengths within that shape.
/// Each ordered list has at most 4096 entries. No recursive key is cloned.
struct Shape {
    /// A non-array semantic type, independent of the arena's type numbering.
    key: Ty,
    /// The unique definition of this scalar, vector, matrix or nominal type.
    id: TypeId,
    /// Array length to type ID, sorted for logarithmic lookup.
    arrays: Vec<(u32, TypeId)>,
}

/// All source borrows end when the completed rows move into the immutable owner.
pub(super) struct Builder<'a> {
    /// Source of the checked layout rules.
    source: &'a Module,
    /// Generation under construction, discarded on any failure.
    pub(super) rows: ProgramTables,
    /// Sorted non-array shapes, including nominal structure identities.
    shapes: Vec<Shape>,
}

impl<'a> Builder<'a> {
    /// Intern one semantic type after its element dependency. Select the
    /// bucket by semantic type before looking up the optional array length.
    pub(super) fn ty(&mut self, ty: &Ty) -> Result<TypeId> {
        let (element, length) = match ty {
            Ty::Array(element, length) => (element.as_ref(), Some(*length)),
            other => (other, None),
        };
        let slot = match self.shapes.binary_search_by(|s| s.key.cmp(element)) {
            Ok(slot) => slot,
            Err(slot) => {
                use ProgramType as T;
                let (alignment, byte_len) = self.source.layout(element);
                let kind = match *element {
                    Ty::Void => T::Void,
                    Ty::Texture(sampled, count) => T::Texture { sampled, count },
                    Ty::Scalar(s) => T::Scalar(s.into()),
                    Ty::Vector(s, lanes) => T::Vector { scalar: s.into(), lanes },
                    Ty::Matrix(columns, rows) => T::Matrix {
                        columns,
                        rows,
                        column_stride: byte_len / u32::from(columns),
                    },
                    Ty::Array(..) | Ty::Struct(_) => return Err(CompileError::Invalid("missing element declaration".into())),
                };
                let id = TypeId {
                    index: push(&mut self.rows.types, ProgramTypeInfo { kind, alignment, byte_len })?,
                };
                reserve(&mut self.shapes, 1)?;
                self.shapes.insert(
                    slot,
                    Shape {
                        key: element.clone(),
                        id,
                        arrays: Vec::new(),
                    },
                );
                slot
            }
        };
        let shape = &mut self.shapes[slot];
        let Some(count) = length else {
            return Ok(shape.id);
        };
        match shape.arrays.binary_search_by_key(&count, |v| v.0) {
            Ok(i) => Ok(shape.arrays[i].1),
            Err(i) => {
                let info = self.rows.types[shape.id.index as usize];
                let alignment = info.alignment;
                let stride = info.byte_len.div_ceil(alignment) * alignment;
                let kind = ProgramType::Array { element_type: shape.id, count, stride };
                let byte_len = stride.checked_mul(count).ok_or(CompileError::Limit)?;
                let id = TypeId {
                    index: push(&mut self.rows.types, ProgramTypeInfo { kind, alignment, byte_len })?,
                };
                reserve(&mut shape.arrays, 1)?;
                shape.arrays.insert(i, (count, id));
                Ok(id)
            }
        }
    }

    /// Structures preserve ordinal order and nominal identity even if two
    /// declarations have identical layouts. Field indices stay relative.
    fn structure(&mut self, i: usize, structure: &'a Structure) -> Result<()> {
        let first = reserve(&mut self.rows.fields, structure.fields.len())?;
        let (mut alignment, mut end) = (1, 0u32);
        for field in &structure.fields {
            let type_id = self.ty(&field.ty)?;
            let member = self.rows.types[type_id.index as usize];
            alignment = alignment.max(member.alignment);
            let byte_offset = end.div_ceil(member.alignment) * member.alignment;
            end = byte_offset + member.byte_len;
            self.rows.fields.push(ProgramField {
                type_id,
                byte_offset,
                binding: binding(&field.binding).into(),
            });
        }
        let fields = FieldSpan {
            first,
            count: count(structure.fields.len())?,
        };
        let symbol_ordinal = count(i)?;
        #[cfg(feature = "extended-rendering")]
        let symbol_ordinal = if let Some(first) = self.source.modf_base
            && i >= first
        {
            neocogi_platform_contracts::render::shader::ast::MODF_BASE + count(i - first)?
        } else if let Some(owner) = self.source.functions.iter().position(|f| f.outputs.structure == Some(i)) {
            let base =
                neocogi_platform_contracts::render::shader::ast::output_structure_base(count(self.source.functions.len())?).ok_or(CompileError::Limit)?;
            base + count(owner)?
        } else {
            symbol_ordinal
        };
        let kind = ProgramType::Struct { fields, symbol_ordinal };
        let byte_len = end.div_ceil(alignment) * alignment;
        let id = TypeId {
            index: push(&mut self.rows.types, ProgramTypeInfo { kind, alignment, byte_len })?,
        };
        let key = Ty::Struct(i);
        let slot = self.shapes.partition_point(|s| s.key < key);
        reserve(&mut self.shapes, 1)?;
        self.shapes.insert(slot, Shape { key, id, arrays: Vec::new() });
        Ok(())
    }

    /// Resolve all type and resource declarations in source order. Forward
    /// helper calls use source ordinals until the later selection pass.
    pub(super) fn all(m: &'a Module) -> Result<Self> {
        let mut b = Self::new(m);
        for (i, structure) in m.structures.iter().enumerate() {
            b.structure(i, structure)?;
        }
        for (i, r) in m.resources.iter().enumerate() {
            let type_id = b.ty(&r.ty)?;
            let row = ProgramResource {
                type_id,
                symbol_ordinal: count(i)?,
                stage: r.stage,
                slot: r.slot,
                byte_len: b.rows.types[type_id.index as usize].byte_len,
            };
            push(&mut b.rows.resources, row)?;
        }
        Ok(b)
    }
    /// Empty type interner, local to this generation.
    fn new(m: &'a Module) -> Self {
        Self {
            source: m,
            rows: ProgramTables::default(),
            shapes: Vec::new(),
        }
    }

    /// Drop the interner before effect checking.
    pub(super) fn into_rows(self) -> ProgramTables {
        self.rows
    }

    /// Snapshot owner cursors before appending a body.
    pub(super) fn start(&self) -> Result<Start> {
        Ok(Start {
            base: count(self.rows.locals.len())?,
            s: count(self.rows.statements.len())?,
            x: count(self.rows.expressions.len())?,
            o: count(self.rows.operands.len())?,
        })
    }

    /// Partition all function-owned tables using their actual high water marks.
    pub(super) fn finish(&mut self, i: usize, f: &Function, locals: &[Local], start: Start, body: StatementSpan) -> Result<FunctionId> {
        let Start { base, s, x, o } = start;
        reserve(&mut self.rows.locals, locals.len())?;
        for (j, decl) in locals.iter().enumerate() {
            let type_id = self.ty(&decl.ty)?;
            self.rows.locals.push(ProgramLocal {
                type_id,
                symbol_ordinal: count(j)?,
                mutable: decl.mutable,
                binding: f.params.get(j).and_then(|p| binding(&p.binding)).into(),
            });
        }
        #[cfg(feature = "extended-rendering")]
        let result_type = self.ty(&f.outputs.structure.map(Ty::Struct).unwrap_or_else(|| f.result.ty.clone()))?;
        #[cfg(not(feature = "extended-rendering"))]
        let result_type = self.ty(&f.result.ty)?;
        let parameter_count = f.params.len();
        #[cfg(feature = "extended-rendering")]
        let parameter_count = f.outputs.input_count(parameter_count);
        let row = ProgramFunction {
            symbol_ordinal: count(i)?,
            parameter_count: count(parameter_count)?,
            result_type,
            result_binding: binding(&f.result.binding).into(),
            locals: LocalSpan {
                first: LocalId { index: base },
                count: count(locals.len())?,
            },
            expressions: ExprSpan {
                first: ExprId { index: x },
                count: count(self.rows.expressions.len())? - x,
            },
            operands: OperandSpan {
                first: o,
                count: count(self.rows.operands.len())? - o,
            },
            statements: StatementSpan {
                first: StmtId { index: s },
                count: count(self.rows.statements.len())? - s,
            },
            body,
        };
        Ok(FunctionId {
            index: push(&mut self.rows.functions, row)?,
        })
    }

    /// Record a complete block after its children.
    pub(super) fn statements(&mut self, stmts: Vec<ProgramStatement>) -> Result<StatementSpan> {
        let count = count(stmts.len())?;
        let first = StmtId {
            index: append(&mut self.rows.statements, stmts)?,
        };
        Ok(StatementSpan { first, count })
    }
}

#[cfg(test)]
mod tests;
