//! A screen print packed into rows with padding and a nonzero byte offset.
//! Draw the sheet onto a multisample surface, resolve, then crop and flip
//! the resulting image into a separately sampled single-sample attachment.
use super::*;
const SIZE: Size = Size { width: 512, height: 320 };
const COLOR: GpuAttachmentPoint = GpuAttachmentPoint::Color(0);
const RGBA: GpuTextureFormat = GpuTextureFormat::Rgba8Unorm;
const OFFSET: usize = 16;
const PITCH: usize = SIZE.width as usize * 4 + 32;
const SHEET: &str = r#"(module
  (struct Frame (controls vec4))
  (uniform frame Frame vertex 0)
  (texture poster fragment 0)
  (struct Surface (clip vec4 (builtin position)) (uv vec2 (location 0)) (lod f32 (location 1)))
  (vertex vs ((i u32 (builtin vertex_index))) (returns Surface)
    (let corners ((array vec2 6) (vec2 -1.0 -1.0) (vec2 1.0 -1.0) (vec2 1.0 1.0)
                                 (vec2 1.0 1.0) (vec2 -1.0 1.0) (vec2 -1.0 -1.0)))
    (let p (index corners i))
    (let t (. frame controls))
    (let a (+ (* 0.07 (sin (. t x))) (* 0.24 (. t w))))
    (let s (sin a))
    (let c (cos a))
    (let q (vec2 (dot p (vec2 c (* -0.625 s))) (dot p (vec2 (* 1.6 s) c))))
    (let uv (+ (vec2 0.5) (* p (vec2 0.5 -0.5))))
    (return (Surface (vec4 (* 0.87 q) 0.5 1.0) uv (* 2.0 (- 1.0 (. t y)))) ))
  (fragment fs ((uv vec2 (location 0)) (lod f32 (location 1))) (returns vec4 (location 0))
    (return (sample-level poster uv lod))))"#;
const SHOW: &str = r#"
(texture proof fragment 0)
(fragment fs ((uv vec2 (location 0))) (returns vec4 (location 0))
  (let pixel (sample-level proof uv 0.0))
  (let r (length (- uv (vec2 0.5))))
  (return (vec4 (* (. pixel rgb) (- 1.0 (* (* r r) (+ 0.18 (* 0.07 (. (. settings params) y)))))) 1.0)))"#;

/// Layered ridges, striped sky and a reflected sun. Padding deliberately
/// contains unrelated values so an incorrect unpack pitch is visible.
fn artwork() -> Vec<u8> {
    let mut data = vec![0x55; OFFSET + PITCH * SIZE.height as usize];
    for y in 0..SIZE.height as usize {
        for x in 0..SIZE.width as usize {
            let u = x as f32 / 512.;
            let v = y as f32 / 320.;
            let sky = [255, 172, 97, 255];
            let sun = ((u - 0.65) * 1.6).hypot(v - 0.39) < 0.258;
            let mut pixel = if sun {
                [255, 242, 175, 255]
            } else if y % 6 < 2 {
                [246, 142, 84, 255]
            } else {
                sky
            };
            for (i, ink) in [[237, 90, 68, 255], [165, 60, 90, 255], [87, 42, 84, 255], [24, 32, 71, 255]]
                .into_iter()
                .enumerate()
            {
                let phase = i as f32;
                let ridge = 0.35 + phase * 0.101 + 0.091 * (7. * u + phase).sin() + 0.042 * (21. * u - 2. * phase).cos() + 0.019 * (53. * u).sin();
                if v > ridge {
                    pixel = ink;
                }
            }
            if v > 0.72 {
                let shimmer = (u - 0.65 + 0.046 * (y as f32 * 2.13).sin()).abs() < 0.11 * (1. - v) + 0.04;
                pixel = match (shimmer, y % 6) {
                    (true, 0..=2) => [255, 193, 96, 255],
                    (_, 0) => [90, 112, 152, 255],
                    _ => [33, 55, 93, 255],
                };
            }
            if !(15..497).contains(&x) || !(15..305).contains(&y) {
                pixel = [255, 237, 206, 255];
            }
            let start = OFFSET + PITCH * y + x * 4;
            data[start..start + 4].copy_from_slice(&pixel);
        }
    }
    data
}

