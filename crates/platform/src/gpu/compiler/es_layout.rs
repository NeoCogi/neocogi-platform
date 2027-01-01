//! GLSL ES 3.00 chapter 11. Fit declarations into contiguous rectangles
//! before flattening them. GL links the emitted names and can accept more
//! interfaces than this minimum guarantee.

use crate::render::{
    abi::{ShaderVaryingAssignment, ShaderQualifier},
    shader::IoLocation,
};
use neocogi_com_sdk::{NcStatus, NC_E_OUT_OF_MEMORY};
use std::cmp::Reverse;

/// One declaration before flattening. Fragment built-ins occupy storage
/// but have no user ID and cannot become capture names.
#[derive(Clone, Copy)]
struct Item {
    /// Original declared shape, absent for generated built-in uses.
    origin: Option<IoLocation>,
    /// Lane count of the reserved rectangle, including matrix padding.
    width: u8,
    /// Number of rows per array element.
    rows: u32,
    /// Number of adjacent elements, largest first within a class.
    elements: u8,
    /// Mat4, mat2, vec4, mat3, vec3, vec2 and scalar, in that order.
    class: u8,
    /// A row can contain either flat or smooth declarations.
    flat: bool,
}

impl Item {
    /// Rectangular matrices take their enclosing square's footprint.
    /// A two-column square consumes two complete rows.
    fn declaration(v: IoLocation) -> Self {
        let w = v.shape.components;
        let (width, rows, class) = if v.columns == 1 {
            (
                w,
                1,
                match w {
                    4 => 2,
                    3 => 4,
                    2 => 5,
                    _ => 6,
                },
            )
        } else {
            match v.columns.max(w) {
                4 => (4, 4, 0),
                3 => (3, 3, 3),
                _ => (4, 2, 1),
            }
        };
        Self {
            origin: Some(v),
            width,
            rows,
            elements: v.elements,
            class,
            flat: v.qualifier == ShaderQualifier::Flat,
        }
    }

    /// Height of a complete, unsplittable array.
    fn height(self) -> usize {
        self.rows as usize * self.elements as usize
    }
}

/// Four low bits describe occupied columns. An empty row has no qualifier.
#[derive(Default, Clone, Copy)]
struct Row {
    /// x, y, z and w occupy bits zero through three.
    used: u8,
    /// The qualifier of the first assigned rectangle in a nonempty row.
    flat: bool,
}

impl Row {
    /// Skipped lanes stay free for subsequent compatible values.
    fn fits(self, flat: bool, mask: u8) -> bool {
        self.used == 0 || (flat == self.flat && self.used & mask == 0)
    }
}

/// Find a legal origin without changing earlier assignments. The grid is
/// at most sixteen rows by four columns, including built-in uses.
fn place(rows: &[Row], item: Item) -> Option<(usize, u8)> {
    let h = item.height();
    let last = rows.len().checked_sub(h)?;
    let free = |y: usize, mask: u8| rows[y..y + h].iter().all(|r| r.fits(item.flat, mask));
    if item.width == 1 {
        // Choose the tightest available column, then its lowest free run.
        // A different interpolation mode can split a column into runs.
        return (0..4u8)
            .filter_map(|x| {
                let mask = 1u8 << x;
                let y = (0..=last).find(|&y| free(y, mask))?;
                let count = rows.iter().filter(|r| r.fits(item.flat, mask)).count();
                Some((count, x, y))
            })
            .min()
            .map(|(_, x, y)| (y, x));
    }
    let mask = (1u8 << item.width) - 1;
    if let Some(y) = (0..=last).find(|&y| free(y, mask)) {
        return Some((y, 0));
    }
    if item.width == 2 {
        return (0..=last).rev().find(|&y| free(y, mask << 2)).map(|y| (y, 2));
    }
    None
}

/// Test one stage against its own grid. A failed guarantee is not a
/// resource-allocation error. The caller can still try the native linker.
fn grid(leaves: &[IoLocation], components: u32, position: bool, front: bool, point: bool) -> Result<Option<Vec<ShaderVaryingAssignment>>, NcStatus> {
    let mut items = Vec::new();
    items.try_reserve_exact(leaves.len() + 3).map_err(|_| NC_E_OUT_OF_MEMORY)?;
    items.extend(leaves.iter().copied().filter(|v| v.location == v.first_location).map(Item::declaration));
    if position {
        items.push(Item {
            origin: None,
            width: 4,
            rows: 1,
            elements: 1,
            class: 2,
            flat: false,
        });
    }
    if point {
        items.push(Item {
            origin: None,
            width: 2,
            rows: 1,
            elements: 1,
            class: 5,
            flat: false,
        });
    }
    if front {
        items.push(Item {
            origin: None,
            width: 1,
            rows: 1,
            elements: 1,
            class: 6,
            flat: true,
        });
    }
    items.sort_unstable_by_key(|item| (item.class, !item.flat, Reverse(item.elements), item.origin.map(|o| o.location)));
    let mut storage = [Row::default(); 16];
    let rows = &mut storage[..(components / 4).min(16) as usize];
    let mut map = Vec::new();
    map.try_reserve_exact(leaves.len()).map_err(|_| NC_E_OUT_OF_MEMORY)?;
    for item in items {
        let Some((y, x)) = place(rows, item) else { return Ok(None) };
        for row in &mut rows[y..y + item.height()] {
            row.used |= ((1u8 << item.width) - 1) << x;
            row.flat = item.flat;
        }
        if let Some(v) = item.origin {
            for i in 0..u32::from(v.elements) {
                for j in 0..u32::from(v.columns) {
                    map.push(ShaderVaryingAssignment {
                        location: v.first_location + i * u32::from(v.columns) + j,
                        row: y as u32 + i * item.rows + j,
                        component: x,
                    });
                }
            }
        }
    }
    map.sort_unstable_by_key(|a| a.location);
    Ok(Some(map))
}

