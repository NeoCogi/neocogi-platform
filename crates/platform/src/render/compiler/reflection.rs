//! Portable metadata extracted from selected declarations before native naming.
use super::CompileError;
use neocogi_platform_contracts::render::shader::{ast::ProgramView, ir::*, Shader, ShaderTarget, IoLocation, SampledTexture, Uniform};

/// Location lists and stage-local resources, each in public slot order.
#[derive(Default, Clone)]
pub(super) struct Reflection {
    /// User entry inputs excluding builtins.
    pub inputs: Vec<IoLocation>,
    /// WGSL needs an entry wrapper for aggregates or unread fragment inputs.
    #[cfg(feature = "extended-rendering")]
    pub wrapper: bool,
    /// Fragment entry consumes a four-component raster position.
    pub fragment_position: bool,
    /// Fragment entry consumes the primitive facing flag.
    pub front_facing: bool,
    /// Includes discard statements reached indirectly through helper calls.
    pub uses_discard: bool,
    /// The fragment shader supplies its own depth on surviving paths.
    pub writes_depth: bool,
    /// Vertex output sets the rasterized point size in pixels.
    pub writes_point_size: bool,
    /// Fragment input uses the normalized top-left point coordinate.
    pub reads_point_coord: bool,
    /// Stage consumes the effective viewport depth interval.
    pub reads_depth_range: bool,
    /// User entry outputs excluding builtins.
    pub outputs: Vec<IoLocation>,
    /// Slot and byte count. Only the selected GLSL writer adds a name.
    pub uniforms: Vec<Uniform>,
    /// Paired sampler slots. Native names are separate from portable identity.
    pub textures: Vec<SampledTexture>,
}

/// Recover the normalized component type of a checked location. Interfaces
/// cannot nest, so a structure contributes only its direct bound members.
fn locations(view: ProgramView<'_>, ty: TypeId, binding: Option<ProgramBinding>, out: &mut Vec<IoLocation>, builtins: &mut u8) -> Result<bool, CompileError> {
    let mut aggregate = false;
    let t = view.tables();
    match binding {
        Some(ProgramBinding::Builtin(b)) => *builtins |= 1 << b.raw(),
        Some(ProgramBinding::Location { location, qualifier }) => {
            let ty = crate::render::semantics::semantic(t, ty);
            aggregate = matches!(ty, crate::render::semantics::Ty::Array(..) | crate::render::semantics::Ty::Matrix(..));
            let io = ty.location(location, Some(qualifier)).expect("checked location declaration");
            out.try_reserve(io.count() as usize).map_err(|_| CompileError::Allocation)?;
            #[cfg(feature = "extended-rendering")]
            out.extend(io.leaves());
            #[cfg(not(feature = "extended-rendering"))]
            out.push(io);
        }
        None => {
            if let ProgramType::Struct { fields, .. } = t.kind(ty) {
                for field in t.members(fields) {
                    aggregate |= locations(view, field.type_id, field.binding.into(), out, builtins)?;
                }
            }
        }
    }
    Ok(aggregate)
}

impl Reflection {
    /// All type, binding and ownership checks precede this projection.
    pub fn read(view: ProgramView<'_>) -> Result<Self, CompileError> {
        let t = view.tables();
        let f = view.function(view.header().entry).expect("validated entry");
        let mut result = Self {
            uses_discard: view.uses_discard(),
            writes_point_size: cfg!(feature = "extended-rendering") && view.writes_builtin(ProgramBuiltinIo::PointSize),
            writes_depth: cfg!(feature = "extended-rendering") && view.writes_builtin(ProgramBuiltinIo::FragDepth),
            ..Self::default()
        };
        let mut wrapper = false;
        let mut builtins = 0;
        for param in &t.declarations(f.locals)[..f.parameter_count as usize] {
            wrapper |= locations(view, param.type_id, param.binding.into(), &mut result.inputs, &mut builtins)?;
        }
        result.reads_depth_range = cfg!(feature = "extended-rendering") && builtins & (1 << ProgramBuiltinIo::DepthRange.raw()) != 0;
        // WGSL must supply this argument from metadata instead of an IO attribute.
        wrapper |= result.reads_depth_range;
        if view.header().stage == crate::render::abi::GpuShaderStage::Fragment {
            result.fragment_position = builtins & (1 << ProgramBuiltinIo::Position.raw()) != 0;
            result.reads_point_coord = cfg!(feature = "extended-rendering") && builtins & (1 << ProgramBuiltinIo::PointCoord.raw()) != 0;
            result.front_facing = builtins & (1 << ProgramBuiltinIo::FrontFacing.raw()) != 0;
        }
        #[cfg(feature = "extended-rendering")]
        if view.header().stage == crate::render::abi::GpuShaderStage::Fragment {
            let live = fragment_reads(view, f)?;
            let declared = result.inputs.len();
            result.inputs.retain(|v| live & (1u64 << v.first_location) != 0);
            wrapper |= declared != result.inputs.len();
        }
        wrapper |= locations(view, f.result_type, f.result_binding.into(), &mut result.outputs, &mut builtins)?;
        #[cfg(feature = "extended-rendering")]
        {
            result.wrapper = wrapper;
        }
        #[cfg(not(feature = "extended-rendering"))]
        debug_assert!(!wrapper);
        // Slot IDs are unique within each class. Visiting the small,
        // checked domain directly preserves public order for both lists
        // without sorting either set of owned descriptors afterwards.
        let limits = crate::render::shader::BindingLimits::profile(cfg!(feature = "extended-rendering"));
        for slot in 0..limits.textures.max(limits.uniforms) {
            for (id, r) in t.resources.iter().enumerate() {
                if r.slot != slot {
                    continue;
                }
                if matches!(t.kind(r.type_id), ProgramType::Texture { .. }) {
                    result.textures.try_reserve(1).map_err(|_| CompileError::Allocation)?;
                    result.textures.push(SampledTexture {
                        info: view.sampled_texture(id as u32).ok_or_else(|| CompileError::Invalid("unused image".into()))?,
                        gl_name: None,
                    });
                } else {
                    result.uniforms.try_reserve(1).map_err(|_| CompileError::Allocation)?;
                    result.uniforms.push(Uniform {
                        slot: r.slot,
                        byte_len: r.byte_len,
                        gl_block: None,
                    });
                }
            }
        }
        IoLocation::order(&mut result.inputs);
        IoLocation::order(&mut result.outputs);
        Ok(result)
    }
}

