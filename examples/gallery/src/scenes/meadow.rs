//! Meadow compares the same windblown cutouts at one instant. Inspired by
//! NVIDIA's Antialiasing with Transparency. All art is generated here.
use super::*;

/// Pixel grid shared by both sides of the divider.
const SIZE: Size = Size { width: 640, height: 400 };
/// Doubling both dimensions gives four independent tests per displayed pixel.
const HIGH: Size = Size {
    width: 2 * SIZE.width,
    height: 2 * SIZE.height,
};
const COLOR: GpuAttachmentPoint = GpuAttachmentPoint::Color(0);
const RGBA: GpuTextureFormat = GpuTextureFormat::Rgba8Unorm;
const DEPTH: GpuTextureFormat = GpuTextureFormat::Depth16Unorm;
const TUFTS: u32 = 280;
const MASK_SIZE: usize = 192;

/// Distant ridges silhouetted against a low sun and a moving band of haze.
const HILLS: &str = r#"
(fn ridge ((x f32)) (returns f32)
  (let main (+ (* 0.054 (sin (* x 11.0))) (* 0.021 (cos (* x 27.0)))))
  (let detail (+ (* 0.009 (cos (* x 67.0))) (* 0.005 (sin (* x 145.0)))))
  (return (+ main (+ detail (* 0.002 (sin (* x 390.0)))))))
(fragment fs ((uv vec2 (location 0))) (returns vec4 (location 0))
  (let x (. uv x))
  (let y (. uv y))
  (let t (. (. settings params) x))
  (let p (* (- uv (vec2 0.645 0.315)) (vec2 1.6 1.0)))
  (let r (length p))
  (let gradient (smoothstep 0.12 0.42 y))
  (let blue (mix (vec3 0.105 0.34 0.54) (vec3 0.54 0.8 0.87) (vec3 (smoothstep 0.04 0.28 y))))
  (let sky (mix blue (vec3 1.0 0.625 0.42) (vec3 gradient)))
  (let wisp (+ y (* 0.36 (ridge (+ (* x 0.84) (* t 0.01))))))
  (let cloud (* 0.13 (smoothstep 0.13 0.86 (+ (* 0.56 (sin (* 86.0 wisp))) (* 0.45 (cos (+ (* x 27.0) (* 22.0 wisp))))))))
  (let halo (* (vec3 1.0 0.58 0.19) (exp (* -9.0 r))))
  (let light (+ sky (+ halo (* cloud (vec3 1.0 0.77 0.54)))))
  (let sun (mix (vec3 1.0 1.0 0.85) light (vec3 (smoothstep 0.075 0.078 r))))
  (let far (+ 0.381 (ridge (+ x 0.4))))
  (let near (+ 0.465 (ridge (+ (* x 1.37) 1.8))))
  (let mist (+ (vec3 0.33 0.37 0.54) (* (vec3 0.62 0.35 0.11) (exp (* -6.0 r)))))
  (let hill (mix sun mist (vec3 (smoothstep far (+ far 0.005) y))))
  (let firs (- near (* 0.018 (fract (* 41.0 (sin (* 171.0 x)))))))
  (let land (mix hill (vec3 0.09 0.265 0.32) (vec3 (smoothstep firs (+ firs 0.004) y))))
  (return (vec4 (mix land (vec3 0.6 0.68 0.29) (vec3 (smoothstep 0.49 0.625 y))) 1.0)))"#;

/// Both terrain and roots use the same world height. The camera looks along
/// +Z, with a 0.2 near plane and homogeneous W equal to camera-space depth.
/// Its lateral travel gives the foreground and hills different parallax.
const WORLD: &str = r#"
  (struct Wind (params vec4))
  (uniform wind Wind vertex 0)
  (fn corner ((i u32)) (returns vec2)
    (let corners ((array vec2 6) (vec2 0.0 0.0) (vec2 1.0 0.0) (vec2 1.0 1.0)
                                (vec2 0.0 0.0) (vec2 1.0 1.0) (vec2 0.0 1.0)))
    (return (index corners i)))
  (fn hill ((x f32) (z f32)) (returns f32)
    (let a (* 0.16 (sin (- (* x 1.18) (* z 0.55)))))
    (let b (* 0.11 (sin (+ (* x 0.61) (* z 1.36)))))
    (return (+ a b)))
  (fn project ((p vec3)) (returns vec4)
    (let camera (. (. wind params) zw))
    (let xy (- (. p xy) camera))
    (let z (. p z))
    (return (vec4 (* 1.25 (. xy x)) (+ (* 2.0 (. xy y)) (* z 0.04)) (- z 0.2) z)))"#;

