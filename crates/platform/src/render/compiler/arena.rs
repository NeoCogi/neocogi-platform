//! Construct checked module rows and selected writer snapshots.
//! Declarations share IDs. Each expression use has a distinct postorder row.
use super::{CompileError, ir::*};
#[cfg(any(test, feature = "test-support"))]
use super::{program::Program, select};
use neocogi_platform_contracts::render::shader::{ast::ProgramTables, ir::*};

/// No partially built arena escapes on an error.
type Result<T> = std::result::Result<T, CompileError>;

/// Require an explicit case for every source operation, independent of its
/// Rust discriminant. This translation disappears with the source tree.
macro_rules! tags {
    ($old:ident,$new:ident,$($name:ident),+ $(,)?)=>{
        impl From<$old> for $new {
            fn from(tag:$old)->Self{match tag{$($old::$name=>$new::$name),+}}
        }
        impl $old {
            /// Only called on an internally generated or admitted tag.
            pub(super) fn from_tag(tag:$new)->Self{
                match tag{$($new::$name=>Self::$name),+, _=>unreachable!("checked discriminant")}
            }
        }
    }
}
tags!(Scalar, ProgramScalar, Float, Sint, Uint, Bool);
impl From<BuiltinIo> for ProgramBuiltinIo {
    fn from(tag: BuiltinIo) -> Self {
        match tag {
            BuiltinIo::Position => Self::Position,
            BuiltinIo::VertexIndex => Self::VertexIndex,
            BuiltinIo::InstanceIndex => Self::InstanceIndex,
            BuiltinIo::FrontFacing => Self::FrontFacing,
        }
    }
}
tags!(Unary, ProgramUnary, Negate, Not, Complement);
tags!(
    Binary,
    ProgramBinary,
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    And,
    Or,
    BitAnd,
    BitOr,
    Xor,
    ShiftLeft,
    ShiftRight
);
tags!(
    Builtin,
    ProgramBuiltin,
    Abs,
    Min,
    Max,
    Clamp,
    Floor,
    Ceil,
    Fract,
    Round,
    Trunc,
    Sqrt,
    InverseSqrt,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Atan2,
    Exp,
    Exp2,
    Log,
    Log2,
    Pow,
    Dot,
    Cross,
    Normalize,
    Length,
    Distance,
    Reflect,
    Mix,
    Select,
    Dpdx,
    Dpdy,
    Fwidth,
    Sample,
    SampleLevel,
    Load,
    Dimensions,
    All,
    Any
);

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

