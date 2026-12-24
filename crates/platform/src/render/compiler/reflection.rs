//! Portable metadata extracted from selected declarations before native naming.
use super::CompileError;
use neocogi_platform_contracts::render::shader::{ast::ProgramView, ir::*, IoLocation, IoShape, SampledTexture, ShaderScalar, Uniform};

/// Location lists and stage-local resources, each in public slot order.
#[derive(Default)]
pub(super) struct Reflection {
    /// User entry inputs excluding builtins.
    pub inputs: Vec<IoLocation>,
    /// User entry outputs excluding builtins.
    pub outputs: Vec<IoLocation>,
    /// Slot and byte count. Only the selected GLSL writer adds a name.
    pub uniforms: Vec<Uniform>,
    /// Paired sampler slots. Native names are separate from portable identity.
    pub textures: Vec<SampledTexture>,
}

/// Recover the normalized component type of a checked location. Interfaces
/// cannot nest, so a structure contributes only its direct bound members.
fn locations(view: ProgramView<'_>, ty: TypeId, binding: Option<ProgramBinding>, out: &mut Vec<IoLocation>) -> Result<(), CompileError> {
    let t = view.tables();
    match binding {
        Some(ProgramBinding::Builtin(_)) => {}
        Some(ProgramBinding::Location { location, qualifier }) => {
            let (scalar, components) = match t.kind(ty) {
                ProgramType::Scalar(s) => (s, 1),
                ProgramType::Vector { scalar, lanes } => (scalar, lanes),
                _ => unreachable!("checked location shape"),
            };
            let kind = match scalar {
                ProgramScalar::Uint => ShaderScalar::Uint32,
                ProgramScalar::Float => ShaderScalar::Float32,
                _ => unreachable!("checked location component"),
            };
            out.try_reserve(1).map_err(|_| CompileError::Allocation)?;
            out.push(IoLocation {
                location,
                qualifier,
                shape: IoShape { kind, components },
            });
        }
        None => {
            if let ProgramType::Struct { fields, .. } = t.kind(ty) {
                for field in t.members(fields) {
                    locations(view, field.type_id, field.binding.into(), out)?;
                }
            }
        }
    }
    Ok(())
}

impl Reflection {
    /// All type, binding and ownership checks precede this projection.
    pub fn read(view: ProgramView<'_>) -> Result<Self, CompileError> {
        let t = view.tables();
        let f = view.function(view.header().entry).expect("validated entry");
        let mut result = Self::default();
        for param in &t.declarations(f.locals)[..f.parameter_count as usize] {
            locations(view, param.type_id, param.binding.into(), &mut result.inputs)?;
        }
        locations(view, f.result_type, f.result_binding.into(), &mut result.outputs)?;
        for r in &t.resources {
            if t.kind(r.type_id) == ProgramType::Texture {
                result.textures.try_reserve(1).map_err(|_| CompileError::Allocation)?;
                result.textures.push(SampledTexture { slot: r.slot, gl_name: None });
            } else {
                result.uniforms.try_reserve(1).map_err(|_| CompileError::Allocation)?;
                result.uniforms.push(Uniform {
                    slot: r.slot,
                    byte_len: r.byte_len,
                    gl_block: None,
                });
            }
        }
        result.inputs.sort_unstable_by_key(|v| v.location);
        result.outputs.sort_unstable_by_key(|v| v.location);
        result.uniforms.sort_unstable_by_key(|v| v.slot);
        result.textures.sort_unstable_by_key(|v| v.slot);
        Ok(result)
    }
}
