//! Each scene owns its resources and only the active scene stays resident.
//! Window operations are recorded together with the controls. Preparation
//! adds offscreen operations to the same one-shot batch.
use super::*;
use neocogi_platform_contracts::render::source::{PipelineDesc, TargetDesc};

mod coast;
mod garden;
mod glitter;
mod materials;
mod meadow;
mod occlusion;
mod orbit;
mod picking;
mod print;
mod skinning;
mod trails;

/// Fragment input shared by the full-screen examples. The first UV is at
/// the top left regardless of the native viewport orientation.
const SCREEN: &str = r#"
  (struct Settings (params vec4))
  (uniform settings Settings fragment 0)
  (struct Screen (clip vec4 (builtin position)) (uv vec2 (location 0)))
  (vertex vs ((i u32 (builtin vertex_index))) (returns Screen)
    (let corners ((array vec2 3) (vec2 -1.0 -1.0) (vec2 3.0 -1.0) (vec2 -1.0 3.0)))
    (let p (index corners i))
    (return (Screen (vec4 p 0.9 1.0) (+ (vec2 0.5) (* p (vec2 0.5 -0.5))))))
"#;

/// The usual one-vec4 parameter block.
type Params = Uniform<4>;

/// A slot-zero block of N floats in shader order. Its upload, reflected
/// binding and bound range must all describe exactly the same bytes.
struct Uniform<const N: usize> {
    /// Same layout for both shader stages.
    buffer: Buffer,
    /// May be bound more than once, including across passes.
    page: Option<Page>,
    /// Shader that consumes slot zero.
    stage: GpuShaderStage,
}
impl<const N: usize> Uniform<N> {
    /// All Gallery blocks contain whole vec4 rows or matrix columns.
    const BYTES: usize = N * size_of::<f32>();
    /// Create a new independently updated table.
    fn new(device: &mut Window, stage: GpuShaderStage) -> Result<Self> {
        Ok(Self {
            page: None,
            buffer: gpu::buffer(
                &mut device.encoder().into_result()?,
                GpuBufferUsage::UNIFORM,
                GpuMemory::Upload,
                Self::BYTES,
                None,
            )?,
            stage,
        })
    }
    /// The pipeline's shader interface must agree with the exact block size.
    fn binding(&self) -> GpuShaderBinding {
        GpuShaderBinding {
            stage: self.stage,
            slot: 0,
            kind: GpuBindingKind::Uniform(Self::BYTES as u32),
        }
    }
    /// Update without invalidating a previously submitted frame.
    fn set(&mut self, device: &mut Window, data: [f32; N]) -> Result<()> {
        self.page = Some(gpu::upload(&mut device.encoder().into_result()?, &mut self.buffer, &gpu::floats(data))?);
        Ok(())
    }
    /// Bind within the lifetime of the current pipeline.
    fn bind(&self, device: &mut Device, view: &mut View) -> Result<()> {
        device
            .bind_uniform_buffer(
                view.as_com_mut(),
                self.stage,
                0,
                self.page.as_ref().ok_or(RENDER_E_STATE)?.as_com_ref(),
                GpuBufferRange { offset: 0, byte_len: Self::BYTES as u64 },
            )
            .into_result()?;
        Ok(())
    }
}
/// A procedural triangle, one parameter vector and up to three sampled inputs.
struct Screen {
    /// Unique shader and compatible fixed state.
    pipeline: Pipeline,
    /// Current animation and controls.
    params: Params,
}
impl Screen {
    /// Fragment source defines its sampled inputs and entry point.
    fn new(device: &mut Window, surface: &Surface, fragment: &str, textures: &[GpuSampledType], state: GpuPipelineInfo) -> Result<Self> {
        let params = Params::new(device, GpuShaderStage::Fragment)?;
        let mut bindings = vec![params.binding()];
        for (i, &ty) in textures.iter().enumerate() {
            bindings.push(GpuShaderBinding {
                stage: GpuShaderStage::Fragment,
                slot: i as u32,
                kind: GpuBindingKind::SampledTexture(ty),
            });
        }
        let desc = PipelineDesc { bindings, state, ..Default::default() };
        Ok(Self {
            pipeline: gpu::pipeline(
                &mut device.encoder().into_result()?,
                surface.as_com_ref(),
                &format!("(module {SCREEN}\n{fragment}\n)"),
                desc,
            )?,
            params,
        })
    }
    /// Texture order is exactly the order declared when creating the pipeline.
    fn draw(&self, d: &mut Device, v: &mut View, textures: &[(&Texture, GpuTextureView, &Sampler)]) -> Result<()> {
        d.bind_pipeline(v.as_com_mut(), self.pipeline.as_com_ref()).into_result()?;
        self.params.bind(d, v)?;
        for (slot, (tex, selection, sampler)) in textures.iter().enumerate() {
            d.bind_texture(
                v.as_com_mut(),
                GpuShaderStage::Fragment,
                slot as u32,
                tex.as_com_ref(),
                *selection,
                sampler.as_com_ref(),
            )
            .into_result()?;
        }
        d.draw(v.as_com_mut(), 3, 1, 0).into_result()?;
        Ok(())
    }
    /// Resolve producers within this batch. None of these images needs
    /// an intermediate public export or submission.
    fn draw_pass(&self, d: &mut Device, v: &mut View, inputs: &[(PassTexture<'_>, &Sampler)]) -> Result<()> {
        d.bind_pipeline(v.as_com_mut(), self.pipeline.as_com_ref()).into_result()?;
        self.params.bind(d, v)?;
        for (slot, (input, sampler)) in inputs.iter().enumerate() {
            input.bind(d, v, GpuShaderStage::Fragment, slot as u32, sampler)?;
        }
        d.draw(v.as_com_mut(), 3, 1, 0).into_result()?;
        Ok(())
    }
}

/// Clock, slider, toggle and display aspect for procedural fragment effects.
fn settings(c: &Controls, stage: Rect) -> [f32; 4] {
    [
        c.time + c.angle,
        c.value,
        if c.alternate { 1. } else { 0. },
        stage.width as f32 / stage.height as f32,
    ]
}

/// An unsupported feature remains a selectable entry with a visible reason.
pub(super) enum Exhibit {
    /// Animated indexed sculpture.
    Orbit(orbit::Orbit),
    /// Contours over a moving sea.
    Coast(coast::Coast),
    /// Environment reflections and 3D textures.
    Materials(materials::Materials),
    /// Depth-only pass and projected shadows.
    Garden(garden::Garden),
    /// MRT and asynchronous pixel selection.
    Picking(picking::Picking),
    /// Image transfers, multisampling and blits.
    Print(print::Print),
    /// Occlusion-mapped billboard particles.
    Glitter(glitter::Glitter),
    /// A movable comparison of cutout, coverage, blending and supersampling.
    /// Allocate its four targets together on entry to keep other scenes small.
    Meadow(Box<meadow::Meadow>),
    /// A single indexed koi animated by a vertex-stage joint palette.
    Skinning(skinning::Skinning),
    /// A single atlas gathers light from a hemisphere of directions.
    Occlusion(occlusion::Occlusion),
    /// Live feedback capture and replay.
    Trails(trails::Trails),
    /// Capability rejected before drawing.
    Unavailable(&'static str),
}
impl Exhibit {
    /// Select a live technique using the particular device's reported support.
    pub(super) fn new(d: &mut Window, surface: &Surface, caps: &ComArc<IGpuCapabilitiesAbi>, scene: Scene, attempt: &mut Attempt) -> Result<Self> {
        let supports = |feature| caps.feature(feature).into_result().map(|v| v != GpuSupport::Unsupported);
        Ok(match scene {
            Scene::Orbit if supports(GpuFeature::PrimitiveRestart)? => Self::Orbit(orbit::Orbit::new(d, surface)?),
            Scene::Orbit => Self::Unavailable("PRIMITIVE RESTART UNAVAILABLE"),
            Scene::Coast if supports(GpuFeature::DepthBias)? && supports(GpuFeature::DepthRange)? => Self::Coast(coast::Coast::new(d, surface)?),
            Scene::Coast => Self::Unavailable("DEPTH INTERVAL OR OFFSET UNAVAILABLE"),
            Scene::Materials if supports(GpuFeature::TextureSwizzle)? => Self::Materials(materials::Materials::new(d, surface)?),
            Scene::Materials => Self::Unavailable("TEXTURE SWIZZLE UNAVAILABLE"),
            Scene::Garden if supports(GpuFeature::DepthBias)? && garden::Garden::supported(caps)? => Self::Garden(garden::Garden::new(d, surface)?),
            Scene::Garden => Self::Unavailable("DEPTH COMPARISON OR BIAS UNAVAILABLE"),
            Scene::Picking if picking::Picking::supported(caps)? => Self::Picking(picking::Picking::new(d, surface)?),
            Scene::Picking => Self::Unavailable("INTEGER MRT OR STENCIL UNAVAILABLE"),
            Scene::Print if print::Print::supported(caps)? => Self::Print(print::Print::new(d, surface, attempt)?),
            Scene::Print => Self::Unavailable("RGBA8 MIPMAPS OR 4X RESOLVE UNAVAILABLE"),
            Scene::Glitter if supports(GpuFeature::Divisor)? => Self::Glitter(glitter::Glitter::new(d, surface)?),
            Scene::Glitter => Self::Unavailable("INSTANCE DIVISORS UNAVAILABLE"),
            Scene::Meadow if meadow::Meadow::supported(caps)? => Self::Meadow(Box::new(meadow::Meadow::new(d, surface)?)),
            Scene::Meadow => Self::Unavailable("MEADOW TARGETS OR ALPHA COVERAGE UNAVAILABLE"),
            Scene::Skinning => Self::Skinning(skinning::Skinning::new(d, surface)?),
            Scene::Occlusion if occlusion::Occlusion::supported(caps)? => Self::Occlusion(occlusion::Occlusion::new(d, surface)?),
            Scene::Occlusion => Self::Unavailable("DEPTH ATLAS OR COMPARISON UNAVAILABLE"),
            Scene::Trails => Self::Trails(trails::Trails::new(d, surface, supports(GpuFeature::TransformFeedback)?)?),
        })
    }
    /// Contextual hints and measured results appear below the technique name.
    pub(super) fn detail(&self) -> &str {
        match self {
            Self::Orbit(_) => "144 INSTANCES / U16 RESTART / DRAG TO ROTATE",
            Self::Coast(_) => "CHANGE TIDE TO EXPOSE ISLANDS / DRAG TO PAN",
            Self::Materials(_) => "SIX REFLECTION LEVELS / DRAG TO MOVE LIGHTS",
            Self::Garden(_) => "1024 X 1024 DEPTH / ENTER TO INSPECT SHADOW MAP",
            Self::Picking(s) => &s.label,
            Self::Print(_) => "PITCHED UPLOAD / 4X RESOLVE / DRAG TO TILT",
            Self::Glitter(_) => "1360 SPRITES / ENTER TO BYPASS OCCLUSION",
            Self::Meadow(_) => "DRAG X TO COMPARE / Y TO LIFT CAMERA / ENTER MODES",
            Self::Skinning(_) => "DRAG TO ORBIT / ENTER FOR JOINT WEIGHTS",
            Self::Occlusion(_) => "64 SHADOW MAPS / DRAG TO ORBIT / ENTER FOR AO",
            Self::Trails(s) => &s.label,
            Self::Unavailable(reason) => reason,
        }
    }
    /// Wait without advancing the animation while a pick still needs its source.
    pub(super) fn ready_to_prepare(&mut self, d: &mut Window, c: &mut Controls, attempt: &mut Attempt) -> Result<bool> {
        match self {
            Self::Picking(scene) => scene.ready_to_prepare(d, c, attempt),
            _ => Ok(true),
        }
    }

    /// A stored offscreen image becomes selectable only when presentation succeeds.
    pub(super) fn window_accepted(&mut self, d: &mut Window) -> Result<()> {
        if let Self::Picking(scene) = self {
            scene.window_accepted(d)?;
        }
        Ok(())
    }

    /// Frame updates happen before the window view is opened.
    pub(super) fn prepare(&mut self, d: &mut Window, c: &mut Controls, stage: Rect, invocation: u64, batch: &mut Batch) -> Result<()> {
        match self {
            Self::Orbit(s) => s.prepare(d, c, stage),
            Self::Trails(s) => s.prepare(d, c, stage),
            Self::Glitter(s) => s.prepare(d, c, stage, invocation, batch),
            Self::Meadow(s) => s.prepare(d, c, stage, invocation, batch),
            Self::Skinning(s) => s.prepare(d, c, stage),
            Self::Occlusion(s) => s.prepare(d, c, stage, invocation, batch),
            Self::Print(s) => s.prepare(d, c, stage, invocation, batch),
            Self::Picking(s) => s.prepare(d, c, stage, invocation, batch),
            Self::Garden(s) => s.prepare(d, c, stage, invocation, batch),
            Self::Materials(s) => s.prepare(d, c, stage),
            Self::Coast(s) => s.prepare(d, c, stage),
            Self::Unavailable(_) => Ok(()),
        }
    }
    /// Draw inside the stage viewport without overwriting the sidebar.
    pub(super) fn draw(&self, d: &mut Device, v: &mut View, c: &Controls) -> Result<()> {
        match self {
            Self::Orbit(s) => s.draw(d, v, c.alternate),
            Self::Trails(s) => s.draw(d, v),
            Self::Glitter(s) => s.draw(d, v),
            Self::Meadow(s) => s.draw(d, v, c.alternate),
            Self::Skinning(s) => s.draw(d, v),
            Self::Occlusion(s) => s.draw(d, v),
            Self::Print(s) => s.draw(d, v),
            Self::Picking(s) => s.draw(d, v),
            Self::Garden(s) => s.draw(d, v, c.alternate),
            Self::Materials(s) => s.draw(d, v),
            Self::Coast(s) => s.draw(d, v),
            Self::Unavailable(_) => Ok(()),
        }
    }
    /// Results belong to the scene generation that submitted them.
    pub(super) fn completed(&mut self, d: &mut Window, work: &Work, pass: u32, delivery: Delivery) -> Result<()> {
        if let Self::Trails(s) = self {
            s.completed(d, work, pass, delivery)?;
        }
        Ok(())
    }
}

/// A specific stored plane of an operation in the current batch.
#[derive(Clone, Copy)]
struct PassTexture<'a> {
    /// Index returned when the pass or blit was added.
    producer: u32,
    /// The role of this image in that operation.
    point: GpuAttachmentPoint,
    /// The producer must actually write this attachment.
    attachment: &'a ComArc<IRenderAttachmentAbi>,
}
impl PassTexture<'_> {
    /// Commands retain the selected attachment independently of this borrow.
    fn bind(self, d: &mut Device, v: &mut View, stage: GpuShaderStage, slot: u32, sampler: &Sampler) -> Result<()> {
        d.bind_pass_texture(
            v.as_com_mut(),
            stage,
            slot,
            self.producer,
            self.point,
            self.attachment.as_com_ref(),
            Default::default(),
            sampler.as_com_ref(),
        )
        .into_result()?;
        Ok(())
    }
}

/// Attachment storage and the exact target extent.
/// A stored version can be sampled immediately by a later pass in queue order.
struct Target {
    /// Holds the complete attachment selection.
    surface: Surface,
    /// Producer handles needed to export immutable images.
    attachments: Vec<(GpuAttachmentPoint, ComArc<IRenderAttachmentAbi>)>,
    /// All planes share these pixel dimensions.
    size: Size,
}
impl Target {
    /// Use the same storage and usage for capability queries and creation.
    /// Multisample and stencil-only planes are never bound to a sampler.
    fn plane(size: Size, format: GpuTextureFormat, samples: u32) -> GpuAttachmentDesc {
        let mut desc = GpuAttachmentDesc::color(size);
        desc.texture.format = format;
        desc.samples = samples;
        if samples > 1 || format == GpuTextureFormat::Stencil8 {
            desc.texture.usage = GpuTextureUsage::RENDER_ATTACHMENT;
        }
        desc
    }

