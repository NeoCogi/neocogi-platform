//! A miniature arcade. The light and camera passes share a triangle list.
//! Its color alpha selects translation along the path through the left arch.
use std::f32::consts::{PI, TAU};

/// Position, four normalized bytes (RGB and motion mask), then normal.
pub(super) const STRIDE: u32 = 28;
/// Maximum displacement of the amber sphere in either direction.
pub(super) const TRAVEL: f32 = 1.02;
const STONE: [u8; 4] = [253, 230, 190, 0];
const EDGE: [u8; 4] = [255, 247, 218, 0];
const CLAY: [u8; 4] = [228, 105, 67, 0];
const GLAZE: [u8; 4] = [61, 172, 167, 0];
const FLOOR: f32 = -0.82;

/// Static interleaved triangles. Flat faces duplicate the boundary normals.
#[derive(Default)]
pub(super) struct Arcade {
    /// The camera and instanced shadow pass use exactly these bytes.
    pub(super) vertices: Vec<u8>,
}
impl Arcade {
    /// Keep the four-byte motion tag in the same stream as the surface.
    fn vertex(&mut self, p: [f32; 3], n: [f32; 3], color: [u8; 4]) {
        self.vertices.extend(p.into_iter().flat_map(f32::to_le_bytes));
        self.vertices.extend(color);
        self.vertices.extend(n.into_iter().flat_map(f32::to_le_bytes));
    }

    /// Extrude a counterclockwise quadrilateral along Z. This produces
    /// closed volumes with consistent outward normals even inside an arch.
    fn prism(&mut self, corners: [[f32; 2]; 4], back: f32, front: f32, color: [u8; 4]) {
        let mut face = |points: [[f32; 3]; 4], normal| {
            for i in [0, 1, 2, 2, 3, 0] {
                self.vertex(points[i], normal, color);
            }
        };
        let near = corners.map(|[x, y]| [x, y, front]);
        let far = corners.map(|[x, y]| [x, y, back]);
        face(near, [0., 0., 1.]);
        face([far[3], far[2], far[1], far[0]], [0., 0., -1.]);
        for i in 0..4 {
            let j = (i + 1) % 4;
            let dx = near[j][0] - near[i][0];
            let dy = near[j][1] - near[i][1];
            let len = dx.hypot(dy);
            face([near[i], far[i], far[j], near[j]], [dy / len, -dx / len, 0.]);
        }
    }
    /// A rectangular block centered in plan, with absolute bottom and top.
    fn block(&mut self, [x, z]: [f32; 2], [w, d]: [f32; 2], [lo, hi]: [f32; 2], color: [u8; 4]) {
        let (a, b) = (x - w * 0.5, x + w * 0.5);
        self.prism([[a, lo], [b, lo], [b, hi], [a, hi]], z - d * 0.5, z + d * 0.5, color);
    }

    /// Set a smooth ball down on a horizontal surface. Duplicate the seam
    /// and omit the zero-area triangle at each pole.
    fn ball(&mut self, [x, y, z]: [f32; 3], radius: f32, color: [u8; 4]) {
        const ROWS: i32 = 18;
        const COLS: i32 = 32;
        let mut point = |i: i32, j: i32| {
            let (s, c) = (TAU * (i % COLS) as f32 / COLS as f32).sin_cos();
            let (r, h) = (PI * j as f32 / ROWS as f32).sin_cos();
            let n = [c * r, h, s * r];
            self.vertex([x + radius * n[0], y + radius * (1. + h), z + radius * n[2]], n, color);
        };
        for j in 0..ROWS {
            for i in 0..COLS {
                if j > 0 {
                    point(i, j);
                    point(i + 1, j);
                    point(i, j + 1);
                }
                if j + 1 < ROWS {
                    point(i + 1, j);
                    point(i + 1, j + 1);
                    point(i, j + 1);
                }
            }
        }
    }

    /// Alternating voussoirs meet on radial planes. Raised keystones
    /// and a glazed inner rim catch occlusion in the recesses.
    fn arch(&mut self, x: f32) {
        for j in 0..17 {
            let start = PI * j as f32 / 17.;
            let end = PI * (j + 1) as f32 / 17.;
            let at = |a: f32, r: f32| [x + r * a.cos(), 0.29 + r * a.sin()];
            let (inner, outer, offset, color) = match j {
                8 => (0.68, 1.1, 0.055, CLAY),
                2 | 5 | 11 | 14 => (0.77, 1.01, 0.018, [244, 151, 93, 0]),
                _ if j % 2 == 0 => (0.77, 1.01, 0., EDGE),
                _ => (0.77, 1.01, 0., STONE),
            };
            if j != 8 {
                self.prism([at(start, 0.72), at(start, inner), at(end, inner), at(end, 0.72)], -1.04, -0.32, GLAZE);
            }
            self.prism(
                [at(start, inner), at(start, outer), at(end, outer), at(end, inner)],
                -1.02 - offset,
                -0.34 + offset,
                color,
            );
        }
    }

    /// The amber ball fits between the left piers throughout its travel.
    /// A second sphere rests above the stairs inside the right arch.
    pub(super) fn build() -> Self {
        let mut m = Self::default();
        m.block([0., 0.], [4.94, 3.02], [-1.21, -1.05], GLAZE);
        m.block([0., 0.], [4.86, 2.94], [-1.05, -1.01], CLAY);
        m.block([0., 0.], [5., 3.08], [-1.01, FLOOR], EDGE);
        for x in [-2.04, 0., 2.04] {
            let center = [x, -0.68];
            let w = if x == 0. { 0.58 } else { 0.42 };
            m.block(center, [w + 0.16, 0.86], [FLOOR, -0.68], STONE);
            m.block(center, [w + 0.08, 0.78], [-0.68, -0.61], CLAY);
            m.block(center, [w, 0.68], [-0.61, 0.13], STONE);
            m.block(center, [w + 0.09, 0.76], [0.13, 0.18], CLAY);
            m.block(center, [w + 0.16, 0.86], [0.18, 0.29], EDGE);
        }
        m.arch(-1.02);
        m.arch(1.02);
        for i in 0..7 {
            let front = 1.4 - i as f32 * 0.27;
            let back = if i == 6 { -1.32 } else { front - 0.27 };
            m.block(
                [1.02, (front + back) * 0.5],
                [1.25, front - back],
                [FLOOR, FLOOR + 0.14 * (i + 1) as f32],
                STONE,
            );
        }
        m.ball([-1.02, FLOOR, 0.1], 0.53, [255, 155, 35, 255]);
        m.ball([1.02, 0.16, -0.72], 0.4, GLAZE);
        m.ball([-0.08, FLOOR, 0.94], 0.28, CLAY);
        m.ball([-1.94, FLOOR, 0.78], 0.19, GLAZE);
        m
    }
}