/// A grid of quarter-unit patches extending to the far end of the meadow.
const GROUND: &str = r#"
  (struct Ground (clip vec4 (builtin position)) (tint vec3 (location 0)))
  (vertex vs ((i u32 (builtin vertex_index)) (id u32 (builtin instance_index))) (returns Ground)
    (let row (/ (f32 id) 128.0))
    (let grid (+ (vec2 (* 128.0 (fract row)) (floor row)) (corner i)))
    (let x (- (* 0.25 (. grid x)) 16.0))
    (let z (+ 0.5 (* 0.25 (. grid y))))
    (let y (hill x z))
    (let lit (+ 0.42 (* 1.5 y)))
    (let green (mix (vec3 0.055 0.145 0.13) (vec3 0.46 0.58 0.18) (vec3 lit)))
    (let fog (smoothstep 4.0 16.0 z))
    (return (Ground (project (vec3 x y z)) (mix green (vec3 0.64 0.66 0.35) (vec3 fog)))))
  (fragment fs ((tint vec3 (location 0))) (returns vec4 (location 0))
    (return (vec4 tint 1.0)))"#;

/// Each tuft consists of two crossing vertical cards. Sort their centers
/// far to near for alpha blending. Intersections intentionally expose the
/// limits of center sorting compared to per-sample depth writes.
const GRASS: &str = r#"
  (texture blades fragment 0)
  (struct Card (clip vec4 (builtin position)) (uv vec2 (location 0)) (tint vec3 (location 1)))
  (vertex vs ((i u32 (builtin vertex_index)) (id u32 (builtin instance_index))) (returns Card)
    (let q (corner i))
    (let args (. wind params))
    (let pair (* 0.5 (f32 id)))
    (let n (floor pair))
    (let seed (fract (* n 0.41421356)))
    (let distance (- 1.0 (* n (. args y))))
    (let z (+ 1.22 (* 13.6 (* distance distance))))
    (let x (* (- (fract (* n 0.618034)) 0.5) (+ 3.2 (* 1.74 z))))
    (let h (+ 0.58 (* 0.56 seed)))
    (let a (+ (* 3.141593 (fract pair)) (* 2.4 n)))
    (let offset (* (- (. q x) 0.5) (* h 0.88)))
    (let sway (sin (+ (* 1.75 (. args x)) (+ (* x 1.65) (* z 1.35)))))
    (let lean (* (+ 0.065 (* 0.135 sway)) (. q y)))
    (let px (+ x (+ (* offset (cos a)) (* h lean))))
    (let pz (+ z (* offset (sin a))))
    (let py (+ (- (hill x z) 0.085) (* h (. q y))))
    (let warm (exp (* -4.0 (abs (- (/ x z) 0.26)))))
    (let tint (mix (vec3 0.53 0.88 0.95) (vec3 1.4 1.1 0.76) (vec3 warm)))
    (let gain (* (+ 0.62 (* 0.4 distance)) (+ 0.71 (* seed 0.59))))
    (return (Card (project (vec3 px py pz)) q (* tint gain))))
  (fragment fs ((uv vec2 (location 0)) (tint vec3 (location 1))) (returns vec4 (location 0))
    (let pixel (sample-level blades uv 0.0))
"#;

/// Select one whole base pixel before zooming. At a 2x source extent the
/// same normalized center lies exactly between four texels, so one linear
/// sample computes the 2x2 box average. A resolved or 1x source hits one texel.
const COMPARE: &str = r#"
(texture left_image fragment 0)
(texture right_image fragment 1)
(fragment fs ((uv vec2 (location 0))) (returns vec4 (location 0))
  (let args (. settings params))
  (let span (. args xy))
  (let focus (vec2 0.5 0.585))
  (let p (+ (* uv span) (* focus (- (vec2 1.0) span))))
  (let size (vec2 (dimensions left_image)))
  (let center (/ (+ (floor (* p size)) (vec2 0.5)) size))
  (let left (. (sample-level left_image center 0.0) rgb))
  (let right (. (sample-level right_image center 0.0) rgb))
  (return (vec4 (mix left right (vec3 (step (. args z) (. uv x)))) 1.0)))"#;

/// A clump has long, bending blades and three arching ears of seed. Each
/// scanline stores fractional coverage at both edges, including fine tips.
/// The transparent border carries the nearby blade color for linear filtering.
fn tuft() -> Vec<u8> {
    const N: usize = MASK_SIZE;
    let mut pixels = vec![0; N * N * 4];
    for i in 0..29 {
        let seed = |step: f32| (i as f32 * step + 0.14).fract();
        let reed = i % 10 == 0;
        let root = 0.28 + 0.44 * seed(0.317);
        let tip = 0.06 + 0.88 * seed(0.618);
        let height = if reed { 0.79 + 0.2 * seed(0.43) } else { 0.28 + 0.5 * seed(0.754) };
        let bend = 0.13 * (seed(0.521) - 0.5);
        for (row, line) in pixels.as_chunks_mut::<{ N * 4 }>().0.iter_mut().enumerate() {
            let t = (row as f32 + 0.5) / (height * N as f32);
            if t > 1. {
                break;
            }
            let x = (root + (tip - root) * t * t + bend * t * (1. - t)) * N as f32;
            let head = reed && t > 0.8;
            let radius = if head {
                (2.4 + 1.1 * (t * 195.).sin()) * (15.7 * (t - 0.8)).sin()
            } else if reed {
                0.72
            } else {
                (1.3 + 3.1 * seed(0.44)) * (1. - t * t)
            };
            let start = (x - radius - 2.) as usize;
            let end = (x + radius + 2.).ceil() as usize;
            for col in start..end.min(N) {
                let dx = col as f32 + 0.5 - x;
                let a = ((radius + 0.5 - dx.abs()).clamp(0., 1.) * 255.) as u8;
                let p = &mut line[col * 4..][..4];
                if a < p[3] {
                    continue;
                }
                let light = (0.38 + 0.62 * t) * (0.66 + seed(0.23) * 0.42) * if dx < 0. { 1. } else { 0.82 };
                let rgb = if head {
                    [255., 201., 93.]
                } else {
                    [38. + 175. * t, 116. + 125. * t, 78. + 12. * t]
                };
                p[..3].copy_from_slice(&rgb.map(|v| (v * light) as u8));
                p[3] = a;
            }
        }
    }
    pixels
}

/// An opaque background and depth-writing hillside for a specific sample count.
struct Landscape {
    /// The sky is always behind the terrain.
    sky: Screen,
    /// Depth occludes the bases of the grass cards in all four modes.
    ground: Pipeline,
}
impl Landscape {
    /// The 1x pipelines also serve the double-resolution pass.
    fn new(d: &mut Window, target: &Target, wind: &Params) -> Result<Self> {
        let mut desc = PipelineDesc {
            bindings: vec![wind.binding()],
            ..Default::default()
        };
        desc.state.depth.compare = GpuCompare::Less;
        desc.state.depth.write = true;
        Ok(Self {
            sky: Screen::new(d, &target.surface, HILLS, &[], Default::default())?,
            ground: gpu::pipeline(
                &mut d.encoder().into_result()?,
                target.surface.as_com_ref(),
                &format!("(module {WORLD} {GROUND})"),
                desc,
            )?,
        })
    }
}

/// The supersampled image uses the same cutout pipeline on a larger grid.
enum Treatment {
    /// All or nothing at each fragment center.
    Cutout,
    /// Blend back to front against opaque terrain without writing depth.
    Blend,
    /// Write color and depth only to samples selected by alpha.
    Coverage,
}

/// Keep the vertex and texture calculations identical. Only the cutout
/// discards fragments. The other pipelines need continuous alpha.
fn foliage(d: &mut Window, target: &Target, wind: &Params, treatment: Treatment) -> Result<Pipeline> {
    let mut state = GpuPipelineInfo::default();
    state.depth.compare = GpuCompare::Less;
    state.depth.write = !matches!(treatment, Treatment::Blend);
    let test = match treatment {
        Treatment::Cutout => "(if (< (. pixel w) 0.5) (then (discard)))",
        Treatment::Blend => {
            state.blend = GpuBlendState::equations(
                GpuBlendEquation::Add {
                    src: GpuBlendFactor::SrcAlpha,
                    dst: GpuBlendFactor::OneMinusSrcAlpha,
                },
                GpuBlendEquation::Add {
                    src: GpuBlendFactor::Zero,
                    dst: GpuBlendFactor::One,
                },
            );
            ""
        }
        Treatment::Coverage => {
            state.multisample.alpha_to_coverage = true;
            ""
        }
    };
    let shader = format!("(module {WORLD} {GRASS} {test} (return (vec4 (* (. pixel rgb) tint) (. pixel w)))))");
    let desc = PipelineDesc {
        bindings: vec![
            wind.binding(),
            GpuShaderBinding {
                stage: GpuShaderStage::Fragment,
                slot: 0,
                kind: GpuBindingKind::SampledTexture(GpuSampledType::FLOAT_2D),
            },
        ],
        state,
        ..Default::default()
    };
    gpu::pipeline(&mut d.encoder().into_result()?, target.surface.as_com_ref(), &shader, desc)
}

/// Two aligned versions of one view, produced and compared inside one batch.
pub(crate) struct Meadow {
    /// Single-sample landscape shared by the base and high-resolution passes.
    landscape: Landscape,
    /// The same terrain with four raster samples per pixel.
    landscape_ms: Landscape,
    /// Instance animation shared by every card draw.
    wind: Params,
    /// Grass and seed heads on a transparent field.
    blades: Texture,
    /// Bilinear filtering provides fractional alpha and the final box filter.
    linear: Sampler,
    /// Discard below half alpha, at either resolution.
    cutout: Pipeline,
    /// Straight source alpha over the opaque landscape.
    blend: Pipeline,
    /// Convert alpha into a hardware coverage mask before resolve.
    coverage: Pipeline,
    /// Left side at the reference pixel grid.
    base: Target,
    /// Four coverage samples, resolved before sampling.
    ms: Target,
    /// Single-sample destination for the exact-size resolve.
    resolved: Target,
    /// Two independent cutout evaluations per axis.
    high: Target,
    /// Present both halves from the same base pixel centers.
    compare: Screen,
    /// Current batch operation indices for the left and right images.
    outputs: [u32; 2],
}

impl Meadow {
    /// The comparison is meaningful only if both sides can run as labeled.
    pub(super) fn supported(caps: &ComArc<IGpuCapabilitiesAbi>) -> Result<bool> {
        // Check the actual extents and combined usage, including the depth
        // planes that single-sample Gallery targets allocate as sampleable.
        for (size, samples) in [(SIZE, 1), (SIZE, 4), (HIGH, 1)] {
            for format in [RGBA, DEPTH] {
                let desc = Target::plane(size, format, samples);
                if caps.texture_support(desc.texture, samples).into_result()? == GpuSupport::Unsupported {
                    return Ok(false);
                }
            }
        }
        let row = caps.format(RGBA, GpuTextureDimension::D2, 1).into_result()?;
        let ms = caps.format(RGBA, GpuTextureDimension::D2, 4).into_result()?;
        Ok([
            caps.feature(GpuFeature::AlphaToCoverage).into_result()?,
            caps.feature(GpuFeature::Resolve).into_result()?,
            row.blend,
            row.sampled,
            row.linear_filter,
            row.blit_dst,
            ms.blit_src,
        ]
        .into_iter()
        .all(|v| v != GpuSupport::Unsupported))
    }

    /// Allocate bounded targets once per visit. Changes of mode, zoom and
    /// window size reuse these surfaces, the pipelines and the alpha mask.
    pub(super) fn new(d: &mut Window, surface: &Surface) -> Result<Self> {
        let planes = &[(COLOR, RGBA), (GpuAttachmentPoint::Depth, DEPTH)];
        let base = Target::new(d, SIZE, planes, 1)?;
        let ms = Target::new(d, SIZE, planes, 4)?;
        let wind = Params::new(d, GpuShaderStage::Vertex)?;
        let desc = GpuTextureDesc::sampled_2d(
            Size {
                width: MASK_SIZE as i32,
                height: MASK_SIZE as i32,
            },
            RGBA,
            GpuTextureUpdate::Static,
        );
        let linear = GpuSamplerDesc {
            min_filter: GpuFilter::Linear,
            mag_filter: GpuFilter::Linear,
            ..Default::default()
        };
        Ok(Self {
            landscape: Landscape::new(d, &base, &wind)?,
            landscape_ms: Landscape::new(d, &ms, &wind)?,
            cutout: foliage(d, &base, &wind, Treatment::Cutout)?,
            blend: foliage(d, &base, &wind, Treatment::Blend)?,
            coverage: foliage(d, &ms, &wind, Treatment::Coverage)?,
            wind,
            blades: gpu::texture(&mut d.encoder().into_result()?, desc, Some(tuft()))?,
            linear: gpu::sampler(&mut d.encoder().into_result()?, linear)?,
            base,
            ms,
            resolved: Target::new(d, SIZE, &[(COLOR, RGBA)], 1)?,
            high: Target::new(d, HIGH, planes, 1)?,
            compare: Screen::new(d, surface, COMPARE, &[GpuSampledType::FLOAT_2D; 2], Default::default())?,
            outputs: [0; 2],
        })
    }

    /// Draw an opaque sky followed by the same back-to-front instances on both
    /// sides. Only the coverage comparison needs a separate resolve operation.
    pub(super) fn prepare(&mut self, d: &mut Window, c: &Controls, stage: Rect, invocation: u64, batch: &mut Batch) -> Result<()> {
        let zoom = 1. + 5. * c.value.powi(3);
        let aspect = stage.width as f32 / stage.height as f32 * SIZE.height as f32 / SIZE.width as f32;
        self.compare.params.set(d, [aspect.min(1.) / zoom, (1. / aspect).min(1.) / zoom, c.split, 0.])?;
        let clock = [c.time, 1. / TUFTS as f32, 0.62 * (0.35 * c.time).sin(), c.eye_height];
        self.wind.set(d, clock)?;
        self.landscape.sky.params.set(d, clock)?;
        if !c.alternate {
            self.landscape_ms.sky.params.set(d, clock)?;
        }

        let mut paint = |target: &Target, landscape: &Landscape, grass: &Pipeline| {
            let mut pass = GpuPassInfo::color(target.size, invocation, 1, [0., 0., 0., 1.]);
            pass.depth = ComOption::Some(GpuDepthOps {
                load: GpuLoad::Clear,
                store: GpuStore::Discard,
                clear: 1.,
            });
            target.add(d, batch, pass, |d, v| {
                landscape.sky.draw(d, v, &[])?;
                d.bind_pipeline(v.as_com_mut(), landscape.ground.as_com_ref()).into_result()?;
                self.wind.bind(d, v)?;
                d.draw(v.as_com_mut(), 6, 128 * 64, 0).into_result()?;
                d.bind_pipeline(v.as_com_mut(), grass.as_com_ref()).into_result()?;
                self.wind.bind(d, v)?;
                d.bind_texture(
                    v.as_com_mut(),
                    GpuShaderStage::Fragment,
                    0,
                    self.blades.as_com_ref(),
                    Default::default(),
                    self.linear.as_com_ref(),
                )
                .into_result()?;
                d.draw(v.as_com_mut(), 6, 2 * TUFTS, 0).into_result()?;
                Ok(())
            })
        };
        let left = paint(&self.base, &self.landscape, if c.alternate { &self.blend } else { &self.cutout })?;
        let right = if c.alternate {
            paint(&self.high, &self.landscape, &self.cutout)?
        } else {
            paint(&self.ms, &self.landscape_ms, &self.coverage)?;
            let resolve = GpuBlit {
                src: COLOR,
                dst: COLOR,
                src_rect: gpu::rect(SIZE),
                dst_rect: gpu::rect(SIZE),
                flip_x: false,
                flip_y: false,
                filter: GpuFilter::Nearest,
            };
            d.device()
                .into_result()?
                .add_blit(batch.as_com_mut(), self.ms.surface.as_com_ref(), self.resolved.surface.as_com_ref(), resolve)
                .into_result()?
        };
        self.outputs = [left, right];
        Ok(())
    }

    /// Both sampled images come from the current frame's ordered batch.
    pub(super) fn draw(&self, d: &mut Device, v: &mut View, alternate: bool) -> Result<()> {
        let right = if alternate { &self.high } else { &self.resolved };
        self.compare.draw_pass(
            d,
            v,
            &[
                (self.base.output(self.outputs[0], 0), &self.linear),
                (right.output(self.outputs[1], 0), &self.linear),
            ],
        )
    }
}

/// The comparison needs holes, fully opaque blades and fractional edges.
/// A binary mask would remove the intermediate coverage values at texel centers.
#[test]
fn blade_mask_has_transparent_gaps_solid_centers_and_soft_edges() {
    let pixels = tuft();
    assert_eq!(pixels.len(), MASK_SIZE * MASK_SIZE * 4);
    let mut counts = [0; 4];
    for alpha in pixels.into_iter().skip(3).step_by(4) {
        counts[match alpha {
            0 => 0,
            1..=127 => 1,
            128..=254 => 2,
            255 => 3,
        }] += 1;
    }
    assert!(counts.into_iter().all(|n| n > 100), "alpha histogram {counts:?}");
}
