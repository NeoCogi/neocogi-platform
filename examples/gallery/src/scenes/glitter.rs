//! Ring Light. Inspired by NVIDIA's “Shiny Sprites Using Quads”.
//! The background pass packs normalized distance in alpha. Each billboard
//! vertex samples the same five points around its center, so a particle
//! passing behind the planet fades as one unit without a CPU readback.
use super::*;
const SIZE: Size = Size { width: 896, height: 560 };
const PAIRS: u32 = 680;
const PLANET: &str = r#"
(fragment fs ((uv vec2 (location 0))) (returns vec4 (location 0))
  (let args (. settings params))
  (let t (* 0.19 (. args x)))
  (let p (* (- uv (vec2 0.5)) (vec2 (. args w) -1.0)))
  (let r (length p))
  (let base (vec3 0.013 0.018 0.071))
  (let haze (* (vec3 0.14 0.066 0.22) (exp (* -6.0 (abs (- (. p y) (* (. p x) 0.4)))))))
  (let tile (* p 50.0))
  (let seed (fract (* 183.41 (sin (dot (floor tile) (vec2 25.21 9.18))))))
  (let speck (length (- (fract tile) (vec2 seed))))
  (let star (* (step 0.91 seed) (* seed (- 1.0 (smoothstep 0.0 0.085 speck)))))
  (let glow (exp (* -34.0 (abs (- r 0.296)))))
  (let sky (+ (+ base haze) (+ (vec3 star) (* (vec3 0.26 0.46 0.8) glow))))
  (let q (/ p 0.296))
  (let height (sqrt (max (- 1.0 (dot q q)) 0.0)))
  (let n (vec3 q height))
  (let latitude (+ (. q y) (* 0.21 (. q x))))
  (let flow (sin (+ (* 6.0 (. q x)) (+ (* 4.0 height) t))))
  (let band (+ (* 34.0 latitude) (* 0.65 (cos (+ flow (* 12.0 latitude))))))
  (let paint (+ 0.5 (+ (* 0.29 (sin band)) (* 0.21 (sin (* 2.27 band))))))
  (let albedo (mix (vec3 0.58 0.16 0.29) (vec3 1.0 0.73 0.38) (vec3 paint)))
  (let lambert (max 0.0 (dot (vec3 -0.72 0.61 0.31) n)))
  (let shade (+ (vec3 0.075 0.035 0.14) (* albedo lambert)))
  (let rim (* (vec3 0.24 0.56 1.0) (pow (- 1.0 height) 4.0)))
  (let planet (+ shade rim))
  (let cover (- 1.0 (smoothstep 0.294 0.297 r)))
  (let z (mix 1.0 (- 0.5 (* 0.15 height)) cover))
  (return (vec4 (mix sky planet (vec3 cover)) z)))"#;
const DISPLAY: &str = r#"
(texture scene fragment 0)
(fragment fs ((uv vec2 (location 0))) (returns vec4 (location 0))
  (let rgb (. (sample-level scene uv 0.0) rgb))
  (let falloff (* 0.21 (dot (- uv (vec2 0.5)) (- uv (vec2 0.5)))))
  (return (vec4 (* rgb (- 1.0 (* falloff (. (. settings params) y)))) 1.0)))"#;

