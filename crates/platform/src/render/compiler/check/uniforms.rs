//! Stage-local value uniforms share one explicit block per slot. Their
//! source names are resolved before the V2 boundary so native writers see
//! only ordinary structure fields, column projections and typed conversions.
use super::*;
use ProgramExprKind as E;
use Scalar::*;

impl Module {
    /// Resolve a public value name without exposing the private block name.
    pub(super) fn value_uniform(&self, name: &str) -> Option<&ValueUniform> {
        self.values.iter().find(|v| {
            let Ty::Struct(i) = self.resources[v.resource].ty else { unreachable!() };
            self.structures[i].fields[v.member].name == name
        })
    }
}

/// Ordinary uniforms may be interleaved with named types and other bindings.
/// Delay creating the physical structures until every field type precedes
/// its block, including a later array of a newly declared structure.
#[derive(Default)]
pub(super) struct Blocks(Vec<Block>);

/// One slot being populated in source order. Finalization consumes it.
struct Block {
    /// Stage owning this slot.
    stage: GpuShaderStage,
    /// Explicit uniform slot in that stage.
    slot: u32,
    /// Logical fields before storage padding and boolean conversion.
    fields: Vec<Field>,
}

impl Blocks {
    /// Check module-wide name uniqueness before resolving any helper bodies.
    pub(super) fn contains(&self, name: &str) -> bool {
        self.0.iter().any(|block| block.fields.iter().any(|field| field.name == name))
    }

    /// A claimed slot must belong to this collection. Named blocks cannot
    /// be extended by later value declarations.
    pub(super) fn add(&mut self, field: Field, stage: GpuShaderStage, slot: u32, claimed: bool) -> Result<(), CheckError> {
        let error = |message: &str| Diagnostic {
            offset: field.offset,
            message: message.into(),
        };
        if matches!(field.ty, Ty::Void | Ty::Texture(..)) {
            return Err(error("expected a uniform value type").into());
        }
        if claimed {
            let block = self
                .0
                .iter_mut()
                .find(|b| b.stage == stage && b.slot == slot)
                .ok_or_else(|| error("uniform slot already holds a named block"))?;
            if block.fields.len() >= 64 {
                return Err(error("a packed uniform block holds at most 64 fields").into());
            }
            block.fields.push(field);
        } else {
            self.0.push(Block { stage, slot, fields: vec![field] });
        }
        Ok(())
    }

    /// One structure and one binding per slot enter the existing V2 domain.
    /// Unused members stay in place so different entries agree on offsets.
    pub(super) fn finish(self, module: &mut Module, root: &Node<'_>) -> Result<(), CheckError> {
        if module.structures.len() + module.resources.len() + module.functions.len() + self.0.len() * 2 > MAX_DECLARATIONS {
            return Err(root.error("expanded module declaration limit is 256").into());
        }
        for Block { stage, slot, mut fields } in self.0 {
            let offset = fields[0].offset;
            let resource = module.resources.len();
            for (member, field) in fields.iter_mut().enumerate() {
                let logical = field.ty.clone();
                match field.ty {
                    Ty::Scalar(Bool) => field.ty = Ty::Scalar(Uint),
                    Ty::Vector(Bool, n) => field.ty = Ty::Vector(Uint, n),
                    Ty::Matrix(c, 2) => field.ty = Ty::Matrix(c, 4),
                    _ => {}
                }
                module.values.push(ValueUniform { resource, member, logical });
            }
            let ty = Ty::Struct(module.structures.len());
            module.structures.push(Structure {
                name: format!("$values{resource}"),
                fields,
            });
            if !module.uniform_type(&ty, true) || module.layout(&ty).1 > 16384 {
                return Err(Diagnostic {
                    offset,
                    message: "packed uniform block requires portable std140 layout and at most 16 KiB".into(),
                }
                .into());
            }
            module.resources.push(Resource {
                name: format!("$uniform{resource}"),
                ty,
                stage,
                slot,
                offset,
            });
        }
        Ok(())
    }
}

impl Checker<'_, '_> {
    /// Each occurrence owns a distinct resource and field expression pair.
    /// Repeated reads of a padded matrix refer to immutable block storage.
    fn uniform_field(&mut self, uniform: &ValueUniform) -> Result<Operand, CheckError> {
        let Ty::Struct(i) = self.module.resources[uniform.resource].ty else {
            unreachable!()
        };
        let id = ResourceId {
            index: uniform.resource as u32,
            element: 0,
        };
        let base = self.emit(Ty::Struct(i), E::Resource(id), None)?.id;
        let ty = self.module.structures[i].fields[uniform.member].ty.clone();
        self.emit(
            ty,
            E::Field {
                base,
                member: MemberIndex { index: uniform.member as u32 },
            },
            None,
        )
    }

    /// Convert stored nonzero words to booleans and strip the two padding
    /// lanes of each two-row matrix column. All other values are direct.
    pub(super) fn uniform_value(&mut self, uniform: &ValueUniform) -> Result<Operand, CheckError> {
        self.resources.insert(uniform.resource);
        match uniform.logical {
            Ty::Scalar(Bool) | Ty::Vector(Bool, _) => {
                let input = self.uniform_field(uniform)?;
                let zero = self.emit(Ty::Scalar(Uint), E::Literal(ProgramLiteral::Uint(0)), None)?;
                let right = if input.ty.lanes() == 1 {
                    zero.id
                } else {
                    let span = self.arguments(&[zero])?;
                    self.emit(input.ty, E::Construct(span), None)?.id
                };
                self.emit(
                    uniform.logical.clone(),
                    E::Binary {
                        op: ProgramBinary::NotEqual,
                        left: input.id,
                        right,
                    },
                    None,
                )
            }
            Ty::Matrix(columns, 2) => {
                let mut values = Vec::with_capacity(columns.into());
                for col in 0..u32::from(columns) {
                    let base = self.uniform_field(uniform)?.id;
                    let index = self.emit(Ty::Scalar(Uint), E::Literal(ProgramLiteral::Uint(col)), None)?.id;
                    let vec = self.emit(Ty::Vector(Float, 4), E::Index { base, index, count: columns.into() }, None)?;
                    values.push(self.emit(
                        Ty::Vector(Float, 2),
                        E::Swizzle {
                            base: vec.id,
                            lanes: [0, 1, 0, 0],
                            count: 2,
                        },
                        None,
                    )?);
                }
                let span = self.arguments(&values)?;
                self.emit(uniform.logical.clone(), E::Construct(span), None)
            }
            _ => self.uniform_field(uniform),
        }
    }
}
