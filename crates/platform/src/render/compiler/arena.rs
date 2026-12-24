//! Build a selected arena alongside the checked tree during writer migration.
//! Declarations share IDs. Each expression use has a distinct postorder row.
use super::{CompileError, ir::*, program::Program, select};
use neocogi_platform_contracts::render::shader::{ast::ProgramTables, ir::*};
use std::collections::HashMap;

/// No partially built arena escapes on an error.
type Result<T> = std::result::Result<T, CompileError>;

/// Require an explicit case for every source operation, independent of its
/// Rust discriminant. This translation disappears with the source tree.
macro_rules! tags {
    ($old:ident,$new:ident,$($name:ident),+ $(,)?)=>{
        impl From<$old> for $new {
            fn from(tag:$old)->Self{match tag{$($old::$name=>$new::$name),+}}
        }
    }
}
tags!(Scalar, ProgramScalar, Float, Sint, Uint, Bool);
tags!(BuiltinIo, ProgramBuiltinIo, Position, VertexIndex, InstanceIndex, FrontFacing);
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
fn binding(value: &Option<Binding>) -> Option<ProgramBinding> {
    Some(match value.as_ref()? {
        Binding::Builtin(io) => ProgramBinding::Builtin((*io).into()),
        Binding::Location(io) => ProgramBinding::Location {
            location: io.location,
            qualifier: io.qualifier,
        },
    })
}

/// Lengths are checked at the append boundary, including temporary spans.
fn count(n: usize) -> Result<u32> {
    u32::try_from(n).map_err(|_| CompileError::Limit)
}

/// Reserve a complete span before exposing any of its rows to the builder.
fn reserve<T>(rows: &mut Vec<T>, n: usize) -> Result<u32> {
    let first = count(rows.len())?;
    first.checked_add(count(n)?).ok_or(CompileError::Limit)?;
    rows.try_reserve(n).map_err(|_| CompileError::Allocation)?;
    Ok(first)
}

/// Reserve and return the absolute ID of a new occurrence.
fn push<T>(rows: &mut Vec<T>, value: T) -> Result<u32> {
    let index = reserve(rows, 1)?;
    rows.push(value);
    Ok(index)
}

/// Append direct children together, after any nested argument lists or blocks.
fn append<T>(rows: &mut Vec<T>, mut children: Vec<T>) -> Result<u32> {
    let first = reserve(rows, children.len())?;
    rows.append(&mut children);
    Ok(first)
}

/// A missing mapping is a compiler inconsistency, never an implicit reference
/// to the first selected declaration.
fn mapped<T: Copy>(map: &[Option<T>], i: usize) -> Result<T> {
    map.get(i)
        .copied()
        .flatten()
        .ok_or_else(|| CompileError::Invalid("missing selected declaration".into()))
}

/// All source borrows end when the completed rows move into the immutable owner.
struct Builder<'a> {
    /// Source of the checked layout rules during migration.
    source: &'a Module,
    /// Generation under construction, discarded on any failure.
    rows: ProgramTables,
    /// Non-nominal types keyed structurally, never iterated for output order.
    types: HashMap<&'a Ty, TypeId>,
    /// Structure ordinal to selected type. No forward type references.
    structures: [Option<TypeId>; MAX_DECLARATIONS],
    /// Resource ordinal to selected resource.
    resources: [Option<ResourceId>; 16],
    /// Original function ordinal to selected function, filled callee first.
    functions: [Option<FunctionId>; MAX_DECLARATIONS],
}

impl<'a> Builder<'a> {
    /// Intern one semantic type after any array element dependency.
    fn ty(&mut self, ty: &'a Ty) -> Result<TypeId> {
        if let Ty::Struct(i) = ty {
            return mapped(&self.structures, *i);
        }
        if let Some(&id) = self.types.get(ty) {
            return Ok(id);
        }
        use ProgramType as T;
        let (alignment, byte_len) = self.source.layout(ty);
        let kind = match *ty {
            Ty::Struct(_) => unreachable!(),
            Ty::Void => T::Void,
            Ty::Texture => T::Texture,
            Ty::Scalar(s) => T::Scalar(s.into()),
            Ty::Vector(s, lanes) => T::Vector { scalar: s.into(), lanes },
            Ty::Matrix(columns, rows) => T::Matrix {
                columns,
                rows,
                column_stride: byte_len / u32::from(columns),
            },
            Ty::Array(ref el, count) => T::Array {
                element_type: self.ty(el)?,
                count,
                stride: byte_len / count,
            },
        };
        let id = TypeId {
            index: push(&mut self.rows.types, ProgramTypeInfo { kind, alignment, byte_len })?,
        };
        self.types.try_reserve(1).map_err(|_| CompileError::Allocation)?;
        self.types.insert(ty, id);
        Ok(id)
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
        self.structures[i] = Some(TypeId {
            index: push(&mut self.rows.types, ProgramTypeInfo { kind, alignment, byte_len })?,
        });
        Ok(())
    }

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
            E::Literal(l) => K::Literal(match *l {
                Literal::Bool(v) => ProgramLiteral::Bool(v),
                Literal::Float(v) => ProgramLiteral::Float(v.to_bits()),
                Literal::Sint(v) => ProgramLiteral::Sint(v),
                Literal::Uint(v) => ProgramLiteral::Uint(v),
            }),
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
        let first = StmtId {
            index: append(&mut self.rows.statements, direct)?,
        };
        Ok(StatementSpan { first, count: count(stmts.len())? })
    }

    /// Partition all function-owned tables using their actual high water marks.
    fn function(&mut self, i: usize, f: &'a Function) -> Result<()> {
        let base = reserve(&mut self.rows.locals, f.locals.len())?;
        for (j, decl) in f.locals.iter().enumerate() {
            let type_id = self.ty(&decl.ty)?;
            self.rows.locals.push(ProgramLocal {
                type_id,
                symbol_ordinal: count(j)?,
                mutable: decl.mutable,
                binding: f.params.get(j).and_then(|p| binding(&p.binding)).into(),
            });
        }
        let result_type = self.ty(&f.result.ty)?;
        let s = count(self.rows.statements.len())?;
        let x = count(self.rows.expressions.len())?;
        let o = count(self.rows.operands.len())?;
        let body = self.block(base, &f.body)?;
        let row = ProgramFunction {
            symbol_ordinal: count(i)?,
            parameter_count: count(f.params.len())?,
            result_type,
            result_binding: binding(&f.result.binding).into(),
            locals: LocalSpan {
                first: LocalId { index: base },
                count: count(f.locals.len())?,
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
        self.functions[i] = Some(FunctionId {
            index: push(&mut self.rows.functions, row)?,
        });
        Ok(())
    }
}

/// Select the optimized closure. Only the entry name survives source release.
pub(super) fn freeze(m: &Module, index: usize) -> Result<Program> {
    let f = &m.functions[index];
    let stage = f.stage.ok_or_else(|| CompileError::Invalid("missing shader stage".into()))?;
    let functions = select::reachable(m, index)?;
    let mut b = Builder {
        source: m,
        rows: ProgramTables::default(),
        types: HashMap::new(),
        structures: [None; MAX_DECLARATIONS],
        resources: [None; 16],
        functions: [None; MAX_DECLARATIONS],
    };
    for i in select::referenced_structures(m, &functions) {
        b.structure(i, &m.structures[i])?;
    }
    for &i in &f.resources {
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