    /// Attach full level-zero images in the supplied order.
    fn new(d: &mut Window, size: Size, planes: &[(GpuAttachmentPoint, GpuTextureFormat)], samples: u32) -> Result<Self> {
        Self::with_copy_source(d, size, planes, samples, None)
    }

    /// Expose readback only for the requested single-sample color plane.
    /// Other attachments retain their ordinary sampling or render-only usage.
    fn with_copy_source(
        d: &mut Window,
        size: Size,
        planes: &[(GpuAttachmentPoint, GpuTextureFormat)],
        samples: u32,
        copy: Option<GpuAttachmentPoint>,
    ) -> Result<Self> {
        if let Some(source) = copy
            && (samples != 1 || !matches!(source, GpuAttachmentPoint::Color(_)) || planes.iter().filter(|(point, _)| *point == source).count() != 1)
        {
            return Err(NC_E_INVALID_ARG.into());
        }
        let mut targets = d.targets().into_result()?;
        let mut attachments = Vec::new();
        let mut selection = Vec::new();
        for &(point, format) in planes {
            let mut desc = Self::plane(size, format, samples);
            if Some(point) == copy {
                desc.texture.usage = desc.texture.usage | GpuTextureUsage::COPY_SRC;
            }
            let image = targets.create_attachment(desc).into_result()?;
            attachments.push((point, image.clone()));
            selection.push((GpuAttachmentInfo { point, mip: 0, layer: 0 }, image));
        }
        let source = TargetDesc { attachments: selection }.source()?;
        let surface = targets.create_target(source.as_com_ref()).into_result()?;
        Ok(Self { surface, attachments, size })
    }
    /// Record the pass without issuing any native commands.
    fn add(&self, d: &mut Window, batch: &mut Batch, pass: GpuPassInfo, draw: impl FnOnce(&mut Device, &mut View) -> Result<()>) -> Result<u32> {
        let stream = gpu::record(&mut d.device().into_result()?, self.surface.as_com_ref(), self.size, draw)?;
        Ok(d.device()
            .into_result()?
            .add_pass(batch.as_com_mut(), self.surface.as_com_ref(), pass, stream.as_com_ref())
            .into_result()?)
    }
    /// Slot in the scene's fixed attachment selection.
    fn output(&self, producer: u32, index: usize) -> PassTexture<'_> {
        let (point, attachment) = &self.attachments[index];
        PassTexture { producer, point: *point, attachment }
    }
    /// Export this version only. A subsequent store cannot change an earlier draw.
    fn import(&self, d: &mut Window, index: usize) -> Result<Texture> {
        let image = d
            .targets()
            .into_result()?
            .completed_attachment(self.attachments[index].1.as_com_ref())
            .into_result()?;
        d.device().into_result()?.import_texture(image.as_com_ref())
    }
}

/// Accumulate light without changing destination alpha.
fn additive() -> GpuBlendState {
    GpuBlendState::equations(
        GpuBlendEquation::Add {
            src: GpuBlendFactor::One,
            dst: GpuBlendFactor::One,
        },
        GpuBlendEquation::Add {
            src: GpuBlendFactor::Zero,
            dst: GpuBlendFactor::One,
        },
    )
}
