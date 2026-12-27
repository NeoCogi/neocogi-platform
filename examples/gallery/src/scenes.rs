//! Each scene owns its resources and only the active scene stays resident.
//! Window operations are recorded together with the controls. Preparation
//! can submit offscreen work and poll earlier asynchronous results.
use super::*;
use neocogi_platform_contracts::render::source::{PipelineDesc, TargetDesc};

mod coast;
mod garden;
mod glitter;
mod materials;
mod orbit;
mod picking;
mod print;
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

/// A reflected block with a single vec4, updated by mapping one streamed slot.
struct Params {
    /// Same layout for both shader stages.
    buffer: Buffer,
    /// Shader that consumes slot zero.
    stage: GpuShaderStage,
}
impl Params {
    /// Create a new independently updated table.
    fn new(device: &mut Window, group: &Group, stage: GpuShaderStage) -> Result<Self> {
        Ok(Self {
            buffer: group.buffer(
                &mut device.encoder().into_result()?,
                GpuBufferUsage::UNIFORM,
                GpuBufferUpdate::Streamed,
                16,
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
            kind: GpuBindingKind::Uniform(16),
        }
    }
    /// Update without invalidating a previously submitted frame.
    fn set(&mut self, device: &mut Window, data: [f32; 4]) -> Result<()> {
        gpu::update(&mut device.encoder().into_result()?, &mut self.buffer, &gpu::floats(data))
    }
    /// Bind within the lifetime of the current pipeline.
    fn bind(&self, device: &mut Device, view: &mut View) -> Result<()> {
        device
            .bind_uniform_buffer(view.as_com_mut(), self.stage, 0, self.buffer.as_com_ref(), 0, 16)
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
    fn new(device: &mut Window, group: &Group, fragment: &str, textures: &[GpuSampledType], state: GpuPipelineInfo) -> Result<Self> {
        let params = Params::new(device, group, GpuShaderStage::Fragment)?;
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
            pipeline: group.pipeline(&mut device.encoder().into_result()?, &format!("(module {SCREEN}\n{fragment}\n)"), desc)?,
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
    /// Live feedback capture and replay.
    Trails(trails::Trails),
    /// Capability rejected before drawing.
    Unavailable(&'static str),
}
impl Exhibit {
    /// Select a live technique using the particular device's reported support.
    pub(super) fn new(d: &mut Window, g: &Group, caps: &ComArc<IGpuCapabilitiesAbi>, scene: Scene) -> Result<Self> {
        let supports = |feature| caps.feature(feature).into_result().map(|v| v != GpuSupport::Unsupported);
        Ok(match scene {
            Scene::Orbit if supports(GpuFeature::PrimitiveRestart)? => Self::Orbit(orbit::Orbit::new(d, g)?),
            Scene::Orbit => Self::Unavailable("PRIMITIVE RESTART UNAVAILABLE"),
            Scene::Coast if supports(GpuFeature::DepthBias)? && supports(GpuFeature::DepthRange)? => Self::Coast(coast::Coast::new(d, g)?),
            Scene::Coast => Self::Unavailable("DEPTH INTERVAL OR OFFSET UNAVAILABLE"),
            Scene::Materials if supports(GpuFeature::TextureSwizzle)? => Self::Materials(materials::Materials::new(d, g)?),
            Scene::Materials => Self::Unavailable("TEXTURE SWIZZLE UNAVAILABLE"),
            Scene::Garden if supports(GpuFeature::DepthBias)? && garden::Garden::supported(caps)? => Self::Garden(garden::Garden::new(d, g)?),
            Scene::Garden => Self::Unavailable("DEPTH COMPARISON OR BIAS UNAVAILABLE"),
            Scene::Picking if picking::Picking::supported(caps)? => Self::Picking(picking::Picking::new(d, g)?),
            Scene::Picking => Self::Unavailable("INTEGER MRT OR STENCIL UNAVAILABLE"),
            Scene::Print if print::Print::supported(caps)? => Self::Print(print::Print::new(d, g)?),
            Scene::Print => Self::Unavailable("RGBA8 MIPMAPS OR 4X RESOLVE UNAVAILABLE"),
            Scene::Glitter if supports(GpuFeature::Divisor)? => Self::Glitter(glitter::Glitter::new(d, g)?),
            Scene::Glitter => Self::Unavailable("INSTANCE DIVISORS UNAVAILABLE"),
            Scene::Trails => Self::Trails(trails::Trails::new(d, g, supports(GpuFeature::TransformFeedback)?)?),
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
            Self::Trails(s) => &s.label,
            Self::Unavailable(reason) => reason,
        }
    }
    /// Wait without advancing the animation while a pick still needs its source.
    pub(super) fn ready_to_prepare(&mut self, d: &mut Window, c: &mut Controls) -> Result<bool> {
        match self {
            Self::Picking(scene) => scene.ready_to_prepare(d, c),
            _ => Ok(true),
        }
    }

    /// A stored offscreen image becomes selectable only when presentation succeeds.
    pub(super) fn window_accepted(&mut self) {
        if let Self::Picking(scene) = self {
            scene.window_accepted();
        }
    }

    /// Release temporary imports on rejection, including failures during recording.
    pub(super) fn discard_candidate(&mut self) {
        if let Self::Picking(scene) = self {
            scene.discard_candidate();
        }
    }

    /// Frame updates happen before the window view is opened.
    pub(super) fn prepare(&mut self, d: &mut Window, g: &Group, c: &mut Controls, stage: Rect, invocation: u64) -> Result<()> {
        match self {
            Self::Orbit(s) => s.prepare(d, c, stage),
            Self::Trails(s) => s.prepare(d, c, stage),
            Self::Glitter(s) => s.prepare(d, g, c, stage, invocation),
            Self::Print(s) => s.prepare(d, g, c, stage, invocation),
            Self::Picking(s) => s.prepare(d, g, c, stage, invocation),
            Self::Garden(s) => s.prepare(d, g, c, stage, invocation),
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
            Self::Print(s) => s.draw(d, v),
            Self::Picking(s) => s.draw(d, v),
            Self::Garden(s) => s.draw(d, v, c.alternate),
            Self::Materials(s) => s.draw(d, v),
            Self::Coast(s) => s.draw(d, v),
            Self::Unavailable(_) => Ok(()),
        }
    }
    /// Results belong to the scene generation that submitted them.
    pub(super) fn completed(&mut self, d: &mut Window, g: &Group, work: &Work) -> Result<()> {
        if let Self::Trails(s) = self {
            s.completed(d, g, work)?;
        }
        Ok(())
    }
}

/// Attachment storage, matching command group and the exact target extent.
/// A stored version can be sampled immediately by a later pass in queue order.
struct Target {
    /// The group owns the complete attachment selection.
    group: Group,
    /// Producer handles needed to export immutable images.
    attachments: Vec<ComArc<IRenderAttachmentAbi>>,
    /// All planes share these pixel dimensions.
    size: Size,
    /// Observe errors on the corresponding offscreen submissions.
    pending: VecDeque<Work>,
}
impl Target {
    /// Attach full level-zero images in the supplied order.
    fn new(d: &mut Window, size: Size, planes: &[(GpuAttachmentPoint, GpuTextureFormat)], samples: u32, permissions: RenderGroupPermissions) -> Result<Self> {
        Self::with_copy_source(d, size, planes, samples, permissions, None)
    }

    /// Expose readback only for the requested single-sample color plane.
    /// Other attachments retain their ordinary sampling or render-only usage.
    fn with_copy_source(
        d: &mut Window,
        size: Size,
        planes: &[(GpuAttachmentPoint, GpuTextureFormat)],
        samples: u32,
        permissions: RenderGroupPermissions,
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
            let mut desc = GpuAttachmentDesc::color(size);
            desc.texture.format = format;
            desc.samples = samples;
            if samples > 1 || format == GpuTextureFormat::Stencil8 {
                desc.texture.usage = GpuTextureUsage::RENDER_ATTACHMENT;
            }
            if Some(point) == copy {
                desc.texture.usage = desc.texture.usage | GpuTextureUsage::COPY_SRC;
            }
            let image = targets.create_attachment(desc).into_result()?;
            attachments.push(image.clone());
            selection.push((GpuAttachmentInfo { point, mip: 0, layer: 0 }, image));
        }
        let source = TargetDesc { attachments: selection }.source()?;
        let surface = targets.create_target(source.as_com_ref()).into_result()?;
        Ok(Self {
            group: Group::new(&mut *d.host().into_result()?, surface, permissions)?,
            attachments,
            size,
            pending: VecDeque::new(),
        })
    }
    /// Resolve any earlier receipts without blocking a host animation callback.
    fn retire_pending(&mut self, d: &mut Window) -> Result<bool> {
        while let Some(work) = self.pending.front() {
            if !gpu::ready(d, work)? {
                break;
            }
            self.pending.pop_front();
        }
        Ok(self.pending.is_empty())
    }

    /// Keep receipts for delayed failures even when the following window draw is rejected.
    fn submit(&mut self, d: &mut Window, pass: GpuPassInfo, draw: impl FnOnce(&mut Device, &mut View) -> Result<()>) -> Result<()> {
        self.retire_pending(d)?;
        let stream = self.group.record(&mut *d.device().into_result()?, self.size, draw)?;
        self.pending.push_back(self.group.submit(d, pass, stream)?);
        Ok(())
    }
    /// Export this version only. A subsequent store cannot change an earlier draw.
    fn import(&self, d: &mut Window, g: &Group, index: usize) -> Result<Texture> {
        let image = d
            .targets()
            .into_result()?
            .completed_attachment(self.attachments[index].as_com_ref())
            .into_result()?;
        d.device().into_result()?.import_texture(g.resources.as_com_ref(), image.as_com_ref())
    }
}

/// Limit a color-only group to exactly the outputs used by the shader.
fn color_permissions(slots: u8) -> RenderGroupPermissions {
    RenderGroupPermissions {
        clear_color: true,
        write_color: true,
        write_resources: true,
        color_slots: slots,
        import_images: true,
        ..RenderGroupPermissions::none()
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
