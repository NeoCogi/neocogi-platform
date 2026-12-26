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
    mut info: GpuPipelineInfo,
    limits: &GpuLimits,
    source: ComRef<'_, IGpuPipelineSourceAbi>,
    vertex: ComRef<'_, IGpuShaderAbi>,
    fragment: ComRef<'_, IGpuShaderAbi>,
) -> Result<resource::PipelineObject<B>, NcStatus> {
    domain.ensure_open()?;
    validate_state(info, limits)?;
    if let neocogi_com_sdk::ComOption::Some(value) = &mut info.multisample.coverage {
        if !value.value.is_finite() {
            return Err(NC_E_INVALID_ARG);
        }
        #[cfg(feature = "extended-rendering")]
        if !B::sample_coverage(&domain.target.core) {
            return Err(RENDER_E_UNSUPPORTED);
        }
        value.value = value.value.clamp(0., 1.);
    }
    if (info.multisample.alpha_to_coverage || matches!(info.multisample.coverage, neocogi_com_sdk::ComOption::Some(_))) && domain.target.samples() == 1 {
        return Err(RENDER_E_UNSUPPORTED);
    }
    if let neocogi_com_sdk::ComOption::Some(stencil) = &mut info.stencil {
        #[cfg(not(feature = "extended-rendering"))]
        {
            let _ = stencil;
            return Err(RENDER_E_UNSUPPORTED);
        }
        #[cfg(feature = "extended-rendering")]
        checked_stencil(stencil, domain.target.has_stencil(), domain.permissions)?;
    }
    info.blend = checked_blend(info.blend)?;
    info.depth = checked_depth(info.depth, info.primitive.topology)?;
    if cfg!(feature = "extended-rendering") && matches!(info.depth.bias, neocogi_com_sdk::ComOption::Some(_)) && !domain.target.has_depth() {
        return Err(NC_E_INVALID_ARG);
    }
    // Validate syntax first, then authorization. A zero color mask and Always/no-write depth state
    // need no attachment permissions; this permits color-only composition and independent depth work.
    let permissions = domain.permissions;
    if (info.blend.color_write != 0 && (!permissions.write_color || info.blend.color_outputs & !permissions.color_slots != 0))
        || (info.depth.write && !permissions.write_depth)
        || (info.depth.compare != GpuCompare::Always && !permissions.read_depth)
    {
        return Err(RENDER_E_PERMISSION);
    }
    // Reading an imported shadow map is independent of testing the
    // local depth buffer. The latter still needs an attached plane.
    #[cfg(feature = "extended-rendering")]
    if (info.depth.compare != GpuCompare::Always || info.depth.write) && !domain.target.has_depth() {
        return Err(NC_E_INVALID_ARG);
    }
    if let neocogi_com_sdk::ComOption::Some(feedback) = info.feedback {
        #[cfg(not(feature = "extended-rendering"))]
        {
            let _ = feedback;
            return Err(RENDER_E_UNSUPPORTED);
        }
        #[cfg(feature = "extended-rendering")]
        crate::gpu::feedback::Layout::count(feedback, limits, permissions)?;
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
    #[cfg(feature = "extended-rendering")]
    if info.multisample.alpha_to_coverage
        && !fragment
            .artifact
            .outputs
            .iter()
            .any(|o| o.location == 0 && o.shape.kind == ShaderScalar::Float32 && o.shape.components == 4)
    {
        return Err(NC_E_INVALID_ARG);
    }
    // Check the numeric family and every stored component, including when
    // the global write mask is zero. Extra shader lanes are discarded.
    #[cfg(feature = "extended-rendering")]
    for output in &fragment.artifact.outputs {
        let slot = GpuAttachmentPoint::Color(output.location);
        let format = domain.target.color_format(slot)?.info()?;
        let scalar = match format.class {
            GpuTextureClass::Float => ShaderScalar::Float32,
            GpuTextureClass::Uint => ShaderScalar::Uint32,
            GpuTextureClass::Sint => ShaderScalar::Sint32,
            _ => return Err(NC_E_INVALID_ARG),
        };
        if output.shape.kind != scalar || output.shape.components < format.components {
            return Err(RENDER_E_UNSUPPORTED);
        }
    }
    // Output routing describes shader locations independently of the
    // component mask. A depth-only shader routes no colors.
    #[cfg(feature = "extended-rendering")]
    if info.blend.color_outputs != fragment.artifact.outputs.iter().fold(0u8, |mask, v| mask | (1 << v.location))
        || info.blend.color_outputs & !domain.target.color_mask() != 0
    {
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
                    kind: GpuBindingKind::SampledTexture(texture.info.sampled),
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
        #[cfg(feature = "extended-rendering")]
        feedback: crate::gpu::feedback::Pipeline::Ordinary,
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
    #[cfg(feature = "extended-rendering")]
    let version = resource::PipelineVersion {
        feedback: crate::gpu::feedback::pipeline(&version, domain, limits, source, byte_len)?,
        ..version
    };
    Ok(resource::PipelineObject {
        domain: domain.clone(),
        current: Rc::new(version),
        _owner: owner,
    })
}

/// WebGL and wgpu expose one reference and one pair of masks per draw.
/// Native Vulkan and ES allow those values to differ between faces.
#[cfg(any(feature = "extended-rendering", test))]
pub(crate) const SEPARATE_STENCIL_VALUES: bool = cfg!(all(
    feature = "extended-rendering",
    any(feature = "glow", feature = "vulkan"),
    not(target_arch = "wasm32")
));

/// Reject invalid tags before lowering. Compare the effective values
/// after converting to the precision shared by all stencil targets.
#[cfg(feature = "extended-rendering")]
fn checked_stencil(state: &mut GpuStencilState, attached: bool, permissions: RenderGroupPermissions) -> Result<(), NcStatus> {
    use GpuStencilOp as Op;
    if !attached {
        return Err(NC_E_INVALID_ARG);
    }
    for face in [&mut state.front, &mut state.back] {
        let ops = [face.fail, face.depth_fail, face.pass];
        if face.compare.0 > GpuCompare::Always.0 || ops.iter().any(|op| op.0 > Op::DecrementWrap.0) {
            return Err(NC_E_INVALID_ARG);
        }
        face.reference = face.reference.min(255);
        face.read_mask &= 255;
        face.write_mask &= 255;
        let write = face.write_mask != 0 && ops.iter().any(|&op| op != Op::Keep);
        let read = face.compare != GpuCompare::Always || (write && ops.iter().any(|op| !matches!(*op, Op::Keep | Op::Zero | Op::Replace)));
        if (read && !permissions.read_stencil) || (write && !permissions.write_stencil) {
            return Err(RENDER_E_PERMISSION);
        }
    }
    let values = |face: GpuStencilFace| (face.reference, face.read_mask, face.write_mask);
    if !SEPARATE_STENCIL_VALUES && values(state.front) != values(state.back) {
        return Err(RENDER_E_UNSUPPORTED);
    }
    Ok(())
}

/// Native GLES and Vulkan accept decreasing viewport depth. WebGL
/// and wgpu validate the ordering before executing render commands.
pub(crate) const REVERSED_DEPTH: bool = cfg!(all(
    feature = "extended-rendering",
    any(feature = "glow", feature = "vulkan"),
    not(target_arch = "wasm32")
));

/// Canonicalize before reserving any driver state. Clipping stays in
/// homogeneous coordinates. Only the viewport maps the final interval.
fn checked_depth(mut depth: GpuDepthState, topology: GpuPrimitiveTopology) -> Result<GpuDepthState, NcStatus> {
    use neocogi_com_sdk::ComOption;
    if !depth.near.is_finite() || !depth.far.is_finite() {
        return Err(NC_E_INVALID_ARG);
    }
    depth.near = depth.near.clamp(0., 1.);
    depth.far = depth.far.clamp(0., 1.);
    if (!cfg!(feature = "extended-rendering") && (depth.near != 0. || depth.far != 1.)) || (depth.near > depth.far && !REVERSED_DEPTH) {
        return Err(RENDER_E_UNSUPPORTED);
    }
    if let ComOption::Some(bias) = depth.bias {
        if !bias.factor.is_finite() || !bias.units.is_finite() {
            return Err(NC_E_INVALID_ARG);
        }
        if !cfg!(feature = "extended-rendering") {
            return Err(RENDER_E_UNSUPPORTED);
        }
        // Polygon offset has no effect on non-polygon topologies.
        if resource::primitive_list(topology) != GpuPrimitiveTopology::Triangles {
            depth.bias = ComOption::None;
        } else if cfg!(feature = "wgpu") && f64::from(bias.units as i32) != f64::from(bias.units) {
            // wgpu exposes a signed integer constant. Never silently
            // round or saturate, even for the first f32 above i32::MAX.
            return Err(RENDER_E_UNSUPPORTED);
        }
    }
    Ok(depth)
}

/// Only the GLES family exposes a switch for color dithering.
pub(crate) const DITHER: bool = cfg!(all(feature = "extended-rendering", any(feature = "glow", feature = "webgl")));

/// Keep width validation independent of topology so that a descriptor
/// can be checked before recording any primitives.
fn validate_rasterization(state: GpuRasterizationState, min: f32, max: f32) -> Result<(), NcStatus> {
    if !matches!(
        state.cull,
        GpuCullMode::None | GpuCullMode::Front | GpuCullMode::Back | GpuCullMode::FrontAndBack
    ) || !matches!(state.front_face, GpuFrontFace::Ccw | GpuFrontFace::Cw)
        || !state.line_width.is_finite()
        || state.line_width <= 0.
    {
        return Err(NC_E_INVALID_ARG);
    }
    if !(min..=max).contains(&state.line_width)
        || (state.dither && !DITHER)
        || (!cfg!(feature = "extended-rendering") && (state.discard || state.cull == GpuCullMode::FrontAndBack))
    {
        return Err(RENDER_E_UNSUPPORTED);
    }
    Ok(())
}

/// Rejects every unknown open-enum/fixed-state value before dispatching native API mappings.
fn validate_state(info: GpuPipelineInfo, limits: &GpuLimits) -> Result<(), NcStatus> {
    resource::validate_primitive(info.primitive)?;
    if info.vertex_buffer_count > limits.streams || info.attribute_count > limits.attributes || info.binding_count > limits.total_bindings {
        return Err(NC_E_OUT_OF_RANGE);
    }
    if !matches!(
        info.depth.compare,
        GpuCompare::Never
            | GpuCompare::Less
            | GpuCompare::Equal
            | GpuCompare::LessEqual
            | GpuCompare::Greater
            | GpuCompare::NotEqual
            | GpuCompare::GreaterEqual
            | GpuCompare::Always
    ) {
        return Err(NC_E_INVALID_ARG);
    }
    validate_rasterization(info.rasterization, limits.min_line_width, limits.max_line_width)
}

/// Only native GLES and Vulkan allow opposing constant-color and
/// constant-alpha RGB factors. WebGL rejects the pair. wgpu exposes
/// one RGBA blend constant and cannot represent both values at once.
pub(crate) const MIXED_CONSTANT_RGB: bool = cfg!(all(
    feature = "extended-rendering",
    any(feature = "glow", feature = "vulkan"),
    not(target_arch = "wasm32")
));

/// Distinguish an unscaled min/max from a pair of active factors.
fn factors(equation: GpuBlendEquation) -> Option<[GpuBlendFactor; 2]> {
    match equation {
        GpuBlendEquation::Add { src, dst } | GpuBlendEquation::Subtract { src, dst } | GpuBlendEquation::ReverseSubtract { src, dst } => Some([src, dst]),
        GpuBlendEquation::Min | GpuBlendEquation::Max => None,
    }
}

/// Classify the two active RGB factors independently of their signs.
/// The alpha equation uses the same constant alpha for either family.
fn constants(pair: [GpuBlendFactor; 2]) -> (bool, bool) {
    use GpuBlendFactor as F;
    (
        pair.iter().any(|v| matches!(*v, F::ConstantColor | F::OneMinusConstantColor)),
        pair.iter().any(|v| matches!(*v, F::ConstantAlpha | F::OneMinusConstantAlpha)),
    )
}

/// Normalize and validate before allocating or reading any pipeline
/// arrays. The current window and image targets only route slot zero.
fn checked_blend(mut state: GpuBlendState) -> Result<GpuBlendState, NcStatus> {
    use neocogi_com_sdk::ComOption;
    if (state.color_outputs | state.color_write) & !15 != 0 || (state.color_outputs == 0 && state.color_write != 0) {
        return Err(NC_E_INVALID_ARG);
    }
    if !cfg!(feature = "extended-rendering") && state.color_outputs != 1 {
        return Err(RENDER_E_UNSUPPORTED);
    }
    for component in &mut state.constant {
        if !component.is_finite() {
            return Err(NC_E_INVALID_ARG);
        }
        *component = component.clamp(0., 1.);
    }
    if let ComOption::Some(equations) = state.blend {
        for equation in [equations.color, equations.alpha] {
            if let Some(pair) = factors(equation) {
                for value in pair {
                    if value.0 > GpuBlendFactor::SrcAlphaSaturate.0 {
                        return Err(NC_E_INVALID_ARG);
                    }
                    if !cfg!(feature = "extended-rendering") && value.0 > GpuBlendFactor::OneMinusDstAlpha.0 {
                        return Err(RENDER_E_UNSUPPORTED);
                    }
                }
            }
        }
        if !MIXED_CONSTANT_RGB && factors(equations.color).is_some_and(|pair| constants(pair) == (true, true)) {
            return Err(RENDER_E_UNSUPPORTED);
        }
    }
    Ok(state)
}

/// wgpu has one Constant factor. Replicate A into RGB for an RGB
/// constant-alpha factor, leaving the independent alpha equation intact.
#[cfg(all(feature = "wgpu", feature = "extended-rendering"))]
pub(crate) fn wgpu_constant(state: GpuBlendState) -> [f32; 4] {
    if let neocogi_com_sdk::ComOption::Some(equations) = state.blend
        && factors(equations.color).is_some_and(|pair| constants(pair).1)
    {
        return [state.constant[3]; 4];
    }
    state.constant
}

/// Clamping precedes the native ordering test. Float conversion on the
/// integral wgpu path must reject both fractions and positive overflow.
#[test]
fn depth_range_and_bias_have_checked_native_representations() {
    use neocogi_com_sdk::ComOption;
    use GpuPrimitiveTopology as T;
    let range = |near, far| checked_depth(GpuDepthState { near, far, ..Default::default() }, T::Triangles);
    assert_eq!(range(-1., 3.).unwrap(), GpuDepthState::default());
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(range(bad, 1.), Err(NC_E_INVALID_ARG));
        assert_eq!(range(0., bad), Err(NC_E_INVALID_ARG));
    }
    let bias = |factor, units| GpuDepthState {
        bias: ComOption::Some(GpuDepthBias { factor, units }),
        ..Default::default()
    };
    for invalid in [bias(1., f32::NAN), bias(f32::INFINITY, 0.)] {
        assert_eq!(checked_depth(invalid, T::Triangles), Err(NC_E_INVALID_ARG));
    }
    let fractional = bias(-0.5, 0.5);
    if !cfg!(feature = "extended-rendering") {
        assert_eq!(range(0.25, 0.75), Err(RENDER_E_UNSUPPORTED));
        assert_eq!(checked_depth(fractional, T::Triangles), Err(RENDER_E_UNSUPPORTED));
        return;
    }
    let same = range(2., 1.).unwrap();
    assert_eq!((same.near, same.far), (1., 1.));
    assert_eq!(range(1., 0.).is_ok(), REVERSED_DEPTH);
    for mode in [T::Points, T::Lines, T::LineLoop, T::LineStrip] {
        assert_eq!(checked_depth(fractional, mode).unwrap(), GpuDepthState::default());
    }
    for mode in [T::Triangles, T::TriangleStrip, T::TriangleFan] {
        for d in [fractional, bias(1., 2147483648.)] {
            assert_eq!(checked_depth(d, mode), if cfg!(feature = "wgpu") { Err(RENDER_E_UNSUPPORTED) } else { Ok(d) });
        }
        let valid = bias(-0.5, i32::MIN as f32);
        assert_eq!(checked_depth(valid, mode), Ok(valid));
    }
}

/// Check all source/destination permutations for both equations. Only
/// the RGB equation can require two different constant representations.
#[test]
fn blend_factor_pairs_follow_the_target_and_channel() {
    use GpuBlendFactor as F;
    let identity = GpuBlendEquation::Add { src: F::One, dst: F::Zero };
    for a in 0..=F::SrcAlphaSaturate.0 {
        for b in 0..=F::SrcAlphaSaturate.0 {
            let (src, dst) = (F(a), F(b));
            let color = |x| x == F::ConstantColor || x == F::OneMinusConstantColor;
            let alpha = |x| x == F::ConstantAlpha || x == F::OneMinusConstantAlpha;
            let mixed = (color(src) && alpha(dst)) || (color(dst) && alpha(src));
            let compact = a <= F::OneMinusDstAlpha.0 && b <= F::OneMinusDstAlpha.0;
            for eq in [
                GpuBlendEquation::Add { src, dst },
                GpuBlendEquation::Subtract { src, dst },
                GpuBlendEquation::ReverseSubtract { src, dst },
            ] {
                for (rgb, opacity, allowed) in [(eq, identity, !mixed || MIXED_CONSTANT_RGB), (identity, eq, true)] {
                    let state = GpuBlendState::equations(rgb, opacity);
                    assert_eq!(
                        checked_blend(state),
                        if allowed && (compact || cfg!(feature = "extended-rendering")) {
                            Ok(state)
                        } else {
                            Err(RENDER_E_UNSUPPORTED)
                        },
                        "{state:?}"
                    );
                }
            }
        }
    }
    let bad = GpuBlendEquation::Add { src: F(255), dst: F::Zero };
    assert_eq!(checked_blend(GpuBlendState::equations(bad, identity)), Err(NC_E_INVALID_ARG));
}

/// Clamping happens before snapshotting, including dormant constants.
/// Component masks never authorize an undeclared output location.
#[test]
fn blend_routes_and_constant_values_are_validated_before_allocation() {
    for (color_outputs, color_write) in [(0, 1), (16, 0), (1, 16), (255, 255)] {
        assert_eq!(
            checked_blend(GpuBlendState {
                color_outputs,
                color_write,
                ..Default::default()
            }),
            Err(NC_E_INVALID_ARG)
        );
    }
    assert_eq!(
        checked_blend(GpuBlendState { color_outputs: 5, ..Default::default() }).is_ok(),
        cfg!(feature = "extended-rendering")
    );
    assert_eq!(checked_blend(GpuBlendState::no_color()).is_ok(), cfg!(feature = "extended-rendering"));
    for lane in 0..4 {
        for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut state = GpuBlendState::default();
            state.constant[lane] = invalid;
            assert_eq!(checked_blend(state), Err(NC_E_INVALID_ARG));
        }
    }
    let state = GpuBlendState {
        constant: [-4., 0.125, 0.75, 4.],
        ..Default::default()
    };
    assert_eq!(checked_blend(state).unwrap().constant, [0., 0.125, 0.75, 1.]);
}