/// Use the producer's row numbers for the shared map if both grids fit.
/// The fragment's own grid independently accounts for its built-ins.
pub(super) fn pack(
    leaves: &[IoLocation],
    outputs: u32,
    inputs: u32,
    position: bool,
    front: bool,
    point: bool,
) -> Result<Option<Vec<ShaderVaryingAssignment>>, NcStatus> {
    if grid(leaves, inputs, position, front, point)?.is_none() {
        return Ok(None);
    }
    grid(leaves, outputs, false, false, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::shader::{IoShape, ShaderScalar};

    /// Consecutive complete ranges from column, width, length triples.
    fn values(shapes: &[(u8, u8, u8)]) -> Vec<IoLocation> {
        let mut items = Vec::new();
        for &(columns, components, elements) in shapes {
            let location = items.len() as u32;
            let origin = IoLocation {
                location,
                first_location: location,
                columns,
                elements,
                shape: IoShape { kind: ShaderScalar::Float32, components },
                qualifier: ShaderQualifier::PerspectiveCenter,
                vertex_format: None,
            };
            items.extend(origin.leaves());
        }
        items
    }

    /// Reproduce the layout illustrated in GLSL ES 3.00 chapter 11.
    /// A mat2x3 reserves a third row. The four-element vec2 array
    /// uses the second pair of lanes from the high end of the grid.
    #[test]
    fn rectangular_matrices_pair_fallback_and_scalar_columns() {
        let v = values(&[
            (1, 4, 1),
            (3, 3, 1),
            (2, 3, 1),
            (1, 2, 6),
            (1, 2, 4),
            (1, 2, 1),
            (1, 1, 3),
            (1, 1, 2),
            (1, 1, 1),
        ]);
        let map = pack(&v, 64, 64, false, false, false).unwrap().unwrap();
        assert_eq!(map.len(), 23);
        for (id, row, component) in [
            (0, 0, 0),
            (1, 1, 0),
            (3, 3, 0),
            (4, 4, 0),
            (5, 5, 0),
            (6, 7, 0),
            (11, 12, 0),
            (12, 12, 2),
            (15, 15, 2),
            (16, 13, 0),
            (17, 7, 2),
            (19, 9, 2),
            (20, 14, 0),
            (21, 15, 0),
            (22, 14, 1),
        ] {
            assert_eq!((map[id].row, map[id].component), (row, component), "leaf {id}");
        }
        let m = values(&[(2, 2, 2), (1, 2, 1)]);
        assert!(pack(&m, 16, 64, false, false, false).unwrap().is_none());
        assert_eq!(pack(&m, 20, 64, false, false, false).unwrap().unwrap()[4].row, 4);
    }

    /// Built-ins only reduce the fragment input budget. The ES rules group
    /// centroid and center together and keep flat lanes separate.
    #[test]
    fn qualifiers_and_fragment_builtins_constrain_each_grid() {
        let mut v = values(&[(1, 1, 16), (1, 1, 16)]);
        for leaf in &mut v[16..] {
            leaf.qualifier = ShaderQualifier::PerspectiveCentroid;
        }
        let map = pack(&v, 64, 64, false, false, false).unwrap().unwrap();
        assert_eq!(map[16].component, 1);
        assert!(pack(&v, 64, 64, true, false, false).unwrap().is_none());
        assert!(pack(&v, 64, 64, false, true, false).unwrap().is_none());
        // PointCoord can share a row with two smooth scalar arrays,
        // but a third full-height array would require a fifth lane.
        assert!(pack(&v, 64, 64, false, false, true).unwrap().is_some());
        let three = values(&[(1, 1, 16); 3]);
        assert!(pack(&three, 64, 64, false, false, false).unwrap().is_some());
        assert!(pack(&three, 64, 64, false, false, true).unwrap().is_none());
        assert!(pack(&v, 60, 64, false, false, false).unwrap().is_none());
        for leaf in &mut v[16..] {
            leaf.qualifier = ShaderQualifier::Flat;
        }
        assert!(pack(&v, 64, 64, false, false, false).unwrap().is_none());
        assert!(pack(&values(&[(1, 1, 17)]), 64, 64, false, false, false).unwrap().is_none());
    }
}
