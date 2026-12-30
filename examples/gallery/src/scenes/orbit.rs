//! A ring of crystalline vanes. Each of the six quads uses a fixed-index
//! restart, also used to close the six outlines in the alternate rendering.
use super::*;
use std::f32::consts::TAU;

const COUNT: u32 = 144;
const STRIDE: u32 = 52;
const SHADER: &str = r#"(module
  (struct Lit (clip vec4 (builtin position)) (color vec3 (location 0)))
  (vertex vs ((p vec3 (location 0)) (shade vec4 (location 1)) (a vec4 (location 2))
              (b vec4 (location 3)) (c vec4 (location 4)) (tint vec4 (location 5))) (returns Lit)
    (let q (vec4 p 1.0))
    (let z (dot c q))
    (return (Lit (vec4 (dot a q) (dot b q) (+ 0.43 (* z 0.26)) (+ 1.0 (* z 0.18)))
                 (+ (* (. shade xyz) (. tint xyz)) (vec3 (* 0.08 (. tint w)))))))
  (fragment fs ((color vec3 (location 0))) (returns vec4 (location 0))
    (return (vec4 color 1.0))))"#;
const SKY: &str = r#"
  (fragment fs ((uv vec2 (location 0))) (returns vec4 (location 0))
    (let q (* (- uv (vec2 0.5)) (vec2 (. (. settings params) w) 1.0)))
    (let r (length q))
    (let line (- 1.0 (smoothstep 0.0005 0.002 (abs (- r 0.448)))))
    (let cell (fract (* q 32.0)))
    (let mark (- 1.0 (smoothstep 0.016 0.045 (length (- cell (vec2 0.5))))))
    (let base (+ (vec3 0.026 0.041 0.09) (* (vec3 0.07 0.17 0.21) (exp (* -4.0 r)))))
    (return (vec4 (+ base (* (vec3 0.14 0.34 0.38) (+ (* line 0.42) (* mark 0.56)))) 1.0)))"#;

/// Pipeline topology and compiled index data change together.
struct Shape {
    /// One of triangle strip or line strip.
    pipeline: Pipeline,
    /// Shared static corners and independently compiled restart indices.
    geometry: Geometry,
}
impl Shape {
    /// Each face owns four corners so its lighting is discontinuous at edges.
    fn new(d: &mut Window, surface: &Surface, vertices: &Buffer, wire: bool) -> Result<Self> {
        let mut desc = PipelineDesc {
            vertex_buffers: vec![
                GpuVertexBufferLayout {
                    slot: 0,
                    stride: 16,
                    step: GpuStepMode::Vertex,
                },
                GpuVertexBufferLayout {
                    slot: 1,
                    stride: STRIDE,
                    step: GpuStepMode::Instance,
                },
            ],
            attributes: vec![
                GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32x3),
                gpu::rgba(1, 0, 12),
                GpuVertexAttribute::stream(2, 1, 0, GpuVertexFormat::Float32x4),
                GpuVertexAttribute::stream(3, 1, 16, GpuVertexFormat::Float32x4),
                GpuVertexAttribute::stream(4, 1, 32, GpuVertexFormat::Float32x4),
                gpu::rgba(5, 1, 48),
            ],
            ..Default::default()
        };
        let topology = if wire {
            GpuPrimitiveTopology::LineStrip
        } else {
            GpuPrimitiveTopology::TriangleStrip
        };
        let primitive = GpuPrimitiveState { topology, restart: true };
        desc.state.primitive = primitive;
        desc.state.depth.write = true;
        desc.state.depth.compare = GpuCompare::Less;
        let mut indices = Vec::new();
        for f in 0..6 {
            if f != 0 {
                indices.push(u16::MAX);
            }
            let face: &[u16] = if wire { &[0, 1, 3, 2, 0] } else { &[0, 1, 2, 3] };
            indices.extend(face.iter().map(|i| i + 4 * f));
        }
        let range = GpuDrawRange { first: 0, count: indices.len() as u32 };
        Ok(Self {
            geometry: gpu::geometry(&mut d.encoder().into_result()?, vertices, 16, Some(&indices), primitive, range)?,
            pipeline: gpu::pipeline(&mut d.encoder().into_result()?, surface.as_com_ref(), SHADER, desc)?,
        })
    }
}