const SPRITES: &str = r#"(module
  (struct Clock (params vec4))
  (uniform frame Clock vertex 0)
  (texture distances vertex 0)
  (struct Sprite (clip vec4 (builtin position)) (local vec2 (location 0)) (tint vec3 (location 1)))
  (fn exposed ((uv vec2) (z f32)) (returns f32)
    (return (step z (. (sample-level distances uv 0.0) w))))
  (vertex vs ((corner vec2 (location 0)) (seed vec4 (location 1)) (i u32 (builtin instance_index))) (returns Sprite)
    (let args (. frame params))
    (let t (. args x))
    (let aspect (. args w))
    (let pair (fract (* 0.5 (f32 i))))
    (let radius (+ (. seed y) (* pair 0.043)))
    (let a (+ (+ (. seed x) (* t (/ 0.135 radius))) (* 0.082 pair)))
    (let x (* radius (cos a)))
    (let z (* radius (sin a)))
    (let y (+ (+ (* 0.29 z) (* 0.36 x)) (* 0.031 (- (. seed w) 0.5))))
    (let center (vec2 (/ x aspect) y))
    (let depth (+ 0.5 (* z 0.49)))
    (let uv (+ (vec2 0.5) (* center (vec2 1.0 -1.0))))
    (let pulse (pow (max 0.0 (cos (+ (* 3.2 t) (+ (* 71.0 (. seed w)) (* pair 4.0))))) 18.0))
    (let flash (* pulse (. seed z)))
    (let size (+ 0.006 (* flash 0.056)))
    (let dx (vec2 (/ (* 0.33 size) aspect) 0.0))
    (let dy (vec2 0.0 (* 0.33 size)))
    (let horiz (+ (exposed (+ uv dx) depth) (exposed (- uv dx) depth)))
    (let vert (+ (exposed (+ uv dy) depth) (exposed (- uv dy) depth)))
    (let visibility (* 0.2 (+ (exposed uv depth) (+ horiz vert))))
    (let gain (* (mix visibility 1.0 (. args z)) (+ 0.1 (* 2.2 (. args y)))))
    (let color (mix (vec3 0.27 0.69 1.0) (vec3 1.0 0.57 0.21) (vec3 (. seed w))))
    (let tone (* color (* gain (+ 0.42 (* 1.42 flash)))))
    (let proj (* corner (vec2 (/ size aspect) size)))
    (return (Sprite (vec4 (* 2.0 (+ center proj)) depth 1.0) corner tone)))
  (fragment fs ((local vec2 (location 0)) (tint vec3 (location 1))) (returns vec4 (location 0))
    (let p (abs local))
    (let r (length p))
    (let core (exp (* -19.0 r)))
    (let streak (exp (* -52.0 (min (. p x) (. p y)))))
    (let star (* streak (pow (max 0.0 (- 1.0 r)) 2.0)))
    (let glow (* 0.32 (exp (* -5.8 r))))
    (return (vec4 (* tint (+ (+ (* 2.2 core) glow) star)) 0.0))))"#;

/// Fixed reproducible orbital elements. The shader advances particles with
/// different angular velocities, two closely spaced sprites per seed.
fn seeds() -> Vec<u8> {
    let mut state = 31967u32;
    let mut next = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        (state >> 8) as f32 / 16777216.
    };
    gpu::floats((0..PAIRS).flat_map(|_| {
        let r = next();
        let seed = [
            next() * std::f32::consts::TAU,
            0.414 + 0.204 * r + if r > 0.74 { 0.06 } else { 0. },
            next().powi(2),
            next(),
        ];
        // Each instance fetches its own record. The shader offsets the second sprite by parity.
        seed.into_iter().chain(seed)
    }))
}

