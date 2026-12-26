//! Complete copied pipeline validation; no semantic material or vertex type is imposed.
use crate::gpu::{
    abi::*,
    resource::{self, ResourceGroup},
};
use crate::gpu::vertex::{Input, Attribute};
use neocogi_com_sdk::{ComRef, NcOutputBuffer, NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_RANGE};
use std::rc::Rc;

/// Reads bounded descriptor arrays then captures shader snapshots.
/// Checks requested color/depth operations against the group's immutable permissions before reading
/// descriptor arrays or allocating a pipeline owner. Permissions allow operations without enabling
/// them: a UI pipeline still chooses `Always` comparison and disables depth writes explicitly.
pub(crate) fn create<B: crate::gpu::native::NativeResources>(
    manager: &resource::ResourceManager<B>,
    domain: &Rc<ResourceGroup<B>>,
    info: GpuPipelineInfo,
    limits: &GpuLimits,
    source: ComRef<'_, IGpuPipelineSourceAbi>,
    vertex: ComRef<'_, IGpuShaderAbi>,
    fragment: ComRef<'_, IGpuShaderAbi>,
) -> Result<resource::PipelineObject<B>, NcStatus> {
    domain.ensure_open()?;
    validate_state(info, limits)?;
    // Validate syntax first, then authorization. A zero color mask and Always/no-write depth state
    // need no attachment permissions; this permits color-only composition and independent depth work.
    let permissions = domain.permissions;
    if (info.color_write != 0 && (!permissions.write_color || permissions.color_slots & 1 == 0))
        || (info.depth_write && !permissions.write_depth)
        || (info.depth_compare != GpuCompare::Always && !permissions.read_depth)
    {
        return Err(RENDER_E_PERMISSION);
    }
    let owner = domain.account.resource()?;
    let byte_len = std::mem::size_of::<GpuPipelineInfo>()
        + info.vertex_buffer_count as usize * std::mem::size_of::<GpuVertexBufferLayout>()
        + info.attribute_count as usize * (std::mem::size_of::<GpuVertexAttribute>() + std::mem::size_of::<Attribute>())
        + info.binding_count as usize * std::mem::size_of::<GpuShaderBinding>();
    // Extended lowering retains the logical declarations and the physical
    // layouts. At most one extra stream holds non-GL constants.
    #[cfg(feature = "extended-rendering")]
    let byte_len = byte_len
        + (info.vertex_buffer_count as usize + usize::from(!crate::gpu::vertex::DIRECT_INSTANCE && info.attribute_count > 0))
            * std::mem::size_of::<GpuVertexBufferLayout>();
    let charge = domain.account.bytes(byte_len)?;
    let mut layouts = NcOutputBuffer::new();
    let mut attributes = NcOutputBuffer::new();
    let mut bindings = NcOutputBuffer::new();
    source.vertex_buffers(layouts.output(0, info.vertex_buffer_count as usize)).into_result()?;
    domain.ensure_open()?;
    source.attributes(attributes.output(0, info.attribute_count as usize)).into_result()?;
    domain.ensure_open()?;
    source.bindings(bindings.output(0, info.binding_count as usize)).into_result()?;
    if layouts.len() != info.vertex_buffer_count as usize || attributes.len() != info.attribute_count as usize || bindings.len() != info.binding_count as usize
    {
        return Err(NC_E_INVALID_ARG);
    }
    domain.ensure_open()?;
    let vertex = manager.shader(domain, vertex)?;
    let fragment = manager.shader(domain, fragment)?;
    if vertex.artifact.stage != GpuShaderStage::Vertex || fragment.artifact.stage != GpuShaderStage::Fragment {
        return Err(NC_E_INVALID_ARG);
    }
    #[cfg(feature = "extended-rendering")]
    {
        // Point coordinates are undefined on non-point primitives.
        if fragment.artifact.reads_point_coord && info.primitive.topology != GpuPrimitiveTopology::Points {
            return Err(NC_E_INVALID_ARG);
        }
        if vertex.artifact.writes_point_size && limits.max_point_size <= 1.0 {
            return Err(RENDER_E_UNSUPPORTED);
        }
    }
    // Native pipeline validation requires an attachment for FragDepth
    // even if the fixed-function depth test and stores are disabled.
    #[cfg(feature = "extended-rendering")]
    if fragment.artifact.writes_depth && !domain.target.has_depth() {
        return Err(NC_E_INVALID_ARG);
    }
    // Current host targets expose only a single RGBA8 or BGRA8
    // attachment. Keep typed and sparse outputs available for shader
    // compilation without admitting incompatible native pipelines.
    #[cfg(feature = "extended-rendering")]
    if fragment
        .artifact
        .outputs
        .iter()
        .any(|v| v.location != 0 || v.shape.kind != ShaderScalar::Float32 || v.shape.components != 4)
    {
        return Err(RENDER_E_UNSUPPORTED);
    }
    // A fragment entry with no color result can still update depth.
    // Reject enabled writes instead of exposing an undefined native color.
    if cfg!(feature = "extended-rendering") && fragment.artifact.outputs.is_empty() && info.color_write != 0 {
        return Err(NC_E_INVALID_ARG);
    }
    // A compact pipeline consumes the entire standalone interface. It
    // has no later projection step at which to enforce the device limits.
    #[cfg(not(feature = "extended-rendering"))]
    {
        let vs = &vertex.artifact.outputs;
        let fs = &fragment.artifact;
        let (outputs, inputs) = if B::shader_target(&domain.target.core) == crate::render::shader::ShaderTarget::Wgsl {
            (
                4 * (vs.len() as u32 + u32::from(info.primitive.topology == GpuPrimitiveTopology::Points)),
                4 * (fs.inputs.len() as u32 + u32::from(fs.front_facing)),
            )
        } else {
            let count = |v: &[crate::render::shader::IoLocation]| v.iter().map(|l| u32::from(l.shape.components)).sum::<u32>();
            (count(vs), count(&fs.inputs) + 4 * u32::from(fs.fragment_position) + u32::from(fs.front_facing))
        };
        if outputs > limits.vertex_output_components || inputs > limits.fragment_input_components {
            return Err(NC_E_OUT_OF_RANGE);
        }
    }
    let layouts = layouts.into_vec();
    let attributes = attributes.into_vec();
    let bindings = bindings.into_vec();
    let input = Input::new(layouts, attributes, &vertex.artifact.inputs, limits)?;
    // Cross-module handles are not comparable; compare the reflected value
    // shape at each location instead, leaving no driver-only interface mismatch.
    for input in &fragment.artifact.inputs {
        if !vertex.artifact.outputs.iter().any(|output| output == input) {
            return Err(NC_E_INVALID_ARG);
        }
    }
    // Reversing a directed line can change endpoint coverage. Until a
    // last-provoking native mode is available, reject only the combination
    // that actually consumes a flat varying.
    #[cfg(feature = "extended-rendering")]
    let first_flat = B::first_provoking(&domain.target.core)
        && fragment
            .artifact
            .inputs
            .iter()
            .any(|v| v.qualifier == crate::render::shader::ShaderQualifier::Flat);
    #[cfg(feature = "extended-rendering")]
    if first_flat && resource::primitive_list(info.primitive.topology) == GpuPrimitiveTopology::Lines {
        return Err(RENDER_E_UNSUPPORTED);
    }
    let mut expected = Vec::new();
    for shader in [&vertex.artifact, &fragment.artifact] {
        for uniform in &shader.uniforms {
            expected.push(GpuShaderBinding {
                stage: shader.stage,
                slot: uniform.slot,
                kind: GpuBindingKind::Uniform(uniform.byte_len),
            });
        }
        for texture in &shader.textures {
            for slot in texture.slots() {
                expected.push(GpuShaderBinding {
                    stage: shader.stage,
                    slot,
                    kind: GpuBindingKind::SampledTexture,
                });
            }
        }
    }
    if bindings.len() != expected.len() {
        return Err(NC_E_INVALID_ARG);
    }
    for (index, binding) in bindings.iter().enumerate() {
        if bindings[..index].contains(binding) || !expected.contains(binding) {
            return Err(NC_E_INVALID_ARG);
        }
    }
    let version = resource::PipelineVersion {
        core: domain.target.core.clone(),
        variants: std::cell::RefCell::new(Vec::new()),
        #[cfg(feature = "extended-rendering")]
        raster: std::cell::OnceCell::new(),
        info,
        #[cfg(feature = "extended-rendering")]
        procedural_indices: resource::primitive_list(info.primitive.topology) != info.primitive.topology
            || (first_flat && info.primitive.topology == GpuPrimitiveTopology::Triangles),
        input,
        bindings,
        vertex,
        fragment,
        _charge: Rc::new(charge),
    };
    Ok(resource::PipelineObject {
        domain: domain.clone(),
        current: Rc::new(version),
        _owner: owner,
    })
}