/// The original image stays immutable after two startup transfers.
pub(crate) struct Print {
    /// Tilt the sheet in the vertex stage.
    pipeline: Pipeline,
    /// Rotation and LOD control.
    params: Params,
    /// Device-authored image and mip chain.
    ink: Texture,
    /// Smooth minification between levels.
    trilinear: Sampler,
    /// Display pass.
    show: Screen,
    /// Smooth the scaled result.
    linear: Sampler,
    /// Latest output for the display pass.
    image: Option<Texture>,
    /// Original multisampled draw.
    paper: Target,
    /// Unscaled, unflipped resolve.
    resolved: Target,
    /// Independent destination of the zoomed blit.
    proof: Target,
}
impl Print {
    /// Verify that RGBA8 supports both image processing and four-sample rendering.
    pub(super) fn supported(caps: &ComArc<IGpuCapabilitiesAbi>) -> Result<bool> {
        let row = caps.format(RGBA, GpuTextureDimension::D2, 1).into_result()?;
        let ms = caps.format(RGBA, GpuTextureDimension::D2, 4).into_result()?;
        Ok([row.blit_src, row.blit_dst, row.mip_generation, row.copy_dst, ms.attachment, ms.blit_src]
            .into_iter()
            .all(|s| s != GpuSupport::Unsupported))
    }
    /// Queue the pitched unpack, then generate the rest of the mip pyramid.
    pub(super) fn new(d: &mut Window, g: &Group) -> Result<Self> {
        let mut paper = Target::new(
            d,
            SIZE,
            &[(COLOR, RGBA)],
            4,
            RenderGroupPermissions {
                allow_transfers: true,
                ..color_permissions(1)
            },
        )?;
        let group = &paper.group;
        let data = artwork();
        let buffer = group.buffer(
            &mut d.encoder().into_result()?,
            GpuBufferUsage::COPY_SRC,
            GpuBufferUpdate::Static,
            data.len(),
            Some(data),
        )?;
        let texture = GpuTextureDesc {
            mip_count: 5,
            usage: GpuTextureUsage::SAMPLED | GpuTextureUsage::COPY_DST | GpuTextureUsage::COPY_SRC,
            ..GpuTextureDesc::sampled_2d(SIZE, RGBA, GpuBufferUpdate::Device)
        };
        let mut ink = group.texture(&mut d.encoder().into_result()?, texture, None)?;
        let layout = GpuImageLayout {
            offset: OFFSET as u64,
            ..GpuImageLayout::tightly_packed(PITCH as u64, SIZE.height as u32)?
        };
        let region = GpuTextureRegion {
            mip: 0,
            x: 0,
            y: 0,
            z: 0,
            width: SIZE.width as u32,
            height: SIZE.height as u32,
            depth: 1,
        };
        let mut transfer = d.transfer().into_result()?;
        let upload = transfer
            .copy_buffer_to_texture_result(buffer.as_com_ref(), layout, ink.as_com_mut(), region)
            .into_result()?;
        check_outcome(&upload, "unpack poster")?;
        let levels = transfer.generate_mipmaps_result(ink.as_com_mut(), 0, 4).into_result()?;
        check_outcome(&levels, "generate poster mipmaps")?;
        paper.pending.extend([upload, levels]);
        let params = Params::new(d, group, GpuShaderStage::Vertex)?;
        let sampler = GpuShaderBinding {
            stage: GpuShaderStage::Fragment,
            slot: 0,
            kind: GpuBindingKind::SampledTexture(GpuSampledType::FLOAT_2D),
        };
        let pipeline = group.pipeline(
            &mut d.encoder().into_result()?,
            SHEET,
            PipelineDesc {
                bindings: vec![params.binding(), sampler],
                ..Default::default()
            },
        )?;
        let linear = GpuSamplerDesc {
            min_filter: GpuFilter::Linear,
            mag_filter: GpuFilter::Linear,
            ..Default::default()
        };
        let trilinear = group.sampler(
            &mut d.encoder().into_result()?,
            GpuSamplerDesc {
                mipmap_filter: GpuMipmapFilter::Linear,
                ..linear
            },
        )?;
        Ok(Self {
            paper,
            params,
            pipeline,
            ink,
            trilinear,
            linear: g.sampler(&mut d.encoder().into_result()?, linear)?,
            image: None,
            show: Screen::new(d, g, SHOW, &[GpuSampledType::FLOAT_2D], Default::default())?,
            resolved: Target::new(d, SIZE, &[(COLOR, RGBA)], 1, color_permissions(1))?,
            proof: Target::new(d, SIZE, &[(COLOR, RGBA)], 1, color_permissions(1))?,
        })
    }
    /// Resolve at identical dimensions before selecting a rectangular crop.
    pub(super) fn prepare(&mut self, d: &mut Window, g: &Group, c: &Controls, stage: Rect, invocation: u64) -> Result<()> {
        let mut params = settings(c, stage);
        self.show.params.set(d, params)?;
        params[3] = c.angle.sin();
        self.params.set(d, params)?;
        let pass = GpuPassInfo::color(SIZE, invocation, 1, [0.08, 0.14, 0.19, 1.]);
        self.paper.submit(d, pass, |d, v| {
            d.bind_pipeline(v.as_com_mut(), self.pipeline.as_com_ref()).into_result()?;
            self.params.bind(d, v)?;
            let view = GpuTextureView { mip_count: 5, ..Default::default() };
            d.bind_texture(
                v.as_com_mut(),
                GpuShaderStage::Fragment,
                0,
                self.ink.as_com_ref(),
                view,
                self.trilinear.as_com_ref(),
            )
            .into_result()?;
            d.draw(v.as_com_mut(), 6, 1, 0).into_result()?;
            Ok(())
        })?;
        let mut targets = d.targets().into_result()?;
        let mut blit = |src: &Target, dst: &Target, region| -> Result<Work> {
            let work = targets
                .blit_result(src.group.surface.as_com_ref(), dst.group.surface.as_com_ref(), region)
                .into_result()?;
            check_outcome(&work, "blit poster")?;
            Ok(work)
        };
        let full = gpu::rect(SIZE);
        let resolve = GpuBlit {
            src: COLOR,
            dst: COLOR,
            src_rect: full,
            dst_rect: full,
            flip_x: false,
            flip_y: false,
            filter: GpuFilter::Nearest,
        };
        let work = blit(&self.paper, &self.resolved, resolve)?;
        self.paper.pending.push_back(work);
        let x = (c.value * c.value * 136.) as i32;
        let y = x * 5 / 8;
        let src_rect = Rect {
            x,
            y,
            width: SIZE.width - 2 * x,
            height: SIZE.height - 2 * y,
        };
        let scale = GpuBlit {
            src_rect,
            flip_x: c.alternate,
            filter: GpuFilter::Linear,
            ..resolve
        };
        self.paper.pending.push_back(blit(&self.resolved, &self.proof, scale)?);
        self.image = Some(self.proof.import(d, g, 0)?);
        Ok(())
    }
    /// Display only the last immutable blit result.
    pub(super) fn draw(&self, d: &mut Device, v: &mut View) -> Result<()> {
        self.show
            .draw(d, v, &[(self.image.as_ref().ok_or(RENDER_E_STATE)?, Default::default(), &self.linear)])
    }
}
