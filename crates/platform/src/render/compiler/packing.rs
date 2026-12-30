//! Deterministic scalar and vector interstage locations. Arrays and matrix
//! columns must be expanded before this layer sees individual leaves.
use super::{
    Layout,
    super::{reflection::Reflection, CompileError},
};
use crate::render::{abi::*, shader::IoLocation};
use neocogi_com_sdk::{NC_E_INVALID_ARG, NC_E_OUT_OF_MEMORY, NC_E_OUT_OF_RANGE, NcStatus};

/// An entry's other direction carries attributes or render targets.
pub(super) fn leaves(stage: GpuShaderStage, reflection: &Reflection) -> &[IoLocation] {
    if stage == GpuShaderStage::Vertex {
        &reflection.outputs
    } else {
        &reflection.inputs
    }
}

/// A physical vector in WGSL has exactly one family and interpolation
/// mode. Both stages use the same set of live leaves.
#[derive(Clone, Copy)]
struct Row {
    /// Scalar family and interpolation of the first assignment.
    first: IoLocation,
    /// First free component of a consecutive prefix.
    used: u8,
}
impl Row {
    /// Rows cannot mix integer signedness, sampling mode or interpolation.
    fn accepts(&self, leaf: IoLocation) -> bool {
        self.first.shape.kind == leaf.shape.kind && self.first.qualifier == leaf.qualifier
    }
}

/// An inspection module can precede any particular raster projection.
/// GLSL also uses these logical addresses when the portable grid fails
/// and only the native linker can decide whether allocation succeeds.
fn logical(leaves: &[IoLocation]) -> Result<Vec<ShaderVaryingAssignment>, NcStatus> {
    let mut result = Vec::new();
    result.try_reserve_exact(leaves.len()).map_err(|_| NC_E_OUT_OF_MEMORY)?;
    result.extend(leaves.iter().map(|l| ShaderVaryingAssignment {
        location: l.location,
        row: l.location,
        component: 0,
    }));
    Ok(result)
}

/// Check the physical producer and consumer independently. The pipeline
/// already matched every input, so both sides share these active leaves.
pub(crate) fn raster_map(fragment: &crate::render::shader::Shader, physical: (u32, u32), points: bool) -> Result<Vec<ShaderVaryingAssignment>, NcStatus> {
    let leaves = &fragment.inputs;
    let front = fragment.front_facing;
    let position = fragment.fragment_position;
    let target = fragment.code.target();
    let (outputs, inputs) = super::component_limits(target, physical);
    // Native GL may improve on the packing algorithm, but may not
    // exceed the separately advertised component budget.
    if target != ShaderTarget::Wgsl {
        let components = leaves.iter().map(|l| u32::from(l.shape.components)).sum::<u32>();
        if components > outputs || components + u32::from(front) + 4 * u32::from(position) + 2 * u32::from(fragment.reads_point_coord) > inputs {
            return Err(NC_E_OUT_OF_RANGE);
        }
    }
    let rows = match target {
        ShaderTarget::Wgsl => {
            // Point lists cost one producer variable. FrontFacing costs
            // one consumer variable. Fragment position costs none here.
            (outputs / 4)
                .saturating_sub(u32::from(points))
                .min((inputs / 4).saturating_sub(u32::from(front)))
        }
        // Built-ins use components but no user Location slots.
        ShaderTarget::SpirV => physical.0.min(physical.1) / 4,
        ShaderTarget::GlslEs300 => {
            return match super::es_layout::pack(leaves, outputs, inputs, position, front, fragment.reads_point_coord)? {
                Some(map) => Ok(map),
                None => logical(leaves),
            };
        }
        _ => return Err(NC_E_INVALID_ARG),
    };
    assign(leaves, rows)
}

/// A capture-only link has no consumer. Select just the requested leaves,
/// sorted in declaration order for the stage-local writer validation.
pub(crate) fn capture_map(
    vertex: &crate::render::shader::Shader,
    selectors: &[GpuFeedbackVarying],
    physical: (u32, u32),
) -> Result<Vec<ShaderVaryingAssignment>, NcStatus> {
    let target = vertex.code.target();
    let leaves: Vec<_> = vertex
        .outputs
        .iter()
        .copied()
        .filter(|l| selectors.contains(&GpuFeedbackVarying::Location(l.location)))
        .collect();
    if leaves.iter().map(|l| u32::from(l.shape.components)).sum::<u32>() > super::component_limits(target, physical).0 {
        return Err(NC_E_OUT_OF_RANGE);
    }
    if target == ShaderTarget::GlslEs300 {
        logical(&leaves)
    } else {
        assign(&leaves, physical.0 / 4)
    }
}

