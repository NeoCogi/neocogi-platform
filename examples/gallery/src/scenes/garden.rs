//! Orthographic shadow mapping of a low-poly grove. Both passes receive
//! the same geometry and light direction through separate surface groups.
use super::*;
use std::f32::consts::TAU;

const SIZE: Size = Size { width: 512, height: 512 };
const COMMON: &str = r#"
  (struct Light (direction vec4))
  (uniform light Light vertex 0)
  (fn projected ((p vec3)) (returns vec3)
    (let q (+ (. p xz) (* (. (. light direction) xy) (. p y))))
    (return (vec3 (* q (vec2 0.47 -0.47)) (- 0.86 (. p y)))))"#;
const DEPTH: &str = r#"
  (vertex vs ((p vec3 (location 0))) (returns vec4 (builtin position))
    (return (vec4 (projected p) 1.0)))
  (fragment fs () (returns void) (return))"#;
const LIT: &str = r#"
  (texture_shadow shadow_map fragment 0)
  (struct Surface (clip vec4 (builtin position)) (sun vec3 (location 0)) (tint vec3 (location 1)))
  (vertex vs ((p vec3 (location 0)) (color vec4 (location 1))) (returns Surface)
    (let x (* (. p x) (. (. light direction) z)))
    (let y (- (+ -0.15 (* 1.12 (. p y))) (* 0.74 (. p z))))
    (let z (- (- 0.63 (* 0.23 (. p z))) (* 0.21 (. p y))))
    (let q (projected p))
    (let uv (+ (vec2 0.5) (* (. q xy) (vec2 0.5 -0.5))))
    (return (Surface (vec4 x y z 1.0) (vec3 uv (. q z)) (. color rgb))))
  (fragment fs ((sun vec3 (location 0)) (tint vec3 (location 1))) (returns vec4 (location 0))
    (let visible (sample-compare-proj-level shadow_map (vec3 (. sun xy) 1.0) (- (. sun z) 0.012) 0.0))
    (let sunlight (mix (vec3 0.35 0.42 0.57) (vec3 1.0 0.98 0.85) (vec3 visible)))
    (return (vec4 (* tint sunlight) 1.0)))"#;
const RAW: &str = r#"
(texture_depth depths fragment 0)
(fragment fs ((uv vec2 (location 0))) (returns vec4 (location 0))
  (let coords (+ (* (- uv (vec2 0.5)) (* (vec2 (. (. settings params) w) 1.0) 0.73)) (vec2 0.5)))
  (let z (sample-level depths coords 0.0))
  (return (vec4 (vec3 (- 1.0 z)) 1.0)))"#;

