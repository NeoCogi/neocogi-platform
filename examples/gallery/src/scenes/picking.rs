//! Draw flowers and per-pixel IDs in a single pass. A stencil test keeps
//! background hatching out of the petals. Sampling IDs outlines a selection,
//! while the CPU only reads one integer when the user clicks.
use super::*;

const SIZE: Size = Size { width: 768, height: 512 };
const ID: GpuAttachmentPoint = GpuAttachmentPoint::Color(1);

const PETALS: &str = r#"
(struct Ink (rgba vec4 (location 0)) (id u32 (location 1)))
(fragment fs ((uv vec2 (location 0))) (returns Ink)
  (let args (. settings params))
  (let q (* uv (vec2 6.0 4.0)))
  (let cell (floor q))
  (let index (+ 1.0 (+ (. cell x) (* 6.0 (. cell y)))))
  (let t (+ (* (. args x) 0.55) index))
  (let p (- (fract q) (vec2 0.5)))
  (let s (sin t))
  (let c (cos t))
  (let u (* p (/ 1.0 (- 0.52 (* 0.18 (. args y))))))
  (let r (length u))
  (let a (dot u (vec2 c s)))
  (let b (dot u (vec2 (- s) c)))
  (let petal (abs (- (* a a) (* b b))))
  (if (> r (+ 0.56 (* 0.36 (/ petal (max 0.001 (* r r)))))) (then (discard)))
  (let hue (cos (+ (vec3 (* index 1.4)) (vec3 0.0 2.1 4.2))))
  (let color (+ (vec3 0.62) (* hue 0.36)))
  (let center (mix (vec3 1.0 0.87 0.45) color (vec3 (smoothstep 0.24 0.26 r))))
  (let band (step 0.9 (fract (* r 3.6))))
  (let ink (* center (+ (+ 0.79 (* 0.22 r)) (* band 0.16))))
  (return (Ink (vec4 ink 1.0) (u32 index))))"#;
const HATCH: &str = r#"
(struct Ink (rgba vec4 (location 0)) (id u32 (location 1)))
(fragment fs ((uv vec2 (location 0))) (returns Ink)
  (let wave (+ (dot uv (vec2 72.0 48.0)) (* 0.24 (. (. settings params) x))))
  (let hatch (* 0.028 (step 0.86 (fract wave))))
  (return (Ink (vec4 (+ (vec3 0.055 0.07 0.13) (vec3 hatch)) 1.0) 0u)))"#;
const SHOW: &str = r#"
(texture colors fragment 0)
(texture_u32 ids fragment 1)
(fn key ((p ivec2)) (returns u32)
  (return (. (load ids (clamp p (ivec2 0) (ivec2 767 511)) 0) x)))
(fragment fs ((uv vec2 (location 0))) (returns vec4 (location 0))
  (let args (. settings params))
  (let active (u32 (. args x)))
  (let p (ivec2 (* uv (vec2 768.0 512.0))))
  (let id (key p))
  (let color (. (sample-level colors uv 0.0) rgb))
  (let code (fract (* (vec3 0.756 0.534 0.229) (f32 id))))
  (let result (mix color code (vec3 (. args z))))
  (if (&& (!= active 0u) (== id active))
    (then
      (let sx (ivec2 4 0))
      (let sy (ivec2 0 4))
      (if (|| (|| (!= id (key (+ p sx))) (!= id (key (- p sx)))) (|| (!= id (key (+ p sy))) (!= id (key (- p sy)))))
        (then (return (vec4 1.0 1.0 1.0 1.0))))
      (return (vec4 result 1.0))))
  (return (vec4 (* result (select 0.69 1.0 (== active 0u))) 1.0)))"#;

/// Both shaders write to slots zero and one. Petals mark stencil, and
/// background fragments can touch only those pixels that are still zero.
fn state(face: GpuStencilFace) -> GpuPipelineInfo {
    GpuPipelineInfo {
        stencil: ComOption::Some(GpuStencilState { front: face, back: face }),
        blend: GpuBlendState { color_outputs: 3, ..Default::default() },
        ..Default::default()
    }
}