#[test]
fn rasterization_rejects_invalid_widths_and_unsupported_state() {
    let normal = GpuRasterizationState::default();
    let width = |line_width| validate_rasterization(GpuRasterizationState { line_width, ..normal }, 1., 4.);
    for bad in [f32::NEG_INFINITY, -0.25, -0., 0., f32::INFINITY, f32::NAN] {
        assert_eq!(width(bad), Err(NC_E_INVALID_ARG));
    }
    for bad in [1.0f32.next_down(), 4.0f32.next_up()] {
        assert_eq!(width(bad), Err(RENDER_E_UNSUPPORTED));
    }
    for valid in [1., 2.5, 4.] {
        assert_eq!(width(valid), Ok(()));
    }
    let check = |state| validate_rasterization(state, 1., 1.);
    assert_eq!(check(GpuRasterizationState { cull: GpuCullMode(u8::MAX), ..normal }), Err(NC_E_INVALID_ARG));
    assert_eq!(
        check(GpuRasterizationState {
            front_face: GpuFrontFace(u8::MAX),
            ..normal
        }),
        Err(NC_E_INVALID_ARG)
    );
    assert_eq!(check(GpuRasterizationState { line_width: 2., ..normal }), Err(RENDER_E_UNSUPPORTED));
    assert_eq!(check(GpuRasterizationState { dither: true, ..normal }).is_ok(), DITHER);
    for state in [
        GpuRasterizationState { discard: true, ..normal },
        GpuRasterizationState {
            cull: GpuCullMode::FrontAndBack,
            ..normal
        },
    ] {
        assert_eq!(check(state).is_ok(), cfg!(feature = "extended-rendering"));
    }
}

