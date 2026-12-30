//! A swimming koi. Each vertex names four joints and carries its own
//! weights. The only animated geometry input is the matrix palette.
use super::*;
use std::f32::consts::{PI, TAU};

const JOINTS: usize = 9;
const ROOT: f32 = -0.95;
const LENGTH: f32 = 0.31;
const STRIDE: u32 = 56;
/// Nine column-major skin transforms followed by the orbit and projection.
type Palette = Uniform<{ JOINTS * 16 + 8 }>;

/// Pull back smoothly at either end of the orbit. At a fixed distance the
/// near end of the fish would fill the viewport and crop the tail tips.
fn camera(yaw: f32, aspect: f32, alternate: bool) -> [f32; 8] {
    let (s, c) = yaw.sin_cos();
    let scale = 2.25_f32.min(1.4 * aspect);
    [s, c, 2.91 + 1.42 * s * s, f32::from(alternate), scale / aspect, scale, 0.5, 0.8660254]
}

/// Give the whole head the same influences. Along the spine, cubic B-spline
/// weights interpolate four adjacent segments, repeating the end joints.
fn influences(x: f32) -> ([u8; 4], [f32; 4]) {
    let u = ((x - ROOT) / LENGTH).clamp(0., (JOINTS - 1) as f32);
    let t = u.fract();
    let ids = [-1, 0, 1, 2].map(|i| (u as i32 + i).clamp(0, JOINTS as i32 - 1) as u8);
    let weights = [
        (1. - t).powi(3),
        4. - 6. * t * t + 3. * t * t * t,
        1. + 3. * t + 3. * t * t - 3. * t * t * t,
        t.powi(3),
    ]
    .map(|v| v / 6.);
    (ids, weights)
}

/// Integrate successive local bends from head to tail, then multiply each
/// world transform by its inverse bind translation. Pivot spacing stays
/// fixed even at maximum bend. A zero amplitude gives the identity palette.
fn pose(time: f32, bend: f32) -> [[f32; 16]; JOINTS] {
    let mut x = ROOT;
    let mut z = 0.;
    let mut heading = 0.;
    std::array::from_fn(|i| {
        let k = i as f32;
        let pivot = ROOT + k * LENGTH;
        heading += bend * (0.06 + 0.051 * k) * (time * 3.1 - 0.85 * k + 0.7).sin();
        let (s, c) = heading.sin_cos();
        let matrix = [c, 0., s, 0., 0., 1., 0., 0., -s, 0., c, 0., x - c * pivot, 0., z - s * pivot, 1.];
        x += LENGTH * c;
        z += LENGTH * s;
        matrix
    })
}

/// One shared stream with a local material selector per surface patch.
/// Each patch owns its boundary vertices so fins can meet the body sharply.
#[derive(Default)]
struct Mesh {
    /// Position, normal, UV, material, four joint bytes and four weights.
    vertices: Vec<u8>,
    /// Triangle list, with no restart markers.
    indices: Vec<u16>,
}

impl Mesh {
    /// Sample a rectangular parameter domain. Central differences give the
    /// rest normal even on a curved, swept fin. Both sides receive lighting.
    fn patch(&mut self, cols: u16, rows: u16, material: f32, point: impl Fn(f32, f32) -> [f32; 3]) {
        let first = u16::try_from(self.vertices.len() / STRIDE as usize).expect("koi fits u16");
        for j in 0..=rows {
            for i in 0..=cols {
                let u = f32::from(i) / f32::from(cols);
                let v = f32::from(j) / f32::from(rows);
                let p = point(u, v);
                let diff = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
                // At an eye pole, take the parallel tangent just inside the cap.
                let ring = v.clamp(0.001, 0.999);
                let [a, b, c] = diff(point(u + 0.001, ring), point(u - 0.001, ring));
                let [x, y, z] = diff(point(u, v + 0.001), point(u, v - 0.001));
                let normal = [b * z - c * y, c * x - a * z, a * y - b * x];
                let length = normal.iter().map(|n| n * n).sum::<f32>().sqrt();
                let (ids, weights) = influences(p[0]);
                self.vertices.extend(
                    p.into_iter()
                        .chain(normal.map(|n| n / length.max(1e-12)))
                        .chain([u, v, material])
                        .flat_map(f32::to_le_bytes),
                );
                self.vertices.extend(ids);
                self.vertices.extend(weights.into_iter().flat_map(f32::to_le_bytes));
                if i < cols && j < rows {
                    let a = first + j * (cols + 1) + i;
                    let b = a + cols + 1;
                    self.indices.extend([a, b, a + 1, a + 1, b, b + 1]);
                }
            }
        }
    }