/// Prefer the original declarations when every ID is addressable. Otherwise
/// pack wider values first and use increasing logical ID as the tie breaker.
/// The bounded search visits at most 64 leaves and 16 rows.
pub(crate) fn assign(leaves: &[IoLocation], limit: u32) -> Result<Vec<ShaderVaryingAssignment>, NcStatus> {
    let limit = limit.min(16) as usize;
    if leaves.iter().all(|leaf| (leaf.location as usize) < limit) {
        return logical(leaves);
    }
    let mut result = Vec::new();
    result.try_reserve_exact(leaves.len()).map_err(|_| NC_E_OUT_OF_MEMORY)?;
    let mut rows = [None::<Row>; 16];
    for width in (1..=4).rev() {
        for &leaf in leaves {
            if leaf.shape.components != width {
                continue;
            }
            let row = rows[..limit]
                .iter()
                .position(|r| r.is_none_or(|r| r.accepts(leaf) && r.used + width <= 4))
                .ok_or(NC_E_OUT_OF_RANGE)?;
            let state = rows[row].get_or_insert(Row { first: leaf, used: 0 });
            result.push(ShaderVaryingAssignment {
                location: leaf.location,
                row: row as u32,
                component: state.used,
            });
            state.used += width;
        }
    }
    result.sort_unstable_by_key(|a| a.location);
    Ok(result)
}

/// External callers may choose sparse rows or lane holes. Verify occupancy
/// from the selected program's original widths before moving any component.
pub(super) fn validate(leaves: &[IoLocation], map: &[ShaderVaryingAssignment], producer: bool, target: ShaderTarget) -> Result<(), NcStatus> {
    if (!producer && leaves.len() != map.len()) || map.windows(2).any(|pair| pair[0].location >= pair[1].location) {
        return Err(NC_E_INVALID_ARG);
    }
    let gl = target == ShaderTarget::GlslEs300;
    let mut rows = [None::<Row>; 64];
    let mut taken = [0u8; 64];
    for a in map {
        let leaf = *leaves.iter().find(|v| v.location == a.location).ok_or(NC_E_INVALID_ARG)?;
        let width = leaf.shape.components;
        let row = a.row as usize;
        if row >= (if gl { 64 } else { 16 }) || a.component > 4 - width {
            return Err(NC_E_INVALID_ARG);
        }
        let mask = ((1u8 << width) - 1) << a.component;
        let state = rows[row].get_or_insert(Row { first: leaf, used: 0 });
        let compatible = if gl {
            (state.first.qualifier == ShaderQualifier::Flat) == (leaf.qualifier == ShaderQualifier::Flat)
        } else {
            state.accepts(leaf)
        };
        if !compatible || taken[row] & mask != 0 {
            return Err(NC_E_INVALID_ARG);
        }
        taken[row] |= mask;
    }
    Ok(())
}