/// Cylindrical strips with independent top and bottom radii. The reduced
/// light on alternating sides makes the individual faces legible.
fn ring(data: &mut Vec<u8>, center: [f32; 2], base: [f32; 2], top: [f32; 2], color: [u8; 3]) {
    for i in 0..8 {
        let make = |k: f32, [height, r]: [f32; 2]| {
            let (s, c) = (k * TAU / 8.).sin_cos();
            [center[0] + r * c, height, center[1] + r * s]
        };
        let a = i as f32;
        let b = a + 1.;
        let shade = 0.79 + 0.21 * ((a + 3.) * TAU / 8.).cos();
        for p in [make(a, base), make(b, base), make(b, top), make(b, top), make(a, top), make(a, base)] {
            data.extend(gpu::floats(p));
            data.extend(color.map(|c| (c as f32 * shade) as u8));
            data.push(255);
        }
    }
}
/// A winding stream of alternating tiles, with pine trees along the banks.
fn grove() -> Vec<u8> {
    let mut data = Vec::new();
    for y in 0..24 {
        for x in 0..36 {
            let water = ((x as f32 - 17.5) - 4. * (y as f32 * 0.43).sin()).abs() < 2.1;
            let tint = if water {
                [47, 173, 210, 255]
            } else if (x + y) % 2 == 0 {
                [151, 201, 116, 255]
            } else {
                [143, 192, 110, 255]
            };
            for (a, b) in [(0, 0), (1, 0), (1, 1), (1, 1), (0, 1), (0, 0)] {
                data.extend(gpu::floats([((x + a) as f32 - 18.) * 0.08, 0., ((y + b) as f32 - 12.) * 0.08]));
                data.extend_from_slice(&tint);
            }
        }
    }
    for i in 0..42 {
        let x = -1.27 + 0.42 * (i % 7) as f32 + 0.09 * (i as f32 * 4.3).sin();
        let z = -0.76 + 0.29 * (i / 7) as f32 + 0.11 * (i as f32 * 1.4).cos();
        if (x - 0.32 * ((z / 0.08 + 12.) * 0.43).sin()).abs() < 0.28 {
            continue;
        }
        let h = 0.23 + 0.19 * (i as f32 * 3.46).cos().abs();
        let c = if i % 5 == 0 {
            [255, 134, 64]
        } else if i % 3 == 0 {
            [40, 152, 107]
        } else {
            [27, 109, 96]
        };
        ring(&mut data, [x, z], [0., 0.022], [0.19, 0.022], [117, 69, 48]);
        ring(&mut data, [x, z], [0.11, h * 0.33], [h * 0.83, 0.], c);
        ring(&mut data, [x, z], [h * 0.51, h * 0.28], [h, 0.], c.map(|v| v.saturating_add(18)));
    }
    data
}

/// Static vertex registration and stage-specific shader for one surface.
struct Mesh {
    /// Triangle list with depth testing.
    pipeline: Pipeline,
    /// The two surface domains have separate handles.
    geometry: Geometry,
    /// Sun projection shared by both passes.
    params: Params,
}
impl Mesh {
    /// Assemble the depth-only or shaded pass with its exact inputs.
    fn new(d: &mut Device, g: &Group, data: Vec<u8>, lit: bool) -> Result<Self> {
        let count = (data.len() / 16) as u32;
        let vertices = g.buffer(d, GpuBufferUsage::VERTEX, GpuBufferUpdate::Static, data.len(), Some(data))?;
        let geometry = g.geometry(d, &vertices, 16, None, Default::default(), GpuDrawRange { first: 0, count })?;
        let params = Params::new(d, g, GpuShaderStage::Vertex)?;
        let mut desc = PipelineDesc {
            bindings: vec![params.binding()],
            attributes: vec![gpu::attr(0, 0, 0, 3)],
            vertex_buffers: vec![GpuVertexBufferLayout {
                slot: 0,
                stride: 16,
                step: GpuStepMode::Vertex,
            }],
            ..Default::default()
        };
        desc.state.depth.write = true;
        desc.state.depth.compare = GpuCompare::Less;
        let code = if lit {
            desc.bindings.push(GpuShaderBinding {
                stage: GpuShaderStage::Fragment,
                slot: 0,
                kind: GpuBindingKind::SampledTexture(GpuSampledType {
                    dimension: GpuTextureDimension::D2,
                    sample: GpuSampleType::Shadow,
                }),
            });
            desc.attributes.push(gpu::rgba(1, 0, 12));
            LIT
        } else {
            desc.state.blend = GpuBlendState::no_color();
            DEPTH
        };
        let pipeline = g.pipeline(d, &format!("(module {COMMON} {code})"), desc)?;
        Ok(Self { pipeline, geometry, params })
    }
    /// The light pass has no sampler. The camera pass consumes stored depth.
    fn draw(&self, d: &mut Device, v: &mut View, shadow: Option<(&Texture, &Sampler)>) -> Result<()> {
        d.bind_pipeline(v.as_com_mut(), self.pipeline.as_com_ref()).into_result()?;
        self.params.bind(d, v)?;
        if let Some((map, sampler)) = shadow {
            d.bind_texture(
                v.as_com_mut(),
                GpuShaderStage::Fragment,
                0,
                map.as_com_ref(),
                Default::default(),
                sampler.as_com_ref(),
            )
            .into_result()?;
        }
        d.draw_geometry(v.as_com_mut(), self.geometry.as_com_ref(), 0, 1).into_result()?;
        Ok(())
    }
}

