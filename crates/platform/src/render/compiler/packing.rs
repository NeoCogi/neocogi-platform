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
/// mode. Keep unmatched vertex outputs separate so both active stages
/// derive the same physical width without peeking at the opposite writer.
#[derive(Clone, Copy)]
struct Row {
    /// Scalar family and interpolation of the first assignment.
    first: IoLocation,
    /// Matched and producer-only outputs occupy disjoint rows.
    active: bool,
    /// First free component of a consecutive prefix.
    used: u8,
}
impl Row {
    /// Rows cannot mix integer signedness, sampling mode or interpolation.
    fn accepts(&self, leaf: IoLocation, active: bool) -> bool {
        self.first.shape.kind == leaf.shape.kind && self.first.qualifier == leaf.qualifier && self.active == active
    }
}

/// Prefer the original declarations when every ID is addressable. Otherwise
/// pack wider values first and use increasing logical ID as the tie breaker.
/// The bounded search visits at most 64 leaves and 16 rows.
pub(crate) fn assign(leaves: &[IoLocation], live: u64) -> Result<Vec<ShaderVaryingAssignment>, NcStatus> {
    let mut result = Vec::new();
    result.try_reserve_exact(leaves.len()).map_err(|_| NC_E_OUT_OF_MEMORY)?;
    if leaves.iter().all(|leaf| leaf.location < 16) {
        result.extend(leaves.iter().map(|l| ShaderVaryingAssignment {
            location: l.location,
            row: l.location,
            component: 0,
        }));
        return Ok(result);
    }
    let mut rows = [None::<Row>; 16];
    for active in [true, false] {
        for width in (1..=4).rev() {
            for &leaf in leaves {
                if leaf.shape.components != width || (live & (1u64 << leaf.location) != 0) != active {
                    continue;
                }
                let row = rows
                    .iter()
                    .position(|r| r.is_none_or(|r| r.accepts(leaf, active) && r.used + width <= 4))
                    .ok_or(NC_E_OUT_OF_RANGE)?;
                let state = rows[row].get_or_insert(Row { first: leaf, active, used: 0 });
                result.push(ShaderVaryingAssignment {
                    location: leaf.location,
                    row: row as u32,
                    component: state.used,
                });
                state.used += width;
            }
        }
    }
    result.sort_unstable_by_key(|a| a.location);
    Ok(result)
}

/// External callers may choose sparse rows or lane holes. Verify occupancy
/// from the selected program's original widths before moving any component.
pub(super) fn validate(leaves: &[IoLocation], map: &[ShaderVaryingAssignment]) -> Result<(), NcStatus> {
    if leaves.len() != map.len() {
        return Err(NC_E_INVALID_ARG);
    }
    let mut rows = [None::<Row>; 16];
    let mut taken = [0u8; 16];
    for (&leaf, a) in leaves.iter().zip(map) {
        let width = leaf.shape.components;
        let row = a.row as usize;
        if leaf.location != a.location || row >= 16 || a.component > 4 - width {
            return Err(NC_E_INVALID_ARG);
        }
        let mask = ((1u8 << width) - 1) << a.component;
        let state = rows[row].get_or_insert(Row { first: leaf, active: true, used: 0 });
        if !state.accepts(leaf, true) || taken[row] & mask != 0 {
            return Err(NC_E_INVALID_ARG);
        }
        taken[row] |= mask;
    }
    Ok(())
}

impl Layout {
    /// Standalone stages do not know which outputs have a consumer.
    pub(in crate::render::compiler) fn standalone(stage: GpuShaderStage, reflection: &Reflection) -> Result<Self, CompileError> {
        let values = leaves(stage, reflection);
        let map = assign(values, u64::MAX).map_err(|status| {
            if status == NC_E_OUT_OF_MEMORY {
                CompileError::Allocation
            } else {
                CompileError::Invalid("interstage interface exceeds sixteen physical rows".into())
            }
        })?;
        Ok(Self::from_rows(values, &map))
    }
    /// An unchanged map needs no wrapper or extra stage metadata.
    pub(super) fn from_rows(values: &[IoLocation], map: &[ShaderVaryingAssignment]) -> Self {
        if map.iter().all(|a| a.location == a.row && a.component == 0) {
            return Self::default();
        }
        let mut layout = Self::default();
        layout.fields.extend(values.iter().copied().zip(map.iter().copied()));
        layout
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
                qualifier: ShaderQualifier::PerspectiveCenter,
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
            let map = assign(&leaves, u64::MAX).unwrap();
            validate(&leaves, &map).unwrap();
            for (i, a) in map.iter().enumerate() {
                assert_eq!(a.location, i as u32);
                assert_eq!(a.row, i as u32 / u32::from(per));
                assert_eq!(a.component, (i as u8 % per) * width);
            }
        }
        let mut values = scalars(17);
        let map = assign(&values, u64::MAX).unwrap();
        assert_eq!((map[16].row, map[16].component), (4, 0));
        for v in &mut values {
            v.shape.components = 3;
        }
        assert_eq!(assign(&values, u64::MAX).err(), Some(NC_E_OUT_OF_RANGE));
    }

    /// Rejection is independent of whether the producer chose the normal
    /// deterministic layout. Reject overlap, wrong families and lane overflow.
    #[test]
    fn both_width_and_qualifier_constrain_shared_rows() {
        let mut values = scalars(17);
        let mut map = assign(&values, u64::MAX).unwrap();
        for invalid in [0, 4, u8::MAX] {
            map[1].component = invalid;
            assert_eq!(validate(&values, &map), Err(NC_E_INVALID_ARG));
        }
        map[1].component = 1;
        values[0].qualifier = ShaderQualifier::PerspectiveCentroid;
        assert_eq!(validate(&values, &map), Err(NC_E_INVALID_ARG));
        for v in &mut values {
            v.qualifier = ShaderQualifier::Flat;
        }
        values[0].shape.kind = ShaderScalar::Sint32;
        assert_eq!(validate(&values, &map), Err(NC_E_INVALID_ARG));
        let fixed = assign(&values, u64::MAX).unwrap();
        validate(&values, &fixed).unwrap();
        assert_ne!(fixed[0].row, fixed[1].row);
        let projected = assign(&values, 1 << 16).unwrap();
        assert!(projected[..16].iter().all(|a| a.row != projected[16].row));
    }
}
