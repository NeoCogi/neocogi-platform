//! Integrate visibility over the upper hemisphere. One instanced draw fills
//! a D16 atlas. Each camera fragment reads the corresponding texel from
//! every direction, so occluders behind the camera still contribute.
use super::*;
mod arcade;
use arcade::{Arcade, STRIDE, TRAVEL};

/// The moving scene fits within a smaller sphere, leaving a gutter for
/// filtered comparisons at the edges of every orthographic projection.
const RADIUS: f32 = 3.35;
const GRID: usize = 8;
const COUNT: usize = GRID * GRID;
const TILE: i32 = 256;
const SIZE: Size = Size {
    width: TILE * GRID as i32,
    height: TILE * GRID as i32,
};
const DEPTH: GpuTextureFormat = GpuTextureFormat::Depth16Unorm;

/// Three vec4 rows per light. The first two project world positions to
/// atlas UVs. The last contains the light direction and depth scale.
type Sky = [[[f32; 4]; 3]; COUNT];

/// The golden angle spreads the samples in azimuth. Uniform spacing in
/// height assigns each direction the same solid angle on the hemisphere.
fn hemisphere() -> Sky {
    let step = std::f32::consts::PI * (3. - 5_f32.sqrt());
    let scale = 0.5 / (RADIUS * GRID as f32);
    std::array::from_fn(|i| {
        let h = (i as f32 + 0.5) / COUNT as f32;
        let r = (1. - h * h).sqrt();
        let (s, c) = (step * i as f32).sin_cos();
        let center = |j: usize| (j as f32 + 0.5) / GRID as f32;
        [
            [-s * scale, 0., c * scale, center(i % GRID)],
            [h * c * scale, -r * scale, h * s * scale, center(i / GRID)],
            [r * c, h, r * s, -0.5 / RADIUS],
        ]
    })
}

/// One immutable table, used by the light vertex shader and camera
/// fragment shader. Slot zero in the vertex stage holds the frame data.
fn sky_binding(stage: GpuShaderStage) -> GpuShaderBinding {
    GpuShaderBinding {
        stage,
        slot: 1,
        kind: GpuBindingKind::Uniform(size_of::<Sky>() as u32),
    }
}

/// The producer and consumer share both the moving-ball transform and
/// projection. Atlas coordinates always have their origin at the top left.
const COMMON: &str = r#"
  (struct Motion (eye vec4) (controls vec4))
  (uniform frame Motion vertex 0)
  (struct Light (u vec4) (v vec4) (sun vec4))
  (struct Sky (lights (array Light COUNT)))
  (uniform sky Sky STAGE 1)
  (fn world ((p vec3) (moving f32)) (returns vec3)
    (return (+ p (vec3 0.0 0.0 (* moving (. (. frame controls) x))))))
  (fn project ((light Light) (p vec3)) (returns vec3)
    (let pt (vec4 p 1.0))
    (return (vec3 (dot (. light u) pt) (dot (. light v) pt)
          (+ 0.5 (* (. (. light sun) w) (dot (. (. light sun) xyz) p))))))
"#;
const SHADOWS: &str = r#"
  (vertex vs ((p vec3 (location 0)) (paint vec4 (location 1)) (i u32 (builtin instance_index)))
             (returns vec4 (builtin position))
    (let q (project (index (. sky lights) i) (world p (. paint w))))
    (return (vec4 (+ (* (. q xy) (vec2 2.0 -2.0)) (vec2 -1.0 1.0)) (. q z) 1.0)))
  (fragment fs () (returns void) (return))
"#;
const STUDIO: &str = r#"
  (fragment fs ((uv vec2 (location 0))) (returns vec4 (location 0))
    (let p (* (- uv (vec2 0.47 0.48)) (vec2 (. (. settings params) w) 1.0)))
    (let glow (exp (* -2.6 (dot p p))))
    (return (vec4 (mix (vec3 0.044 0.089 0.16) (vec3 0.34 0.57 0.65) (vec3 glow)) 1.0)))
"#;

