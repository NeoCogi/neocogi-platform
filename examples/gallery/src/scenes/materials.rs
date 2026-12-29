//! Three analytic spheres share a layered surface texture. A 3D texture
//! supplies veins within the marble and a mipmapped cube supplies reflections.
use super::*;
use GpuTextureDimension as Dim;

const FRAGMENT: &str = r#"
(texture_cube studio fragment 0)
(texture_2d_array glaze fragment 1)
(texture_3d stone fragment 2)
(fragment fs ((uv vec2 (location 0))) (returns vec4 (location 0))
  (let args (. settings params))
  (let t (* 0.48 (. args x)))
  (let p (* (- uv (vec2 0.5)) (vec2 3.6 (/ 3.6 (. args w)))))
  (let tile (clamp (floor (+ (. p x) 1.5)) 0.0 2.0))
  (let point (- p (vec2 (- tile 1.0) (* 0.13 (cos (+ t (* 2.7 tile)))))))
  (let radius 0.459)
  (let r (length point))
  (let n (normalize (vec3 (. point x) (- (. point y)) (sqrt (max 0.00001 (- (* radius radius) (* r r)))))))
  (let eye (vec3 0.0 0.0 -1.0))
  (let bounced (reflect eye n))
  (let angle (+ t tile))
  (let polar (vec2 (cos angle) (sin angle)))
  (let ray (vec3 (dot (. bounced xz) polar) (. bounced y)
                 (dot (. bounced xz) (vec2 (- (. polar y)) (. polar x)))))
  (let rough (clamp (+ (. args y) (* 0.22 (- tile 1.0))) 0.0 1.0))
  (let light (. (sample-level studio ray (* rough 5.0)) rgb))
  (let coords (+ (* n 0.47) (vec3 0.5)))
  (let base (. (sample-level glaze (vec3 (. coords xy) tile) 0.0) rgb))
  (let veins (. (sample-level stone (+ coords (* ray 0.14)) 0.0) r))
  (let marble (mix (* base 0.4) (vec3 0.96 0.88 0.7) (vec3 veins)))
  (let color (mix base marble (vec3 (. args z))))
  (let lum (max 0.0 (dot n (vec3 -0.48 0.71 0.51))))
  (let diffuse (* color (+ 0.28 (* 0.71 lum))))
  (let rim (pow (- 1.0 (. n z)) 2.0))
  (let gloss (+ (* light (+ 0.4 (* 0.58 rim))) (* (vec3 0.5) rim)))
  (let shadow (length (* (- p (vec2 (- tile 1.0) 0.58)) (vec2 1.9 11.0))))
  (let bg (mix (vec3 0.06 0.06 0.14) (vec3 0.29 0.31 0.44) (vec3 (. uv y))))
  (let floor_color (* bg (+ 0.24 (* 0.76 (smoothstep 0.0 1.0 shadow)))))
  (return (vec4 (mix (+ diffuse gloss) floor_color (vec3 (smoothstep 0.455 0.46 r))) 1.0)))"#;

/// Generate each mip in face order. Coarser reflections blur the studio
/// light bars toward the average illumination of their orientation.
fn pixels(desc: GpuTextureDesc) -> Vec<u8> {
    let mut bytes = Vec::new();
    for level in 0..desc.mip_count {
        let side = desc.width >> level;
        for layer in 0..desc.depth_or_layers {
            for y in 0..side {
                for x in 0..side {
                    let u = (x as f32 + 0.5) / side as f32;
                    let v = (y as f32 + 0.5) / side as f32;
                    let z = layer as f32 / desc.depth_or_layers as f32;
                    let rgb = match desc.dimension {
                        Dim::Cube => {
                            let blur = level as f32 / 5.;
                            let band = ((u - 0.26 - 0.19 * (layer % 3) as f32).abs() - 0.085).max(0.);
                            let power = (-band * band / (0.0004 + 0.15 * blur * blur)).exp() * (1. - blur * 0.86);
                            let light = power * (1. - v).sqrt();
                            [0.055 + light, 0.06 + light, 0.1 + 1.24 * light]
                        }
                        Dim::D2Array => {
                            let stripe = (0.86 + 0.14 * (50. * v + 3. * (u * 6.).cos()).cos()).powi(2);
                            [[0.18, 0.9, 0.81], [0.97, 0.42, 0.15], [0.65, 0.44, 1.]][layer as usize].map(|v| v * stripe)
                        }
                        Dim::D3 => {
                            let v = (17. * u + 8. * v + 3. * (8. * z + 5. * u).sin() + 2. * (12. * v - 9. * u).cos()).sin();
                            [0., v * v, 0.]
                        }
                        _ => unreachable!("only constructs the three material textures"),
                    };
                    bytes.extend(rgb.map(|v| (v * 255.) as u8));
                    bytes.push(255);
                }
            }
        }
    }
    bytes
}
/// Three different dimensionalities use the same RGBA8 logical format.
pub(crate) struct Materials {
    /// Explicit LOD and typed samples.
    screen: Screen,
    /// Texture and view in reflected binding order.
    images: [(Texture, GpuTextureView); 3],
    /// Minification and adjacent level interpolation for the cube.
    glossy: Sampler,
    /// Trilinear volume interpolation within level zero.
    linear: Sampler,
}
impl Materials {
    /// Upload all layers at creation. Read the green channel as red in the volume.
    pub(super) fn new(d: &mut Window, surface: &Surface) -> Result<Self> {
        let mut make = |dimension, width, depth_or_layers, mip_count| -> Result<_> {
            let desc = GpuTextureDesc {
                dimension,
                width,
                height: width,
                depth_or_layers,
                mip_count,
                format: GpuTextureFormat::Rgba8Unorm,
                update: GpuTextureUpdate::Static,
                usage: GpuTextureUsage::SAMPLED,
            };
            let mut view = desc.view();
            if dimension == Dim::D3 {
                view.swizzle[0] = GpuSwizzle::G;
            }
            Ok((gpu::texture(&mut d.encoder().into_result()?, desc, Some(pixels(desc)))?, view))
        };
        let images = [make(Dim::Cube, 64, 6, 6)?, make(Dim::D2Array, 64, 3, 1)?, make(Dim::D3, 32, 32, 1)?];
        let types = [Dim::Cube, Dim::D2Array, Dim::D3].map(|dimension| GpuSampledType { dimension, sample: GpuSampleType::Float });
        let screen = Screen::new(d, surface, FRAGMENT, &types, Default::default())?;
        let linear = GpuSamplerDesc {
            min_filter: GpuFilter::Linear,
            mag_filter: GpuFilter::Linear,
            ..Default::default()
        };
        Ok(Self {
            screen,
            images,
            linear: gpu::sampler(&mut d.encoder().into_result()?, linear)?,
            glossy: gpu::sampler(
                &mut d.encoder().into_result()?,
                GpuSamplerDesc {
                    mipmap_filter: GpuMipmapFilter::Linear,
                    ..linear
                },
            )?,
        })
    }
    /// Roughness selects the reflection LOD in the shader.
    pub(super) fn prepare(&mut self, d: &mut Window, c: &Controls, stage: Rect) -> Result<()> {
        self.screen.params.set(d, settings(c, stage))
    }
    /// No texture reallocations on mode changes.
    pub(super) fn draw(&self, d: &mut Device, v: &mut View) -> Result<()> {
        let [env, paint, stone] = &self.images;
        self.screen.draw(
            d,
            v,
            &[
                (&env.0, env.1, &self.glossy),
                (&paint.0, paint.1, &self.linear),
                (&stone.0, stone.1, &self.linear),
            ],
        )
    }
}