/// One static box with a gradient per face. Bit i of a corner selects
/// which side of dimension i the corner occupies.
fn corners() -> Vec<u8> {
    let mut data = Vec::new();
    for (face, light) in [
        ([0, 1, 2, 3], 240),
        ([4, 5, 6, 7], 96),
        ([0, 4, 2, 6], 137),
        ([1, 5, 3, 7], 190),
        ([0, 1, 4, 5], 112),
        ([2, 3, 6, 7], 250),
    ] {
        for i in face {
            data.extend(gpu::floats([1, 2, 4].map(|bit| if i & bit != 0 { 1. } else { -1. })));
            let shade = if i & 2 != 0 { light } else { light / 2 };
            data.extend_from_slice(&[shade, shade, shade, 255]);
        }
    }
    data
}

/// Indexed box ring and a procedural background.
pub(crate) struct Orbit {
    /// Gradient behind the sculpture.
    sky: Screen,
    /// Two topologies share one set of vertex attributes.
    shapes: [Shape; 2],
    /// Three affine rows and a normalized tint per instance.
    transforms: Buffer,
    /// Latest instance records.
    page: Option<Page>,
}
impl Orbit {
    /// Compile both variants only on scene selection.
    pub(super) fn new(d: &mut Window, surface: &Surface) -> Result<Self> {
        let data = corners();
        let vertices = gpu::buffer(
            &mut d.encoder().into_result()?,
            GpuBufferUsage::VERTEX,
            GpuMemory::Device,
            data.len(),
            Some(data),
        )?;
        Ok(Self {
            sky: Screen::new(d, surface, SKY, &[], Default::default())?,
            shapes: [Shape::new(d, surface, &vertices, false)?, Shape::new(d, surface, &vertices, true)?],
            page: None,
            transforms: gpu::buffer(
                &mut d.encoder().into_result()?,
                GpuBufferUsage::VERTEX,
                GpuMemory::Upload,
                (STRIDE * COUNT) as usize,
                None,
            )?,
        })
    }
    /// Rotate each vane around its tangent, then tilt the complete ring.
    pub(super) fn prepare(&mut self, d: &mut Window, c: &Controls, stage: Rect) -> Result<()> {
        let params = settings(c, stage);
        self.sky.params.set(d, params)?;
        let mut data = Vec::with_capacity((COUNT * STRIDE) as usize);
        let (tilt, cos) = (0.55 + c.angle + 0.3 * (c.time * 0.7).sin()).sin_cos();
        for i in 0..COUNT {
            let phase = TAU * i as f32 / COUNT as f32;
            let (s, k) = (phase + c.time * 0.24).sin_cos();
            let (a, b) = (phase * 3. + c.time + 4. * c.value * (phase * 2.).sin()).sin_cos();
            let radius = 0.69 + 0.08 * (phase * 3. + c.time).cos();
            let z = 0.26 * (phase * 2. + c.time).sin();
            let x = [-s * 0.012, k * b * 0.23, -k * a * 0.053, k * radius];
            let y = [k * 0.012, s * b * 0.23, -s * a * 0.053, s * radius];
            let z = [0., a * 0.23, b * 0.053, z];
            data.extend(gpu::floats(x.map(|v| v / params[3].max(1.))));
            data.extend(gpu::floats((0..4).map(|j| (cos * y[j] - tilt * z[j]) * params[3].min(1.))));
            data.extend(gpu::floats((0..4).map(|j| tilt * y[j] + cos * z[j])));
            let hue = 0.5 + 0.5 * (phase * 2. + 0.4 * c.time).sin();
            data.extend_from_slice(&[(50. + 205. * hue) as u8, (249. - 152. * hue.powi(3)) as u8, (240. - 168. * hue) as u8, 123]);
        }
        self.page = Some(gpu::upload(&mut d.encoder().into_result()?, &mut self.transforms, &data)?);
        Ok(())
    }
    /// Switching between wire and solid requires no per-frame index reads.
    pub(super) fn draw(&self, d: &mut Device, v: &mut View, wire: bool) -> Result<()> {
        self.sky.draw(d, v, &[])?;
        let shape = &self.shapes[usize::from(wire)];
        d.bind_pipeline(v.as_com_mut(), shape.pipeline.as_com_ref()).into_result()?;
        d.bind_instance_buffer(
            v.as_com_mut(),
            1,
            self.page.as_ref().ok_or(RENDER_E_STATE)?.as_com_ref(),
            GpuVertexStreamInfo {
                offset: 0,
                stride: STRIDE,
                element_count: COUNT,
            },
        )
        .into_result()?;
        d.draw_geometry(v.as_com_mut(), shape.geometry.as_com_ref(), 0, COUNT).into_result()?;
        Ok(())
    }
}