/// Only one pixel copy is active. A later click stays in Controls until
/// it can be submitted. The application drains reads across scene switches.
pub(crate) struct Picking {
    /// First MRT draw.
    petals: Screen,
    /// Background masked by the first draw.
    hatch: Screen,
    /// Final display with selection outline.
    show: Screen,
    /// Integer samples always use nearest.
    nearest: Sampler,
    /// Last accepted version, independent of the target's latest stored head.
    accepted_ids: Option<Texture>,
    /// Produces the two planes for this presentation.
    producer: u32,
    /// Last completed nonnegative ID, zero means background.
    selected: u32,
    /// Status line identifies which integer was read.
    pub(super) label: String,
    /// Two stored images and one discarded stencil plane.
    target: Target,
}
impl Picking {
    /// Check all required formats before allocating storage.
    pub(super) fn supported(caps: &ComArc<IGpuCapabilitiesAbi>) -> Result<bool> {
        let ids = caps.format(GpuTextureFormat::R32Uint, GpuTextureDimension::D2, 1).into_result()?;
        let mask = caps.format(GpuTextureFormat::Stencil8, GpuTextureDimension::D2, 1).into_result()?;
        Ok(caps.limits().into_result()?.max_color_targets >= 2
            && [ids.attachment, ids.readback, ids.copy_src, ids.sampled, mask.attachment]
                .into_iter()
                .all(|v| v != GpuSupport::Unsupported))
    }
    /// A new selection begins with one outlined object.
    pub(super) fn new(d: &mut Window, surface: &Surface) -> Result<Self> {
        let planes = [
            (GpuAttachmentPoint::Color(0), GpuTextureFormat::Rgba8Unorm),
            (ID, GpuTextureFormat::R32Uint),
            (GpuAttachmentPoint::Stencil, GpuTextureFormat::Stencil8),
        ];
        let target = Target::with_copy_source(d, SIZE, &planes, 1, Some(ID))?;
        let petals = Screen::new(
            d,
            &target.surface,
            PETALS,
            &[],
            state(GpuStencilFace {
                reference: 1,
                pass: GpuStencilOp::Replace,
                ..Default::default()
            }),
        )?;
        let hatch = Screen::new(
            d,
            &target.surface,
            HATCH,
            &[],
            state(GpuStencilFace {
                compare: GpuCompare::Equal,
                write_mask: 0,
                ..Default::default()
            }),
        )?;
        let types = [
            GpuSampledType::FLOAT_2D,
            GpuSampledType {
                dimension: GpuTextureDimension::D2,
                sample: GpuSampleType::Uint,
            },
        ];
        let show = Screen::new(d, surface, SHOW, &types, Default::default())?;
        Ok(Self {
            petals,
            hatch,
            show,
            nearest: gpu::sampler(&mut d.encoder().into_result()?, Default::default())?,
            accepted_ids: None,
            producer: 0,
            selected: 10,
            label: String::new(),
            target,
        })
    }
    /// Read exactly one texel from an immutable import. Both input paths
    /// supply finite coordinates in [0, 1) with a top-left origin.
    fn read_id(d: &mut Window, source: &Texture, [u, v]: [f32; 2]) -> Result<Work> {
        let region = GpuTextureRegion {
            mip: 0,
            x: (u * SIZE.width as f32) as u32,
            y: (v * SIZE.height as f32) as u32,
            z: 0,
            width: 1,
            height: 1,
            depth: 1,
        };
        #[cfg(feature = "test-support")]
        assert!(
            d.device()
                .into_result()?
                .texture_info(source.as_com_ref())
                .into_result()?
                .usage
                .contains(GpuTextureUsage::COPY_SRC)
        );
        let work = d
            .transfer()
            .into_result()?
            .read_texture_result(source.as_com_ref(), region, GpuImageLayout::tightly_packed(4, 1)?)
            .into_result()?;
        Ok(work)
    }

    /// Only the owning generation receives a successful one-pixel read.
    pub(crate) fn picked(&mut self, d: &mut Window, read: &Work, delivery: Delivery) -> Result<()> {
        let selected = u32::from_le_bytes(gpu::readback(d, read, 4)?.try_into().map_err(|_| NC_E_INVALID_ARG)?);
        if delivery == Delivery::Running {
            self.selected = selected;
        }
        Ok(())
    }
    /// Application admission waits for the previous window and any click.
    pub(super) fn ready_to_prepare(&mut self, d: &mut Window, c: &mut Controls, attempt: &mut Attempt) -> Result<bool> {
        if let (Some(ids), Some(uv)) = (&self.accepted_ids, c.pick) {
            attempt.submit(Purpose::PickRead, || Self::read_id(d, ids, uv))?;
            c.pick = None;
            return Ok(false);
        }
        Ok(true)
    }

    /// Export only after the presentation was accepted and registered.
    /// A rejected frame leaves the prior selection unchanged.
    pub(super) fn window_accepted(&mut self, d: &mut Window) -> Result<()> {
        self.accepted_ids = Some(self.target.import(d, 1)?);
        Ok(())
    }
    /// Store color and ID planes together and discard stencil.
    pub(super) fn prepare(&mut self, d: &mut Window, c: &Controls, stage: Rect, invocation: u64, batch: &mut Batch) -> Result<()> {
        self.label = format!("CLICK A FLOWER / R32UINT + STENCIL / ID {:02}", self.selected);
        let mut data = settings(c, stage);
        self.petals.params.set(d, data)?;
        self.hatch.params.set(d, data)?;
        data[0] = self.selected as f32;
        self.show.params.set(d, data)?;
        let mut pass = GpuPassInfo::color(SIZE, invocation, 1, [0.; 4]);
        pass.colors[1] = ComOption::Some(GpuColorOps {
            load: GpuLoad::Clear,
            store: GpuStore::Store,
            clear: GpuClearColor::Uint([0; 4]),
        });
        pass.stencil = ComOption::Some(GpuStencilOps {
            load: GpuLoad::Clear,
            store: GpuStore::Discard,
            clear: 0,
        });
        self.producer = self.target.add(d, batch, pass, |d, v| {
            self.petals.draw(d, v, &[])?;
            self.hatch.draw(d, v, &[])
        })?;
        Ok(())
    }
    /// Switching attachment views never needs a CPU copy of the image.
    pub(super) fn draw(&self, d: &mut Device, v: &mut View) -> Result<()> {
        self.show.draw_pass(
            d,
            v,
            &[
                (self.target.output(self.producer, 0), &self.nearest),
                (self.target.output(self.producer, 1), &self.nearest),
            ],
        )
    }
}