    /// Elliptical body tapering to a narrow tail stock, a split caudal fin,
    /// dorsal and paired fins, and a raised eye on each side of the head.
    fn koi() -> Self {
        let mut m = Self::default();
        m.patch(84, 48, 0., |u, v| {
            let t = u * PI;
            let (s, c) = (TAU * v).sin_cos();
            let r = t.sin() * (0.35 + 0.19 * t.cos()) + 0.009;
            [-0.23 - 1.11 * t.cos(), r * c + 0.024 * t.sin(), r * s * 0.83]
        });
        // A small raised lip around the mouth at the front of the head.
        m.patch(32, 10, 3., |u, v| {
            let (s, c) = (TAU * u).sin_cos();
            let (h, r) = (TAU * v).sin_cos();
            [-1.336 + 0.021 * h, -0.026 + (0.036 + 0.015 * r) * c + 0.021 * s * s, (0.09 + 0.016 * r) * s]
        });
        m.patch(28, 36, 1., |u, v| {
            let side = 2. * v - 1.;
            let spread = side.abs().powf(1.5);
            [0.65 + u * (0.58 + 0.43 * spread), side * (0.062 + u * 0.51), 0.075 * u * (side * 4.).sin()]
        });
        m.patch(12, 28, 1., |u, v| {
            [
                -0.73 + 0.93 * v + u * 0.25,
                0.33 - 0.15 * v + u * (0.27 * (v * PI).sin() + 0.12),
                0.055 * u * (v * 4.).sin(),
            ]
        });
        for side in [-1., 1.] {
            for (base, size) in [(-0.82, 1.), (-0.08, 0.62)] {
                m.patch(16, 24, 1., |u, v| {
                    let edge = u * size * (0.72 + 0.28 * (PI * v).sin());
                    [
                        base + 0.17 * v + edge * (0.29 + 0.44 * v),
                        -0.11 - edge * (0.43 - 0.22 * v),
                        side * (0.2 + edge * (0.59 - 0.25 * v)),
                    ]
                });
            }
            m.patch(24, 16, 2., |u, v| {
                let (s, c) = (u * TAU).sin_cos();
                let (r, h) = (v * PI).sin_cos();
                [-1.127 + 0.071 * r * c, 0.063 + 0.071 * r * s, side * (0.221 + 0.060 * h)]
            });
        }
        m
    }

    /// The geometry owns the static records after setup.
    fn upload(self, d: &mut Encoder<'_>) -> Result<Geometry> {
        let vertices = gpu::buffer(d, GpuBufferUsage::VERTEX, GpuMemory::Device, self.vertices.len(), Some(self.vertices))?;
        let count = self.indices.len() as u32;
        gpu::geometry(d, &vertices, STRIDE, Some(&self.indices), Default::default(), GpuDrawRange { first: 0, count })
    }
}

/// One visit retains the rest mesh, its palette, the underwater background
/// and a shader that can visualize the same weights used for deformation.
pub(crate) struct Skinning {
    /// Animated refracted light behind the model.
    water: Screen,
    /// Immutable bind-pose mesh and indices.
    mesh: Geometry,
    /// Skinning, projection and surface shading.
    pipeline: Pipeline,
    /// Current pose, camera and inspection flag in one upload.
    palette: Palette,
}
impl Skinning {
    /// Compile one shader for all surfaces and both display modes.
    pub(super) fn new(d: &mut Window, surface: &Surface) -> Result<Self> {
        let palette = Palette::new(d, GpuShaderStage::Vertex)?;
        let mut desc = PipelineDesc {
            vertex_buffers: vec![GpuVertexBufferLayout {
                slot: 0,
                stride: STRIDE,
                step: GpuStepMode::Vertex,
            }],
            attributes: vec![
                GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32x3),
                GpuVertexAttribute::stream(1, 0, 12, GpuVertexFormat::Float32x3),
                GpuVertexAttribute::stream(2, 0, 24, GpuVertexFormat::Float32x3),
                GpuVertexAttribute::stream(3, 0, 36, GpuVertexFormat::Uint8x4),
                GpuVertexAttribute::stream(4, 0, 40, GpuVertexFormat::Float32x4),
            ],
            bindings: vec![palette.binding()],
            ..Default::default()
        };
        desc.state.depth.write = true;
        desc.state.depth.compare = GpuCompare::Less;
        let code = include_str!("skinning.sexp").replace("JOINTS", &JOINTS.to_string());
        Ok(Self {
            water: Screen::new(d, surface, WATER, &[], Default::default())?,
            mesh: Mesh::koi().upload(&mut d.encoder().into_result()?)?,
            pipeline: gpu::pipeline(&mut d.encoder().into_result()?, surface.as_com_ref(), &code, desc)?,
            palette,
        })
    }

    /// Keep the simulation separate from the orbit so dragging while paused
    /// rotates the current pose without changing the wave along the spine.
    pub(super) fn prepare(&mut self, d: &mut Window, c: &Controls, stage: Rect) -> Result<()> {
        let aspect = stage.width as f32 / stage.height as f32;
        let mut data = [0.; JOINTS * 16 + 8];
        data[..JOINTS * 16].copy_from_slice(pose(c.time, 1.35 * c.value).as_flattened());
        data[JOINTS * 16..].copy_from_slice(&camera(0.32 + c.angle, aspect, c.alternate));
        self.palette.set(d, data)?;
        self.water.params.set(d, [c.time, 0., 0., aspect])
    }

    /// Draw the entire deformed animal in one indexed draw.
    pub(super) fn draw(&self, d: &mut Device, v: &mut View) -> Result<()> {
        self.water.draw(d, v, &[])?;
        d.bind_pipeline(v.as_com_mut(), self.pipeline.as_com_ref()).into_result()?;
        self.palette.bind(d, v)?;
        d.draw_geometry(v.as_com_mut(), self.mesh.as_com_ref(), 0, 1).into_result()?;
        Ok(())
    }
}