/// Build either the depth-only instanced pipeline or the final window
/// pipeline. Only the window draw fetches normals and the comparison map.
fn pipeline(d: &mut Window, surface: &Surface, frame: &Uniform<8>, camera: bool) -> Result<Pipeline> {
    let mut desc = PipelineDesc {
        bindings: vec![frame.binding()],
        attributes: vec![GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32x3), gpu::rgba(1, 0, 12)],
        vertex_buffers: vec![GpuVertexBufferLayout {
            slot: 0,
            stride: STRIDE,
            step: GpuStepMode::Vertex,
        }],
        ..Default::default()
    };
    desc.state.depth.write = true;
    desc.state.depth.compare = GpuCompare::Less;
    let (stage, code) = if camera {
        desc.attributes.push(GpuVertexAttribute::stream(2, 0, 16, GpuVertexFormat::Float32x3));
        desc.bindings.push(sky_binding(GpuShaderStage::Fragment));
        desc.bindings.push(GpuShaderBinding {
            stage: GpuShaderStage::Fragment,
            slot: 0,
            kind: GpuBindingKind::SampledTexture(GpuSampledType {
                dimension: GpuTextureDimension::D2,
                sample: GpuSampleType::Shadow,
            }),
        });
        ("fragment", include_str!("occlusion.sexp"))
    } else {
        desc.bindings.push(sky_binding(GpuShaderStage::Vertex));
        desc.state.blend = GpuBlendState::no_color();
        // Cover the depth slope across the linear comparison footprint.
        desc.state.depth.bias = ComOption::Some(GpuDepthBias { factor: 1.55, units: 2. });
        ("vertex", SHADOWS)
    };
    let source = format!("(module {COMMON} {code})").replace("STAGE", stage).replace("COUNT", &COUNT.to_string());
    gpu::pipeline(&mut d.encoder().into_result()?, surface.as_com_ref(), &source, desc)
}

/// All resources belong to one visit. Only the small frame block changes
/// on the CPU. Every attempt records its own depth producer before use.
pub(crate) struct Occlusion {
    /// The same solid surfaces occlude and receive light.
    geometry: Geometry,
    /// Sealed, immutable projection table shared across both stages.
    sky: Page,
    /// Camera, ball displacement, strength and inspection mode.
    frame: Uniform<8>,
    /// View-independent backdrop behind the model.
    studio: Screen,
    /// All light views rendered in one pass.
    shadows: Pipeline,
    /// Cosine-weighted comparison and surface lighting.
    camera: Pipeline,
    /// Hardware depth comparisons with linear filtering.
    compare: Sampler,
    /// Single-sample depth storage, shared by all tiles.
    atlas: Target,
    /// Batch-local producer, replaced on every prepare including a retry.
    producer: u32,
}
impl Occlusion {
    /// Require the actual atlas extent and comparison sampling on D16.
    pub(super) fn supported(caps: &ComArc<IGpuCapabilitiesAbi>) -> Result<bool> {
        let plane = Target::plane(SIZE, DEPTH, 1);
        let row = caps.format(DEPTH, GpuTextureDimension::D2, 1).into_result()?;
        Ok([
            row.comparison,
            row.attachment,
            row.sampled,
            caps.texture_support(plane.texture, 1).into_result()?,
            caps.feature(GpuFeature::DepthBias).into_result()?,
        ]
        .into_iter()
        .all(|v| v != GpuSupport::Unsupported))
    }
    /// Upload the model and light table once. Their registered pages
    /// outlive the temporary buffer owners.
    pub(super) fn new(d: &mut Window, surface: &Surface) -> Result<Self> {
        let atlas = Target::new(d, SIZE, &[(GpuAttachmentPoint::Depth, DEPTH)], 1)?;
        let frame = Uniform::new(d, GpuShaderStage::Vertex)?;
        let (geometry, sky, compare) = {
            let mut enc = d.encoder().into_result()?;
            let data = Arcade::build().vertices;
            let count = data.len() as u32 / STRIDE;
            let mesh = gpu::buffer(&mut enc, GpuBufferUsage::VERTEX, GpuMemory::Device, data.len(), Some(data))?;
            let geometry = gpu::geometry(&mut enc, &mesh, STRIDE, None, Default::default(), GpuDrawRange { first: 0, count })?;
            let bytes = gpu::floats(hemisphere().into_iter().flatten().flatten());
            let table = gpu::buffer(&mut enc, GpuBufferUsage::UNIFORM, GpuMemory::Device, bytes.len(), Some(bytes))?;
            let sky = enc.current_buffer_page(table.as_com_ref()).into_result()?;
            let compare = gpu::sampler(
                &mut enc,
                GpuSamplerDesc {
                    min_filter: GpuFilter::Linear,
                    mag_filter: GpuFilter::Linear,
                    compare: ComOption::Some(GpuCompare::LessEqual),
                    ..Default::default()
                },
            )?;
            (geometry, sky, compare)
        };
        Ok(Self {
            geometry,
            sky,
            compare,
            studio: Screen::new(d, surface, STUDIO, &[], Default::default())?,
            shadows: pipeline(d, &atlas.surface, &frame, false)?,
            camera: pipeline(d, surface, &frame, true)?,
            frame,
            atlas,
            producer: 0,
        })
    }