/// Rejects every unknown open-enum/fixed-state value before dispatching native API mappings.
fn validate_state(info: GpuPipelineInfo, limits: &GpuLimits) -> Result<(), NcStatus> {
    resource::validate_primitive(info.primitive)?;
    if info.vertex_buffer_count > limits.streams || info.attribute_count > limits.attributes || info.binding_count > limits.total_bindings {
        return Err(NC_E_OUT_OF_RANGE);
    }
    if info.color_write & !0xf != 0
        || !matches!(
            info.depth_compare,
            GpuCompare::Never
                | GpuCompare::Less
                | GpuCompare::Equal
                | GpuCompare::LessEqual
                | GpuCompare::Greater
                | GpuCompare::NotEqual
                | GpuCompare::GreaterEqual
                | GpuCompare::Always
        )
        || !matches!(info.cull, GpuCullMode::None | GpuCullMode::Front | GpuCullMode::Back)
        || !matches!(info.front_face, GpuFrontFace::Ccw | GpuFrontFace::Cw)
    {
        return Err(NC_E_INVALID_ARG);
    }
    match info.blend {
        GpuBlendState::Replace => {}
        GpuBlendState::Blend { color, alpha } => {
            validate_equation(color)?;
            validate_equation(alpha)?;
        }
    }
    Ok(())
}

/// Validate only factors that participate in scaled arithmetic; min/max have no factors.
fn validate_equation(equation: GpuBlendEquation) -> Result<(), NcStatus> {
    let (src, dst) = match equation {
        GpuBlendEquation::Add { src, dst } | GpuBlendEquation::Subtract { src, dst } | GpuBlendEquation::ReverseSubtract { src, dst } => (src, dst),
        GpuBlendEquation::Min | GpuBlendEquation::Max => return Ok(()),
    };
    if [src, dst].iter().all(|factor| {
        matches!(
            *factor,
            GpuBlendFactor::Zero
                | GpuBlendFactor::One
                | GpuBlendFactor::SrcColor
                | GpuBlendFactor::OneMinusSrcColor
                | GpuBlendFactor::DstColor
                | GpuBlendFactor::OneMinusDstColor
                | GpuBlendFactor::SrcAlpha
                | GpuBlendFactor::OneMinusSrcAlpha
                | GpuBlendFactor::DstAlpha
                | GpuBlendFactor::OneMinusDstAlpha
        )
    }) {
        Ok(())
    } else {
        Err(NC_E_INVALID_ARG)
    }
}