impl Layout {
    /// Standalone stages do not know which outputs have a consumer.
    pub(in crate::render::compiler) fn standalone(target: ShaderTarget, stage: GpuShaderStage, reflection: &Reflection) -> Result<Self, CompileError> {
        let values = leaves(stage, reflection);
        let map = assign(values, 16)
            .or_else(|status| {
                if status == NC_E_OUT_OF_RANGE && (stage == GpuShaderStage::Vertex || target == ShaderTarget::GlslEs300) {
                    logical(values)
                } else {
                    Err(status)
                }
            })
            .map_err(|status| {
                if status == NC_E_OUT_OF_MEMORY {
                    CompileError::Allocation
                } else {
                    CompileError::Invalid("interstage interface exceeds sixteen physical rows".into())
                }
            })?;
        Ok(Self::from_rows(stage, reflection, &map, None))
    }
    /// An unchanged map needs no wrapper or extra stage metadata.
    pub(super) fn from_rows(
        stage: GpuShaderStage,
        reflection: &Reflection,
        map: &[ShaderVaryingAssignment],
        _capture: Option<super::feedback::Capture>,
    ) -> Self {
        let values = leaves(stage, reflection);
        let mapped = if !reflection.wrapper && map.len() == values.len() && map.iter().all(|a| a.location == a.row && a.component == 0) {
            None
        } else {
            Some(
                map.iter()
                    .map(|&a| {
                        let value = values.iter().find(|v| v.location == a.location).expect("validated raster assignment");
                        (*value, a)
                    })
                    .collect(),
            )
        };
        Self {
            mapped,
            #[cfg(any(feature = "glow", feature = "webgl", feature = "vulkan"))]
            capture: _capture,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::shader::IoShape;

    /// A distinct floating point declaration for each logical location.
    fn scalars(count: u32) -> Vec<IoLocation> {
        (0..count)
            .map(|location| IoLocation {
                location,
                first_location: location,
                columns: 1,
                elements: 1,
                qualifier: ShaderQualifier::PerspectiveCenter,
                vertex_format: None,
                shape: IoShape {
                    kind: ShaderScalar::Float32,
                    components: 1,
                },
            })
            .collect()
    }

    /// The seventeenth leaf needs only the first lane of row four.
    /// A full interface uses every bit of the u64 location mask.
    #[test]
    fn every_width_and_last_legal_lane() {
        for width in 1..=4 {
            let per = 4 / width;
            let count = 16 * u32::from(per);
            let mut leaves = scalars(count);
            for leaf in &mut leaves {
                leaf.shape.components = width;
            }
            let map = assign(&leaves, 16).unwrap();
            validate(&leaves, &map, false, ShaderTarget::Wgsl).unwrap();
            for (i, a) in map.iter().enumerate() {
                assert_eq!(a.location, i as u32);
                assert_eq!(a.row, i as u32 / u32::from(per));
                assert_eq!(a.component, (i as u8 % per) * width);
            }
        }
        let mut values = scalars(17);
        let map = assign(&values, 16).unwrap();
        assert_eq!((map[16].row, map[16].component), (4, 0));
        for v in &mut values {
            v.shape.components = 3;
        }
        assert_eq!(assign(&values, 16).err(), Some(NC_E_OUT_OF_RANGE));
    }

    /// Rejection is independent of whether the producer chose the normal
    /// deterministic layout. Reject overlap, wrong families and lane overflow.
    #[test]
    fn both_width_and_qualifier_constrain_shared_rows() {
        let mut values = scalars(17);
        let mut map = assign(&values, 16).unwrap();
        for invalid in [0, 4, u8::MAX] {
            map[1].component = invalid;
            assert_eq!(validate(&values, &map, false, ShaderTarget::Wgsl), Err(NC_E_INVALID_ARG));
        }
        map[1].component = 1;
        values[0].qualifier = ShaderQualifier::PerspectiveCentroid;
        assert_eq!(validate(&values, &map, false, ShaderTarget::Wgsl), Err(NC_E_INVALID_ARG));
        for v in &mut values {
            v.qualifier = ShaderQualifier::Flat;
        }
        values[0].shape.kind = ShaderScalar::Sint32;
        assert_eq!(validate(&values, &map, false, ShaderTarget::Wgsl), Err(NC_E_INVALID_ARG));
        let fixed = assign(&values, 16).unwrap();
        validate(&values, &fixed, false, ShaderTarget::Wgsl).unwrap();
        assert_ne!(fixed[0].row, fixed[1].row);
        validate(&values, &fixed[..1], true, ShaderTarget::Wgsl).unwrap();
        assert_eq!(validate(&values, &fixed[..1], false, ShaderTarget::Wgsl), Err(NC_E_INVALID_ARG));
    }

    /// A new producer-only scalar can fit the standalone interface without
    /// displacing any of the sixteen three-lane values needed for raster.
    #[test]
    fn projection_reclaims_rows_and_respects_smaller_budgets() {
        let mut values = scalars(17);
        for leaf in &mut values[..16] {
            leaf.shape.components = 3;
        }
        let standalone = assign(&values, 16).unwrap();
        assert_eq!(standalone[16].component, 3);
        let linked = assign(&values[..16], 16).unwrap();
        validate(&values, &linked, true, ShaderTarget::Wgsl).unwrap();
        assert_eq!(assign(&values[..16], 15).err(), Some(NC_E_OUT_OF_RANGE));
        let scalars = scalars(16);
        let tight = assign(&scalars, 15).unwrap();
        assert_eq!((tight[15].row, tight[15].component), (3, 3));
        assert_eq!(assign(&scalars, 0).err(), Some(NC_E_OUT_OF_RANGE));
    }

    /// Physical limits describe different resources on Vulkan and wgpu.
    /// Use a small artificial device to exercise every exact boundary.
    #[test]
    fn stages_charge_only_their_own_builtins() {
        use crate::render::shader::{Shader, ShaderCode};
        let mut f = Shader {
            stage: GpuShaderStage::Fragment,
            entry: "fs".into(),
            code: ShaderCode::SpirV(Vec::new()),
            fragment_position: false,
            front_facing: false,
            uses_discard: false,
            writes_depth: false,
            writes_point_size: false,
            reads_point_coord: false,
            reads_depth_range: false,
            inputs: scalars(2),
            outputs: Vec::new(),
            uniforms: Vec::new(),
            textures: Vec::new(),
        };
        for v in &mut f.inputs {
            v.shape.components = 4;
        }
        assert!(raster_map(&f, (13, 8), false).is_ok());
        assert_eq!(raster_map(&f, (12, 8), false).err(), Some(NC_E_OUT_OF_RANGE));
        f.fragment_position = true;
        assert_eq!(raster_map(&f, (13, 11), false).err(), Some(NC_E_OUT_OF_RANGE));
        assert!(raster_map(&f, (13, 12), false).is_ok());
        f.front_facing = true;
        assert_eq!(raster_map(&f, (13, 12), false).err(), Some(NC_E_OUT_OF_RANGE));
        assert!(raster_map(&f, (13, 13), false).is_ok());
        f.code = ShaderCode::Wgsl(String::new());
        assert!(raster_map(&f, (12, 12), true).is_ok());
        assert_eq!(raster_map(&f, (8, 12), true).err(), Some(NC_E_OUT_OF_RANGE));
        assert_eq!(raster_map(&f, (12, 8), false).err(), Some(NC_E_OUT_OF_RANGE));
        f.front_facing = false;
        assert!(raster_map(&f, (8, 8), false).is_ok());

        // GL can use additional physical space. Keep names linkable even
        // when the portable rectangle allocator cannot prove admission.
        f.code = ShaderCode::GlslEs300(String::new());
        f.inputs[0].shape.components = 3;
        f.inputs[1].shape.components = 3;
        f.inputs[1].location = 63;
        f.inputs[0].columns = 2;
        f.inputs[1].columns = 2;
        f.inputs[0].location = 62;
        f.inputs[0].first_location = 62;
        f.inputs[1].first_location = 62;
        let map = raster_map(&f, (8, 12), false).unwrap();
        assert_eq!(map[1].row, 63);
        validate(&f.inputs, &map, false, ShaderTarget::GlslEs300).unwrap();
        for target in [ShaderTarget::SpirV, ShaderTarget::Wgsl] {
            assert_eq!(validate(&f.inputs, &map, false, target), Err(NC_E_INVALID_ARG));
        }
    }

    /// Device caps apply before any optional native GL fallback, even on
    /// hardware with a larger component budget than the public profile.
    #[test]
    fn larger_native_limits_still_obey_both_profile_ceilings() {
        use crate::render::shader::{Shader, ShaderCode};
        let mut fragment = Shader {
            stage: GpuShaderStage::Fragment,
            entry: "fs".into(),
            code: ShaderCode::SpirV(Vec::new()),
            fragment_position: true,
            front_facing: true,
            uses_discard: false,
            writes_depth: false,
            writes_point_size: false,
            reads_point_coord: false,
            reads_depth_range: false,
            inputs: scalars(17),
            outputs: Vec::new(),
            uniforms: Vec::new(),
            textures: Vec::new(),
        };
        for v in &mut fragment.inputs {
            v.shape.components = 4;
        }
        for code in [
            ShaderCode::SpirV(Vec::new()),
            ShaderCode::GlslEs300(String::new()),
            ShaderCode::Wgsl(String::new()),
        ] {
            fragment.code = code;
            assert_eq!(raster_map(&fragment, (128, 128), false).err(), Some(NC_E_OUT_OF_RANGE));
            let extra = fragment.inputs.pop().unwrap();
            assert_eq!(raster_map(&fragment, (128, 128), false).err(), Some(NC_E_OUT_OF_RANGE));
            fragment.fragment_position = false;
            fragment.front_facing = false;
            assert!(raster_map(&fragment, (128, 128), false).is_ok());
            if fragment.code.target() != ShaderTarget::Wgsl {
                fragment.reads_point_coord = true;
                assert_eq!(raster_map(&fragment, (128, 128), true).err(), Some(NC_E_OUT_OF_RANGE));
                fragment.reads_point_coord = false;
            }
            fragment.inputs.push(extra);
            assert_eq!(raster_map(&fragment, (128, 128), false).err(), Some(NC_E_OUT_OF_RANGE));
            fragment.fragment_position = true;
            fragment.front_facing = true;
        }
    }
}