/// Additive quads reuse an occlusion map that is also the background.
pub(crate) struct Glitter {
    /// The scene and its occlusion values use the same pixel centers.
    planet: Screen,
    /// Present RGB with opaque window alpha.
    display: Screen,
    /// Visibility and brightness are evaluated per particle.
    sprites: Pipeline,
    /// Four indexed corners repeated per particle.
    quad: Geometry,
    /// Random initial angle, radius, brightness and phase.
    orbits: Page,
    /// Time, brightness, occlusion mode and viewport aspect ratio.
    clock: Params,
    /// Filtering softens transitions at the limb.
    sampler: Sampler,
    /// The same output feeds both shader stages.
    producer: u32,
    /// Producer of the scene and normalized depth.
    target: Target,
}
impl Glitter {
    /// Allocate all orbit data once. The per-frame CPU update is one vec4 per draw.
    pub(super) fn new(d: &mut Window, surface: &Surface) -> Result<Self> {
        let target = Target::new(d, SIZE, &[(GpuAttachmentPoint::Color(0), GpuTextureFormat::Rgba8Unorm)], 1)?;
        let planet = Screen::new(d, &target.surface, PLANET, &[], Default::default())?;
        let display = Screen::new(d, surface, DISPLAY, &[GpuSampledType::FLOAT_2D], Default::default())?;
        let data = seeds();
        let orbits = gpu::buffer(
            &mut d.encoder().into_result()?,
            GpuBufferUsage::VERTEX,
            GpuMemory::Device,
            data.len(),
            Some(data),
        )?;
        let orbits = d.encoder().into_result()?.current_buffer_page(orbits.as_com_ref()).into_result()?;
        let data = gpu::floats([-1., -1., 1., -1., -1., 1., 1., 1.]);
        let corners = gpu::buffer(
            &mut d.encoder().into_result()?,
            GpuBufferUsage::VERTEX,
            GpuMemory::Device,
            data.len(),
            Some(data),
        )?;
        let quad = gpu::geometry(
            &mut d.encoder().into_result()?,
            &corners,
            8,
            Some(&[0, 1, 2, 2, 1, 3]),
            Default::default(),
            GpuDrawRange { first: 0, count: 6 },
        )?;
        let clock = Params::new(d, GpuShaderStage::Vertex)?;
        let sampler = gpu::sampler(
            &mut d.encoder().into_result()?,
            GpuSamplerDesc {
                min_filter: GpuFilter::Linear,
                mag_filter: GpuFilter::Linear,
                ..Default::default()
            },
        )?;
        let mut desc = PipelineDesc {
            bindings: vec![
                clock.binding(),
                GpuShaderBinding {
                    stage: GpuShaderStage::Vertex,
                    slot: 0,
                    kind: GpuBindingKind::SampledTexture(GpuSampledType::FLOAT_2D),
                },
            ],
            attributes: vec![
                GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32x2),
                GpuVertexAttribute::stream(1, 1, 0, GpuVertexFormat::Float32x4),
            ],
            vertex_buffers: vec![
                GpuVertexBufferLayout {
                    slot: 0,
                    stride: 8,
                    step: GpuStepMode::Vertex,
                },
                GpuVertexBufferLayout {
                    slot: 1,
                    stride: 16,
                    step: GpuStepMode::Instance,
                },
            ],
            ..Default::default()
        };
        desc.state.blend = additive();
        let sprites = gpu::pipeline(&mut d.encoder().into_result()?, surface.as_com_ref(), SPRITES, desc)?;
        Ok(Self {
            planet,
            display,
            sprites,
            orbits,
            quad,
            clock,
            sampler,
            producer: 0,
            target,
        })
    }
    /// Prepare the color and occlusion image before the billboard vertices execute.
    pub(super) fn prepare(&mut self, d: &mut Window, c: &Controls, stage: Rect, invocation: u64, batch: &mut Batch) -> Result<()> {
        let data = settings(c, stage);
        self.planet.params.set(d, data)?;
        self.clock.set(d, data)?;
        self.display.params.set(d, data)?;
        self.producer = self
            .target
            .add(d, batch, GpuPassInfo::color(SIZE, invocation, 1, [0.; 4]), |d, v| self.planet.draw(d, v, &[]))?;
        Ok(())
    }
    /// The opaque planet and the particle vertex shader bind the same snapshot.
    pub(super) fn draw(&self, d: &mut Device, v: &mut View) -> Result<()> {
        let map = self.target.output(self.producer, 0);
        self.display.draw_pass(d, v, &[(map, &self.sampler)])?;
        d.bind_pipeline(v.as_com_mut(), self.sprites.as_com_ref()).into_result()?;
        self.clock.bind(d, v)?;
        map.bind(d, v, GpuShaderStage::Vertex, 0, &self.sampler)?;
        d.bind_instance_buffer(
            v.as_com_mut(),
            1,
            self.orbits.as_com_ref(),
            GpuVertexStreamInfo {
                offset: 0,
                stride: 16,
                element_count: PAIRS * 2,
            },
        )
        .into_result()?;
        d.draw_geometry(v.as_com_mut(), self.quad.as_com_ref(), 0, PAIRS * 2).into_result()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    /// Each sprite pair consumes one random sample, with a full record per instance.
    #[test]
    fn instance_seeds_are_duplicated_once_per_orbit() {
        let bytes = super::seeds();
        assert_eq!(bytes.len(), 1360 * 16);
        for pair in bytes.chunks_exact(32) {
            assert_eq!(pair[..16], pair[16..]);
        }
        assert_ne!(bytes[..16], bytes[32..48]);
    }
}