/// Sun shafts, soft ripples and drifting suspended particles.
const WATER: &str = r#"
(fragment fs ((uv vec2 (location 0))) (returns vec4 (location 0))
  (let t (. (. settings params) x))
  (let p (* uv (vec2 (. (. settings params) w) 1.0)))
  (let x (+ (. p x) (* (. p y) 0.38)))
  (let wave (+ (* x 17.0) (* 1.4 (sin (+ (* x 7.0) (* 0.45 t))))))
  (let rays (* (sin wave) (cos (+ (* 2.5 wave) (* 0.4 t)))))
  (let depth (exp (* -3.0 (. p y))))
  (let light (* depth (+ 0.8 (* 0.25 rays))))
  (let dark (vec3 0.012 0.065 0.15))
  (let sea (+ dark (* (vec3 0.03 0.74 0.72) light)))
  (let q (* (+ p (vec2 (* 0.013 t) (* 0.042 t))) 12.0))
  (let seed (fract (* 178.13 (sin (dot (floor q) (vec2 17.1 32.7))))))
  (let s (- (fract q) (+ (vec2 0.17) (* 0.66 (fract (* (vec2 45.3 8.5) seed))))))
  (let dust (* (* seed seed) (exp (* (- (+ 75.0 (* 350.0 seed))) (dot s s)))))
  (return (vec4 (+ sea (* dust (vec3 0.31 0.57 0.52))) 1.0)))"#;

#[cfg(test)]
mod tests {
    use super::*;

    /// Every index addresses a real vertex. All four palette lookups must
    /// be safe even for a zero-weight lane at a joint boundary.
    #[test]
    fn rest_mesh_has_finite_normalized_influences() {
        let mesh = Mesh::koi();
        let (vertices, tail) = mesh.vertices.as_chunks::<{ STRIDE as usize }>();
        assert!(tail.is_empty());
        assert!(mesh.indices.iter().all(|&i| usize::from(i) < vertices.len()));
        let mut covered = [false; JOINTS];
        for row in vertices {
            let values = |data: &[u8]| data.as_chunks::<4>().0.iter().map(|&b| f32::from_le_bytes(b)).collect::<Vec<_>>();
            assert!(values(&row[..36]).iter().all(|v| v.is_finite()));
            let weights = values(&row[40..]);
            assert!((weights.iter().sum::<f32>() - 1.).abs() < 1e-5);
            for (&j, w) in row[36..40].iter().zip(weights) {
                assert!((0.0..=1.).contains(&w));
                covered[j as usize] |= w > 0.;
            }
        }
        assert!(covered.into_iter().all(|v| v));
    }

    /// Inspect the bind pose through a full turn, including both end-on
    /// views. This aspect maximizes both components of the projection.
    #[test]
    fn orbit_keeps_the_bind_pose_in_frame() {
        let mesh = Mesh::koi();
        for i in 0..64 {
            let [s, c, distance, _, sx, sy, pitch, level] = camera(TAU * i as f32 / 64., 2.25 / 1.4, true);
            for row in mesh.vertices.as_chunks::<{ STRIDE as usize }>().0 {
                let [x, y, z] = std::array::from_fn(|i| f32::from_le_bytes(row[4 * i..4 * i + 4].try_into().unwrap()));
                let front = c * z - s * x;
                let depth = distance - level * front - pitch * y;
                assert!(depth > 0.5);
                assert!((sx * (c * x + s * z)).abs() < depth);
                assert!((sy * (level * y - pitch * front)).abs() < depth);
            }
        }
    }

    /// Verify the inverse bind at rest and the shared endpoints of adjacent
    /// segments over the complete motion cycle, including maximum amplitude.
    #[test]
    fn transforms_join_without_stretching_the_chain() {
        for i in 0..32 {
            let t = TAU * i as f32 / (32. * 3.1);
            for m in pose(t, 0.) {
                assert!(m[12].abs() < 1e-5 && m[14].abs() < 1e-5);
                assert_eq!([m[0], m[5], m[10], m[15]], [1.; 4]);
            }
            let p = pose(t, 1.35);
            for (index, pair) in p.windows(2).enumerate() {
                let x = ROOT + LENGTH * (index + 1) as f32;
                for row in 0..3 {
                    let transform = |m: &[f32; 16]| m[row] * x + m[row + 12];
                    assert!((transform(&pair[0]) - transform(&pair[1])).abs() < 1e-5);
                }
            }
        }
    }
}