/// Exhaust both face choices, all operations, their positions and both
/// permission bits. The zero write mask never grants comparison access.
#[cfg(all(test, feature = "extended-rendering"))]
#[test]
fn stencil_admission_checks_permissions_masks_and_precision() {
    use GpuStencilOp as Op;
    let none = RenderGroupPermissions::none();
    let all = RenderGroupPermissions {
        read_stencil: true,
        write_stencil: true,
        ..none
    };
    let mut state = GpuStencilState::default();
    assert_eq!(checked_stencil(&mut state, false, all), Err(NC_E_INVALID_ARG));
    for read_stencil in [false, true] {
        for write_stencil in [false, true] {
            let p = RenderGroupPermissions { read_stencil, write_stencil, ..none };
            for op in (0..=Op::DecrementWrap.0).map(Op) {
                for write_mask in [0, 1, 255, 256] {
                    for idx in 0..6 {
                        let mut state = GpuStencilState::default();
                        state.front.write_mask = write_mask;
                        state.back.write_mask = write_mask;
                        let face = if idx < 3 { &mut state.front } else { &mut state.back };
                        match idx % 3 {
                            0 => face.fail = op,
                            1 => face.depth_fail = op,
                            _ => face.pass = op,
                        }
                        let allowed = op == Op::Keep || write_mask & 255 == 0 || (write_stencil && (read_stencil || matches!(op, Op::Replace | Op::Zero)));
                        assert_eq!(checked_stencil(&mut state, true, p), if allowed { Ok(()) } else { Err(RENDER_E_PERMISSION) });
                    }
                }
            }
            let mut state = GpuStencilState::default();
            state.back.compare = GpuCompare::Equal;
            assert_eq!(
                checked_stencil(&mut state, true, p),
                if read_stencil { Ok(()) } else { Err(RENDER_E_PERMISSION) }
            );
        }
    }
    state.front.reference = u32::MAX;
    state.back.reference = 255;
    state.back.read_mask = 511;
    state.front.write_mask = 511;
    checked_stencil(&mut state, true, all).unwrap();
    assert_eq!(state.front, state.back);
    let mut different = state;
    different.back.reference = 7;
    let expected = if SEPARATE_STENCIL_VALUES { Ok(()) } else { Err(RENDER_E_UNSUPPORTED) };
    assert_eq!(checked_stencil(&mut different, true, all), expected);
    different = state;
    different.front.write_mask = 7;
    assert_eq!(checked_stencil(&mut different, true, all), expected);
    different = state;
    different.back.read_mask = 7;
    assert_eq!(checked_stencil(&mut different, true, all), expected);
    state.front.compare = GpuCompare(255);
    assert_eq!(checked_stencil(&mut state, true, all), Err(NC_E_INVALID_ARG));
    state.front.compare = GpuCompare::Always;
    state.back.depth_fail = Op(255);
    assert_eq!(checked_stencil(&mut state, true, all), Err(NC_E_INVALID_ARG));
}

/// The mask has a nested set of covered samples as the fraction increases.
/// Invert the chosen samples, never the fraction before rounding.
#[cfg(any(feature = "vulkan", feature = "wgpu"))]
pub(crate) fn sample_mask(state: GpuMultisampleState, samples: u32) -> u32 {
    #[cfg(feature = "extended-rendering")]
    if let neocogi_com_sdk::ComOption::Some(coverage) = state.coverage {
        let n = (samples as f32 * coverage.value).round() as u32;
        let mask = (1u32 << n) - 1;
        return if coverage.invert { !mask } else { mask };
    }
    let _ = (state, samples);
    u32::MAX
}