/// A stored light pass can be viewed directly or used for comparison.
pub(crate) struct Garden {
    /// Light camera.
    prepass: Mesh,
    /// Visible grove.
    lit: Mesh,
    /// Direct visualization.
    raw: Screen,
    /// Projected comparison reads with a fixed bias in the shader.
    compare: Sampler,
    /// Nearest raw reads.
    nearest: Sampler,
    /// Snapshot imported into the window's group.
    image: Option<Texture>,
    /// Light-space depth storage.
    target: Target,
}
impl Garden {
    /// Require both raw and comparison sampling on the same depth format.
    pub(super) fn supported(caps: &ComArc<IGpuCapabilitiesAbi>) -> Result<bool> {
        let row = caps.format(GpuTextureFormat::Depth16Unorm, GpuTextureDimension::D2, 1).into_result()?;
        Ok([row.comparison, row.sampled, row.attachment].into_iter().all(|v| v != GpuSupport::Unsupported))
    }
    /// Compile programs once per visit.
    pub(super) fn new(d: &mut Device, g: &Group) -> Result<Self> {
        let target = Target::new(
            d,
            SIZE,
            &[(GpuAttachmentPoint::Depth, GpuTextureFormat::Depth16Unorm)],
            1,
            RenderGroupPermissions {
                clear_depth: true,
                write_depth: true,
                read_depth: true,
                write_resources: true,
                ..RenderGroupPermissions::none()
            },
        )?;
        let data = grove();
        let prepass = Mesh::new(d, &target.group, data.clone(), false)?;
        let lit = Mesh::new(d, g, data, true)?;
        let raw = Screen::new(
            d,
            g,
            RAW,
            &[GpuSampledType {
                dimension: GpuTextureDimension::D2,
                sample: GpuSampleType::Depth,
            }],
            Default::default(),
        )?;
        let compare = g.sampler(
            d,
            GpuSamplerDesc {
                compare: ComOption::Some(GpuCompare::LessEqual),
                ..Default::default()
            },
        )?;
        Ok(Self {
            prepass,
            lit,
            raw,
            compare,
            nearest: g.sampler(d, Default::default())?,
            image: None,
            target,
        })
    }
    /// Store the nearest surface to the sun before recording the window draw.
    pub(super) fn prepare(&mut self, d: &mut Device, g: &Group, c: &Controls, stage: Rect, invocation: u64) -> Result<()> {
        let params = settings(c, stage);
        let (s, k) = (c.angle + c.time * 0.32 + c.value * TAU).sin_cos();
        let light = [k * 0.93, s * 0.93, 1.06 / params[3], 0.];
        self.raw.params.set(d, params)?;
        self.prepass.params.set(d, light)?;
        self.lit.params.set(d, light)?;
        let mut pass = GpuPassInfo::color(SIZE, invocation, 1, [0.; 4]);
        pass.colors.fill(ComOption::None);
        pass.depth = ComOption::Some(GpuDepthOps {
            load: GpuLoad::Clear,
            store: GpuStore::Store,
            clear: 1.,
        });
        self.target.submit(d, pass, |d, v| self.prepass.draw(d, v, None))?;
        self.image = Some(self.target.import(d, g, 0)?);
        Ok(())
    }
    /// Switch between the depth image and the resulting shadows.
    pub(super) fn draw(&self, d: &mut Device, v: &mut View, raw: bool) -> Result<()> {
        let image = self.image.as_ref().ok_or(RENDER_E_STATE)?;
        if raw {
            self.raw.draw(d, v, &[(image, Default::default(), &self.nearest)])
        } else {
            self.lit.draw(d, v, Some((image, &self.compare)))
        }
    }
}