    /// Orbit independently from the simulation. Record all shadow maps
    /// with the same sphere position that the camera will see.
    pub(super) fn prepare(&mut self, d: &mut Window, c: &Controls, stage: Rect, invocation: u64, batch: &mut Batch) -> Result<()> {
        let aspect = stage.width as f32 / stage.height as f32;
        // Fit even the near corner of the base when it faces the camera.
        let scale = 3.04_f32.min(2.32 * aspect);
        let (s, k) = (0.42 + c.angle + 0.16 * c.time).sin_cos();
        self.frame.set(
            d,
            [
                s,
                k,
                scale / aspect,
                scale,
                TRAVEL * (c.time * 1.1).sin(),
                2.25 * c.value,
                f32::from(c.alternate),
                0.,
            ],
        )?;
        self.studio.params.set(d, [0., 0., 0., aspect])?;
        let mut pass = GpuPassInfo::color(SIZE, invocation, 1, [0.; 4]);
        pass.colors.fill(ComOption::None);
        pass.depth = ComOption::Some(GpuDepthOps {
            load: GpuLoad::Clear,
            store: GpuStore::Store,
            clear: 1.,
        });
        let (geometry, sky, frame, shadows) = (&self.geometry, &self.sky, &self.frame, &self.shadows);
        self.producer = self.atlas.add(d, batch, pass, |d, v| {
            d.bind_pipeline(v.as_com_mut(), shadows.as_com_ref()).into_result()?;
            frame.bind(d, v)?;
            bind_sky(d, v, sky, GpuShaderStage::Vertex)?;
            d.draw_geometry(v.as_com_mut(), geometry.as_com_ref(), 0, COUNT as u32).into_result()?;
            Ok(())
        })?;
        Ok(())
    }

    /// Sample the preceding output in this same ordered batch.
    pub(super) fn draw(&self, d: &mut Device, v: &mut View) -> Result<()> {
        self.studio.draw(d, v, &[])?;
        d.bind_pipeline(v.as_com_mut(), self.camera.as_com_ref()).into_result()?;
        self.frame.bind(d, v)?;
        bind_sky(d, v, &self.sky, GpuShaderStage::Fragment)?;
        self.atlas.output(self.producer, 0).bind(d, v, GpuShaderStage::Fragment, 0, &self.compare)?;
        d.draw_geometry(v.as_com_mut(), self.geometry.as_com_ref(), 0, 1).into_result()?;
        Ok(())
    }
}

/// The vertex and fragment bindings read exactly the same projection table.
fn bind_sky(d: &mut Device, v: &mut View, sky: &Page, stage: GpuShaderStage) -> Result<()> {
    d.bind_uniform_buffer(
        v.as_com_mut(),
        stage,
        1,
        sky.as_com_ref(),
        GpuBufferRange {
            offset: 0,
            byte_len: size_of::<Sky>() as u64,
        },
    )
    .into_result()?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    /// Verify all instance projections, including unit direction, equal
    /// area strata, perpendicular axes and exact centers of distinct tiles.
    #[test]
    fn upper_hemisphere_projects_to_disjoint_tiles() {
        let scale = 0.5 / (GRID as f32 * RADIUS);
        for (i, [u, v, sun]) in hemisphere().into_iter().enumerate() {
            let dot = |a: [f32; 4], b: [f32; 4]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
            assert_eq!(u[3], ((i % GRID) as f32 + 0.5) / GRID as f32);
            assert_eq!(v[3], ((i / GRID) as f32 + 0.5) / GRID as f32);
            assert_eq!(sun[1], (i as f32 + 0.5) / COUNT as f32);
            assert_eq!(sun[3], -0.5 / RADIUS);
            assert!((dot(sun, sun) - 1.).abs() < 1e-6);
            for axis in [u, v] {
                assert!((dot(axis, axis) - scale * scale).abs() < 1e-7);
                assert!(dot(axis, sun).abs() < 1e-6);
            }
            assert!(dot(u, v).abs() < 1e-6);
        }
    }

    /// Bounding all triangle vertices at both travel endpoints bounds
    /// every interpolated position. Leave room for bilinear comparison.
    #[test]
    fn moving_arcade_leaves_a_filter_gutter_in_every_projection() {
        let m = Arcade::build();
        let (vertices, extra) = m.vertices.as_chunks::<{ STRIDE as usize }>();
        assert!(extra.is_empty() && !vertices.is_empty() && vertices.len().is_multiple_of(3));
        let mut moving = 0;
        for row in vertices {
            let floats = |bytes: &[u8]| -> [f32; 3] { std::array::from_fn(|i| f32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap())) };
            let [x, y, z] = floats(&row[..12]);
            let normal = floats(&row[16..]);
            assert!((normal.iter().map(|a| a * a).sum::<f32>() - 1.).abs() < 1e-5);
            assert!(matches!(row[15], 0 | 255));
            moving += usize::from(row[15] == 255);
            let reach = z.abs() + TRAVEL * f32::from(row[15]) / 255.;
            assert!(x.hypot(y).hypot(reach) < RADIUS * (1. - 2. / TILE as f32));
        }
        assert!(moving > 0 && moving < vertices.len());
    }
}