impl Reflection {
    /// One native name for each block and for every pair of a live
    /// declaration, even if the target linker may drop inactive members.
    pub(super) fn name_count(&self, target: ShaderTarget) -> usize {
        if target == ShaderTarget::GlslEs300 {
            self.uniforms.len()
                + if cfg!(feature = "extended-rendering") {
                    self.textures.iter().map(|r| r.info.count as usize).sum::<usize>()
                } else {
                    self.textures.len()
                }
        } else {
            0
        }
    }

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
        let expected = self.name_count(target);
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
                ShaderBindingKind::Uniform => {
                    let block = self.uniforms.iter_mut().find(|r| r.slot == name.slot).ok_or_else(invalid)?;
                    if bytes != Uniform::glsl_name(stage, name.slot).as_bytes() {
                        return Err(invalid());
                    }
                    Some(&mut block.gl_block)
                }
                ShaderBindingKind::SampledTexture => {
                    let texture = self.textures.iter_mut().find(|r| r.slots().contains(&name.slot)).ok_or_else(invalid)?;
                    // The spelling also protects singletons from aliasing
                    // another stage's independently emitted array member.
                    if bytes != SampledTexture::glsl_name(stage, name.slot).as_bytes() {
                        return Err(invalid());
                    }
                    if name.slot != texture.info.slot {
                        continue;
                    }
                    Some(&mut texture.gl_name)
                }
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
            fragment_position: self.fragment_position,
            front_facing: self.front_facing,
            uses_discard: self.uses_discard,
            writes_depth: self.writes_depth,
            writes_point_size: self.writes_point_size,
            reads_point_coord: self.reads_point_coord,
            reads_depth_range: self.reads_depth_range,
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
    let name = |kind, spelling: &str| {
        let mut bytes = [0; 64];
        bytes[..spelling.len()].copy_from_slice(spelling.as_bytes());
        ShaderBindingName {
            stage,
            kind,
            slot: 1,
            length: spelling.len() as u8,
            bytes,
        }
    };
    let block = name(K::Uniform, "nc_fs_ubo_1");
    let texture = name(K::SampledTexture, "nc_fs_tex_1");
    let finish = |target, limit, names| {
        Reflection {
            uniforms: vec![Uniform { slot: 1, byte_len: 16, gl_block: None }],
            textures: vec![SampledTexture {
                info: crate::render::abi::ShaderSampledTextureInfo {
                    sampled: crate::render::abi::GpuSampledType::FLOAT_2D,
                    stage,
                    slot: 1,
                    count: 1,
                    uses_sample: true,
                    uses_load: false,
                    uses_dimensions: false,
                },
                gl_name: None,
            }],
            ..Reflection::default()
        }
        .finish(
            stage,
            "fs",
            target,
            limit,
            Emission {
                code: ShaderCode::GlslEs300(" ".repeat(32)),
                names,
            },
        )
    };
    let gl = ShaderTarget::GlslEs300;
    let valid = finish(gl, 32, vec![texture, block]).unwrap();
    assert_eq!(valid.uniforms[0].gl_block.as_deref(), Some("nc_fs_ubo_1"));
    assert_eq!(valid.textures[0].gl_name.as_deref(), Some("nc_fs_tex_1"));
    assert!(matches!(finish(gl, 31, vec![block, texture]), Err(CompileError::Limit)));
    assert!(matches!(finish(ShaderTarget::Wgsl, 32, vec![]), Err(CompileError::Invalid(_))));
    assert!(matches!(finish(gl, 32, vec![block]), Err(CompileError::Invalid(_))));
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
    assert!(matches!(finish(gl, 32, vec![block, oversized]), Err(CompileError::Invalid(_))));
    let mut padding = texture;
    padding.bytes[63] = 1;
    for wrong in [
        name(K::Uniform, "nc_vs_ubo_1"),
        name(K::SampledTexture, "nc_fs_ubo_1"),
        name(K::SampledTexture, "nc_vs_tex_14"),
        name(K::SampledTexture, "nc_fs_tex_13"),
        name(K::SampledTexture, "0"),
        padding,
        ShaderBindingName { stage: GpuShaderStage::Vertex, ..texture },
        ShaderBindingName { kind: K::from_raw(255), ..texture },
        ShaderBindingName { slot: 2, ..texture },
        ShaderBindingName { length: 0, ..texture },
        ShaderBindingName { length: 65, ..texture },
    ] {
        assert!(matches!(finish(gl, 32, vec![block, wrong]), Err(CompileError::Invalid(_))));
    }
}

