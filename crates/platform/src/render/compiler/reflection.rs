//! Portable metadata extracted from selected declarations before native naming.
use super::CompileError;
use neocogi_platform_contracts::render::shader::{ast::ProgramView, ir::*, Shader, ShaderTarget, IoLocation, IoShape, SampledTexture, ShaderScalar, Uniform};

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
                ProgramScalar::Sint => ShaderScalar::Sint32,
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

impl Reflection {
    /// Validate the whole emission against portable metadata before
    /// publishing any native name or returning any code to the caller.
    pub(super) fn finish(
        mut self,
        stage: GpuShaderStage,
        entry: &str,
        target: ShaderTarget,
        available: usize,
        emitted: super::Emission,
    ) -> Result<Shader, CompileError> {
        let invalid = || CompileError::Invalid("inconsistent shader emission".into());
        if emitted.code.target() != target
            || emitted.code.byte_len() == 0
            || matches!(&emitted.code,super::ShaderCode::SpirV(words) if words.len()<5 || words[0]!=0x07230203)
        {
            return Err(invalid());
        }
        if emitted.code.byte_len() > available {
            return Err(CompileError::Limit);
        }
        let expected = if target == ShaderTarget::GlslEs300 {
            self.uniforms.len() + self.textures.len()
        } else {
            0
        };
        if emitted.names.len() != expected {
            return Err(invalid());
        }
        for (i, name) in emitted.names.iter().enumerate() {
            let len = usize::from(name.length);
            let bytes = name.bytes.get(..len).ok_or_else(invalid)?;
            if name.stage != stage
                || bytes.is_empty()
                || len > emitted.code.byte_len()
                || name.bytes[len..].iter().any(|&x| x != 0)
                || bytes
                    .iter()
                    .enumerate()
                    .any(|(j, b)| !b.is_ascii_alphabetic() && *b != b'_' && !(j > 0 && b.is_ascii_digit()))
                || emitted.names[..i].iter().any(|v| v.bytes == name.bytes)
            {
                return Err(invalid());
            }
            let field = match name.kind {
                ShaderBindingKind::Uniform => self.uniforms.iter_mut().find(|r| r.slot == name.slot).map(|r| &mut r.gl_block),
                ShaderBindingKind::SampledTexture => self.textures.iter_mut().find(|r| r.slot == name.slot).map(|r| &mut r.gl_name),
                _ => None,
            }
            .ok_or_else(invalid)?;
            if field.is_some() {
                return Err(invalid());
            }
            *field = Some(std::str::from_utf8(bytes).map_err(|_| invalid())?.to_owned());
        }
        Ok(Shader {
            stage,
            entry: entry.into(),
            code: emitted.code,
            inputs: self.inputs,
            outputs: self.outputs,
            uniforms: self.uniforms,
            textures: self.textures,
        })
    }
}

/// A successful writer call is still unpublishable until the compiler has
/// reconciled every link name with an independently derived portable binding.
#[test]
fn publication_requires_bijective_native_bindings_and_exact_code_budget() {
    use super::{Emission, ShaderCode};
    use ShaderBindingKind as K;
    let stage = GpuShaderStage::Fragment;
    let name = |kind, letter| {
        let mut bytes = [0; 64];
        bytes[0] = letter;
        ShaderBindingName { stage, kind, slot: 1, length: 1, bytes }
    };
    let block = name(K::Uniform, b'U');
    let texture = name(K::SampledTexture, b'T');
    let finish = |target, limit, names| {
        Reflection {
            uniforms: vec![Uniform { slot: 1, byte_len: 16, gl_block: None }],
            textures: vec![SampledTexture { slot: 1, gl_name: None }],
            ..Reflection::default()
        }
        .finish(
            stage,
            "fs",
            target,
            limit,
            Emission {
                code: ShaderCode::GlslEs300("ab".into()),
                names,
            },
        )
    };
    let gl = ShaderTarget::GlslEs300;
    let valid = finish(gl, 2, vec![texture, block]).unwrap();
    assert_eq!(valid.uniforms[0].gl_block.as_deref(), Some("U"));
    assert_eq!(valid.textures[0].gl_name.as_deref(), Some("T"));
    assert!(matches!(finish(gl, 1, vec![block, texture]), Err(CompileError::Limit)));
    assert!(matches!(finish(ShaderTarget::Wgsl, 2, vec![]), Err(CompileError::Invalid(_))));
    assert!(matches!(finish(gl, 2, vec![block]), Err(CompileError::Invalid(_))));
    for words in [vec![0x07230203; 4], vec![0; 5]] {
        let invalid = Emission {
            code: ShaderCode::SpirV(words),
            names: vec![],
        };
        assert!(matches!(
            Reflection::default().finish(stage, "fs", ShaderTarget::SpirV, 20, invalid),
            Err(CompileError::Invalid(_))
        ));
    }
    let mut oversized = texture;
    oversized.bytes[..3].copy_from_slice(b"abc");
    oversized.length = 3;
    assert!(matches!(finish(gl, 2, vec![block, oversized]), Err(CompileError::Invalid(_))));
    let mut padding = texture;
    padding.bytes[63] = 1;
    for wrong in [
        name(K::Uniform, b'X'),
        name(K::SampledTexture, b'U'),
        name(K::SampledTexture, b'0'),
        padding,
        ShaderBindingName { stage: GpuShaderStage::Vertex, ..texture },
        ShaderBindingName { kind: K::from_raw(255), ..texture },
        ShaderBindingName { slot: 2, ..texture },
        ShaderBindingName { length: 0, ..texture },
        ShaderBindingName { length: 65, ..texture },
    ] {
        assert!(matches!(finish(gl, 2, vec![block, wrong]), Err(CompileError::Invalid(_))));
    }
}
