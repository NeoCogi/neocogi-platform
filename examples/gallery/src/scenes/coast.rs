//! Two overlapping depth-tested surfaces. The land pass draws first.
//! Fragments removed below sea level reveal the farther animated water.
use super::*;

const LAND: &str = r#"
(fn ridge ((p vec2)) (returns f32)
  (let x (. p x))
  (let y (. p y))
  (return (* (sin (+ x (cos (* 1.7 y)))) (cos (+ (* y 1.3) (sin (* 0.7 x)))))))
(fn terrain ((p vec2)) (returns f32)
  (let first (* 0.46 (ridge p)))
  (let second (* 0.18 (ridge (+ (* p 2.04) (vec2 4.5 7.1)))))
  (let third (* 0.067 (ridge (* p 4.09))))
  (return (+ (+ first second) (+ third (* 0.031 (ridge (* p 8.27)))))))
(fragment fs ((uv vec2 (location 0))) (returns vec4 (location 0))
  (let args (. settings params))
  (let t (* 0.11 (. args x)))
  (let q (* (- uv (vec2 0.5)) (vec2 (. args w) 1.0)))
  (let p (+ (* q 5.0) (vec2 (sin t) (cos t))))
  (let tide (+ (* 0.73 (. args y)) -0.42))
  (let h (- (terrain p) tide))
  (let band (* h 16.0))
  (let slope (fwidth band))
  (let contour (smoothstep (* 0.22 slope) (* 1.22 slope) (abs (- (fract band) 0.5))))
  (let grad (normalize (vec3 (* -60.0 (dpdx h)) (* -60.0 (dpdy h)) 0.33)))
  (let lambert (+ 0.7 (* 0.4 (dot grad (vec3 -0.6 0.5 0.62)))))
  (if (< h 0.0) (then (discard)))
  (let grass (mix (vec3 0.99 0.83 0.56) (vec3 0.17 0.69 0.48) (vec3 (smoothstep 0.0 0.13 h))))
  (let rock (mix grass (vec3 0.99 0.46 0.24) (vec3 (smoothstep 0.15 0.55 h))))
  (let snow (mix rock (vec3 1.0 0.98 0.86) (vec3 (smoothstep 0.5 0.68 h))))
  (let ink (mix (+ 0.38 (* 0.62 contour)) 1.0 (. args z)))
  (return (vec4 (* snow (* lambert ink)) 1.0)))"#;
const WATER: &str = r#"
(fragment fs ((uv vec2 (location 0))) (returns vec4 (location 0))
  (let t (. (. settings params) x))
  (let p (* uv (vec2 44.0 72.0)))
  (let swell (sin (+ (. p y) (* 0.7 (cos (+ (. p x) t))))))
  (let light (* (pow (abs swell) 14.0) (+ 0.06 (* 0.05 (sin (+ t (* 3.1 (. p x))))))))
  (let ocean (mix (vec3 0.06 0.45 0.59) (vec3 0.025 0.11 0.23) (vec3 (. uv y))))
  (return (vec4 (+ ocean (vec3 light)) 1.0)))"#;

/// Two independent depth intervals let the same clip-space triangle
/// contribute to two different planes without changing vertex data.
pub(crate) struct Coast {
    /// Writes depth, except where the tide has covered the land.
    land: Screen,
    /// Tested against that depth.
    water: Screen,
}
impl Coast {
    /// Offset only triangles, using whole units accepted across the native backends.
    pub(super) fn new(d: &mut Window, surface: &Surface) -> Result<Self> {
        let mut state = GpuPipelineInfo {
            depth: GpuDepthState {
                write: true,
                compare: GpuCompare::Less,
                near: 0.1,
                far: 0.5,
                bias: ComOption::Some(GpuDepthBias { factor: 1., units: 1. }),
            },
            ..Default::default()
        };
        let land = Screen::new(d, surface, LAND, &[], state)?;
        state.depth = GpuDepthState {
            compare: GpuCompare::Less,
            ..Default::default()
        };
        Ok(Self {
            land,
            water: Screen::new(d, surface, WATER, &[], state)?,
        })
    }
    /// Both surfaces use the same clock.
    pub(super) fn prepare(&mut self, d: &mut Window, c: &Controls, stage: Rect) -> Result<()> {
        let data = settings(c, stage);
        self.land.params.set(d, data)?;
        self.water.params.set(d, data)
    }
    /// A later water draw tests the depth left by the land draw.
    pub(super) fn draw(&self, d: &mut Device, v: &mut View) -> Result<()> {
        self.land.draw(d, v, &[])?;
        self.water.draw(d, v, &[])
    }
}