/// Determine static use after selection. Each validated expression occurrence
/// has one parent. Mark direct member projections first, then retain the
/// complete parameter for every other use (including passing it to a helper).
/// This is linear in expression count with bounded interface walks.
#[cfg(feature = "extended-rendering")]
fn fragment_reads(view: ProgramView<'_>, f: &ProgramFunction) -> Result<u64, CompileError> {
    let t = view.tables();
    let params = &t.declarations(f.locals)[..f.parameter_count as usize];
    let first = f.expressions.first.index as usize;
    let expressions = &t.expressions[first..][..f.expressions.count as usize];
    let mut projected = Vec::new();
    projected.try_reserve_exact(expressions.len()).map_err(|_| CompileError::Allocation)?;
    projected.resize(expressions.len(), false);
    let mut mask = 0;
    let mut read = |binding: Option<ProgramBinding>| {
        if let Some(ProgramBinding::Location { location, .. }) = binding {
            mask |= 1u64 << location;
        }
    };
    let param = |id: LocalId| params.get((id.index - f.locals.first.index) as usize);
    for e in expressions {
        if let ProgramExprKind::Field { base, member } = e.kind
            && let ProgramExprKind::Local(id) = t.expression(base).kind
            && let Some(p) = param(id)
            && let ProgramType::Struct { fields, .. } = t.kind(p.type_id)
        {
            projected[base.index as usize - first] = true;
            read(t.members(fields)[member.index as usize].binding.into());
        }
    }
    for (e, projection) in expressions.iter().zip(projected) {
        if !projection
            && let ProgramExprKind::Local(id) = e.kind
            && let Some(p) = param(id)
        {
            if let ProgramType::Struct { fields, .. } = t.kind(p.type_id) {
                for field in t.members(fields) {
                    read(field.binding.into());
                }
            } else {
                read(p.binding.into());
            }
        }
    }
    Ok(mask)
}

/// A writer can return names in any order. Each expanded array member
/// must nevertheless have the unique name derived from its stage and slot.
#[cfg(all(test, feature = "extended-rendering"))]
#[test]
fn array_names_cover_every_slot_and_reject_permuted_spellings() {
    use super::{Emission, ShaderCode};
    let stage = GpuShaderStage::Fragment;
    let row = |slot, number| {
        let spelling = SampledTexture::glsl_name(stage, number);
        let mut bytes = [0; 64];
        bytes[..spelling.len()].copy_from_slice(spelling.as_bytes());
        ShaderBindingName {
            stage,
            kind: ShaderBindingKind::SampledTexture,
            slot,
            length: spelling.len() as u8,
            bytes,
        }
    };
    let finish = |names| {
        Reflection {
            textures: vec![SampledTexture {
                info: crate::render::abi::ShaderSampledTextureInfo {
                    sampled: crate::render::abi::GpuSampledType::FLOAT_2D,
                    stage,
                    slot: 13,
                    count: 3,
                    uses_sample: true,
                    uses_load: false,
                    uses_dimensions: false,
                },
                gl_name: None,
            }],
            ..Default::default()
        }
        .finish(
            stage,
            "fs",
            ShaderTarget::GlslEs300,
            64,
            Emission {
                code: ShaderCode::GlslEs300(" ".repeat(64)),
                names,
            },
        )
    };
    let a = row(13, 13);
    let b = row(14, 14);
    let c = row(15, 15);
    let good = finish(vec![b, c, a]).unwrap();
    assert_eq!(good.textures[0].gl_name.as_deref(), Some("nc_fs_tex_13"));
    for bad in [
        vec![a, c],
        vec![a, c, c],
        vec![a, row(14, 15), row(15, 14)],
        vec![a, b, row(16, 16)],
        vec![a, b, row(15, 16)],
    ] {
        assert!(matches!(finish(bad), Err(CompileError::Invalid(_))));
    }
}