/// A missing mapping is a compiler inconsistency, never an implicit reference
/// to the first selected declaration.
#[cfg(any(test, feature = "test-support"))]
fn mapped<T: Copy>(map: &[Option<T>], i: usize) -> Result<T> {
    map.get(i)
        .copied()
        .flatten()
        .ok_or_else(|| CompileError::Invalid("missing selected declaration".into()))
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
    /// Source of the checked layout rules during migration.
    source: &'a Module,
    /// Generation under construction, discarded on any failure.
    pub(super) rows: ProgramTables,
    /// Sorted non-array shapes, including nominal structure identities.
    shapes: Vec<Shape>,
    #[cfg(any(test, feature = "test-support"))]
    /// Resource ordinal to selected resource.
    resources: [Option<ResourceId>; 16],
    #[cfg(any(test, feature = "test-support"))]
    /// Original function ordinal to selected function, filled callee first.
    functions: [Option<FunctionId>; MAX_DECLARATIONS],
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
                    Ty::Texture => T::Texture,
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
        let kind = ProgramType::Struct { fields, symbol_ordinal: count(i)? };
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
    /// Empty type interner and declaration maps, local to this generation.
    fn new(m: &'a Module) -> Self {
        Self {
            source: m,
            rows: ProgramTables::default(),
            shapes: Vec::new(),
            #[cfg(any(test, feature = "test-support"))]
            resources: [None; 16],
            #[cfg(any(test, feature = "test-support"))]
            functions: [None; MAX_DECLARATIONS],
        }
    }

    /// Drop the interner and all temporary ID maps before effect checking.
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
        let result_type = self.ty(&f.result.ty)?;
        let row = ProgramFunction {
            symbol_ordinal: count(i)?,
            parameter_count: count(f.params.len())?,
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

/// Portable row type back to a semantic type key for the existing optimizer.
/// Arrays contain no array elements, so at most one further lookup is needed.
pub(super) fn semantic(t: &ProgramTables, id: TypeId) -> Ty {
    use ProgramType as T;
    match t.kind(id) {
        T::Scalar(s) => Ty::Scalar(Scalar::from_tag(s)),
        T::Vector { scalar, lanes } => Ty::Vector(Scalar::from_tag(scalar), lanes),
        T::Matrix { columns, rows, .. } => Ty::Matrix(columns, rows),
        T::Array { element_type, count, .. } => Ty::Array(Box::new(semantic(t, element_type)), count),
        T::Struct { symbol_ordinal, .. } => Ty::Struct(symbol_ordinal as usize),
        T::Void => Ty::Void,
        T::Texture => Ty::Texture,
    }
}

impl From<Literal> for ProgramLiteral {
    fn from(value: Literal) -> Self {
        match value {
            Literal::Float(v) => Self::Float(v.to_bits()),
            Literal::Bool(v) => Self::Bool(v),
            Literal::Uint(v) => Self::Uint(v),
            Literal::Sint(v) => Self::Sint(v),
        }
    }
}
impl From<ProgramLiteral> for Literal {
    fn from(value: ProgramLiteral) -> Self {
        match value {
            ProgramLiteral::Float(v) => Self::Float(f32::from_bits(v)),
            ProgramLiteral::Bool(v) => Self::Bool(v),
            ProgramLiteral::Uint(v) => Self::Uint(v),
            ProgramLiteral::Sint(v) => Self::Sint(v),
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl<'a> Builder<'a> {
    /// Nested calls cannot split their parent's argument list.
    fn arguments(&mut self, base: u32, args: &'a [Expr]) -> Result<OperandSpan> {
        let mut direct = Vec::new();
        reserve(&mut direct, args.len())?;
        for arg in args {
            direct.push(self.expression(base, arg)?);
        }
        Ok(OperandSpan {
            first: append(&mut self.rows.operands, direct)?,
            count: count(args.len())?,
        })
    }

    /// Base is the first local of this function. The enclosing local span has
    /// already reserved every declaration, including optimizer temporaries.
    fn expression(&mut self, base: u32, expr: &'a Expr) -> Result<ExprId> {
        use ExprKind as E;
        use ProgramExprKind as K;
        let type_id = self.ty(&expr.ty)?;
        let kind = match &expr.kind {
            E::Local(i) => K::Local(LocalId { index: base + count(*i)? }),
            E::Resource(i) => K::Resource(mapped(&self.resources, *i)?),
            E::Literal(l) => K::Literal((*l).into()),
            E::Field(value, i) => K::Field {
                base: self.expression(base, value)?,
                member: MemberIndex { index: count(*i)? },
            },
            E::Swizzle(value, indices) => {
                let mut lanes = [0; 4];
                lanes[..indices.len()].copy_from_slice(indices);
                K::Swizzle {
                    base: self.expression(base, value)?,
                    lanes,
                    count: indices.len() as u8,
                }
            }
            E::Index(value, index, n) => K::Index {
                base: self.expression(base, value)?,
                index: self.expression(base, index)?,
                count: *n,
            },
            E::Unary(op, operand) => K::Unary {
                op: (*op).into(),
                operand: self.expression(base, operand)?,
            },
            E::Binary(op, a, b) => K::Binary {
                op: (*op).into(),
                left: self.expression(base, a)?,
                right: self.expression(base, b)?,
            },
            E::Construct(args) => K::Construct(self.arguments(base, args)?),
            E::Builtin(op, args) => K::Builtin {
                op: (*op).into(),
                args: self.arguments(base, args)?,
            },
            E::Call(i, args) => K::Call {
                function: mapped(&self.functions, *i)?,
                args: self.arguments(base, args)?,
            },
        };
        let row = ProgramExpression {
            type_id,
            kind,
            runtime_operand: expr.runtime_operand.into(),
        };
        Ok(ExprId {
            index: push(&mut self.rows.expressions, row)?,
        })
    }

    /// Record sub-blocks first while retaining lexical order in each span.
    fn block(&mut self, base: u32, stmts: &'a [Stmt]) -> Result<StatementSpan> {
        use ProgramStatement as S;
        let mut direct = Vec::new();
        reserve(&mut direct, stmts.len())?;
        let local = |i: usize| LocalId { index: base + i as u32 };
        for stmt in stmts {
            direct.push(match stmt {
                Stmt::Let(i, init) => S::Let {
                    local: local(*i),
                    initializer: init.as_ref().map(|v| self.expression(base, v)).transpose()?.into(),
                },
                Stmt::Capture(i, v) => S::Capture {
                    local: local(*i),
                    value: self.expression(base, v)?,
                },
                Stmt::Borrow(i, v) => S::Borrow {
                    local: local(*i),
                    source: self.expression(base, v)?,
                },
                Stmt::Store(dst, v) => S::Store {
                    destination: self.expression(base, dst)?,
                    value: self.expression(base, v)?,
                },
                Stmt::Return(value) => S::Return(value.as_ref().map(|v| self.expression(base, v)).transpose()?.into()),
                Stmt::If(cond, yes, no) => S::If {
                    condition: self.expression(base, cond)?,
                    then_block: self.block(base, yes)?,
                    else_block: self.block(base, no)?,
                },
                Stmt::While(cond, body) => S::While {
                    condition: self.expression(base, cond)?,
                    body: self.block(base, body)?,
                },
                Stmt::Break => S::Break,
                Stmt::Continue => S::Continue,
            });
        }
        self.statements(direct)
    }

    /// Freeze an already rewritten function while legacy writers coexist.
    fn function(&mut self, i: usize, f: &'a Function) -> Result<()> {
        let start = self.start()?;
        let body = self.block(start.base, &f.body)?;
        self.functions[i] = Some(self.finish(i, f, &f.locals, start, body)?);
        Ok(())
    }
}

#[cfg(any(test, feature = "test-support"))]
/// Select the optimized closure. Only the entry name survives source release.
pub(super) fn freeze(m: &Module, index: usize) -> Result<Program> {
    let f = &m.functions[index];
    let stage = f.stage.ok_or_else(|| CompileError::Invalid("missing shader stage".into()))?;
    let functions = select::reachable(m, index)?;
    let mut b = Builder::new(m);
    for i in select::referenced_structures(m, &functions) {
        b.structure(i, &m.structures[i])?;
    }
    for i in f.resources.indices() {
        let r = &m.resources[i];
        let type_id = b.ty(&r.ty)?;
        let row = ProgramResource {
            type_id,
            symbol_ordinal: count(i)?,
            stage: r.stage,
            slot: r.slot,
            byte_len: b.rows.types[type_id.index as usize].byte_len,
        };
        b.resources[i] = Some(ResourceId { index: push(&mut b.rows.resources, row)? });
    }
    for i in functions {
        b.function(i, &m.functions[i])?;
    }
    reserve(&mut b.rows.strings, f.name.len())?;
    b.rows.strings.extend_from_slice(f.name.as_bytes());
    Program::new(b.rows, stage, mapped(&b.functions, index)?, count(m.functions.len())?)
}

#[cfg(test)]
mod tests;
