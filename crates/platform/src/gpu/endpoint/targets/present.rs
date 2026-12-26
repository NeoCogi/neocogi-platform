//! A window blit is one trusted draw. Using the ordinary sampling and
//! presentation path also works when WSI disallows a transfer destination.
//! No application group or imported texture handle is exposed by the draw.
use super::*;
use crate::gpu::{blit::Blit, resource::WindowBlit};
use crate::render::source::{Bytes, PipelineDesc};
use neocogi_com_sdk::NcCopyFromBufferOffset;

/// Source and destination edges are measured in pixels. The fragment
/// position already uses the renderer's top-left pixel-center convention.
/// Sample level zero explicitly, independently of the scaling ratio.
const PROGRAM: &[u8] = br#"(module
  (struct Regions (src vec4) (dst vec4) (extent vec4))
  (uniform regions Regions fragment 0)
  (texture image fragment 0)
  (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
    (let corners ((array vec2 3) (vec2 (- 1.0) (- 1.0)) (vec2 3.0 (- 1.0)) (vec2 (- 1.0) 3.0)))
    (return (vec4 (index corners i) 0.5 1.0)))
  (fragment fs ((p vec4 (builtin position))) (returns vec4 (location 0))
    (let t (/ (- (. p xy) (. (. regions dst) xy)) (. (. regions dst) zw)))
    (let texel (+ (. (. regions src) xy) (* t (. (. regions src) zw))))
    (return (sample-level image (/ texel (. (. regions extent) xy)) 0.0))))"#;

#[com_object(persist = false, interfaces(IRenderStream))]
/// Only the private transfer block may participate in this submission.
struct Transfer {
    /// The native image and uniforms are retained by the sealed block.
    block: ComBox<IRenderViewBlockAbi>,
}
impl IRenderStream for Transfer {
    fn view(&self, _: u64, index: u32) -> ComResult<ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        if index == 0 {
            ComResult::Ok(self.block.as_com_ref())
        } else {
            ComResult::Err(NC_E_INVALID_ARG)
        }
    }
}

impl<B: NativeResources, D: Driver<B>> Device<B, D> {
    /// Compile once per device using its own profiled writer. A failed
    /// initialization drops the unpublished controller and all its handles.
    fn window_blit_resources(&mut self) -> Result<Rc<WindowBlit>, RenderError> {
        if let Some(resources) = &self.resources.window_blit {
            return Ok(resources.clone());
        }
        let window = self.create_surface(RenderSurfaceDesc::Framebuffer).into_result()?;
        let group = self
            .create_group(
                RenderGroupLimits::default(),
                window.as_com_ref(),
                RenderGroupPermissions {
                    color_slots: 1,
                    write_color: true,
                    write_resources: true,
                    import_images: true,
                    ..RenderGroupPermissions::none()
                },
            )
            .into_result()?;
        let resources = group.resources().into_result()?;
        let code = Bytes::source(PROGRAM.to_vec());
        let mut shader = |stage, name: &[u8]| -> Result<_, RenderError> {
            let mut result = self
                .create_shader_result(resources.as_com_ref(), stage, code.as_com_ref(), NcCopyFromBufferOffset::new(0, name))
                .into_result()?;
            check_outcome(&result, "compile window blit")?;
            Ok(result.take_shader().into_result()?)
        };
        let vs = shader(GpuShaderStage::Vertex, b"vs")?;
        let fs = shader(GpuShaderStage::Fragment, b"fs")?;
        let desc = PipelineDesc {
            bindings: vec![
                GpuShaderBinding {
                    stage: GpuShaderStage::Fragment,
                    slot: 0,
                    kind: GpuBindingKind::Uniform(48),
                },
                GpuShaderBinding {
                    stage: GpuShaderStage::Fragment,
                    slot: 0,
                    kind: GpuBindingKind::SampledTexture(GpuSampledType::FLOAT_2D),
                },
            ],
            ..PipelineDesc::default()
        }
        .source()?;
        let pipeline = self
            .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
            .into_result()?;
        let mut sampler = |filter| {
            self.create_sampler(
                resources.as_com_ref(),
                GpuSamplerDesc {
                    min_filter: filter,
                    mag_filter: filter,
                    ..Default::default()
                },
            )
            .into_result()
        };
        let samplers = [sampler(GpuFilter::Nearest)?, sampler(GpuFilter::Linear)?];
        let cache = Rc::new(WindowBlit { group, pipeline, samplers });
        self.resources.window_blit = Some(cache.clone());
        Ok(cache)
    }

    /// Authenticate the version before obtaining the drawable extent.
    /// Later ordinary window validation rechecks the size before acquisition.
    pub(in crate::gpu::endpoint) fn prepare_window_blit(
        &mut self,
        src: ComRef<'_, IRenderSurfaceAbi>,
        region: GpuBlit,
    ) -> Result<(GpuPassInfo, ComArc<IRenderStreamAbi>), RenderError> {
        self.render.require_idle()?;
        self.collect();
        if region.dst != GpuAttachmentPoint::Color(0) {
            return Err(NC_E_INVALID_ARG.into());
        }
        let source = stored(&self.resources, self.resources.surfaces.get(src)?, region.src)?.ok_or(NC_E_NOT_FOUND)?;
        if B::image_format(&source).info()?.class != GpuTextureClass::Float {
            return Err(RENDER_E_UNSUPPORTED.into());
        }
        let extent = B::image_size(&source);
        let size = self.synchronize()?;
        let init = ColorInit::blit(source, extent, None, size, region)?;
        let blit = init.blit.ok_or(NC_E_INVALID_ARG)?;
        if self.driver.window_info(size)?.window_blit == GpuSupport::Unsupported {
            return Err(RENDER_E_UNSUPPORTED.into());
        }
        // Native packets retain charges for each private import independently
        // of public receipts. Reclaim completed packets before charging again,
        // even when a full account would prevent reaching the next frame.
        self.driver.retire().map_err(failure)?;
        let block = self.window_blit_block(blit, extent, size);
        // A failed recording may have dropped the last live frame handle.
        self.render.discard_dropped_frame();
        let stream = ComArc::try_new(Transfer { block: block? })?;
        Ok((GpuPassInfo::window(size, 1, 1, [0.; 4]), stream))
    }

    /// The host may copy private attachments. Import only into the private
    /// controller and charge its own quotas for the exact sampled version.
    fn window_blit_block(&mut self, blit: Blit<B::Image>, extent: Size, size: Size) -> Result<ComBox<IRenderViewBlockAbi>, RenderError> {
        let cache = self.window_blit_resources()?;
        let resources = cache.group.resources().into_result()?;
        let [x, y, right, bottom] = blit.source_edges();
        let d = blit.region.dst_rect;
        let bytes = [x, y, right - x, bottom - y, d.x, d.y, d.width, d.height, extent.width, extent.height, 0, 0]
            .into_iter()
            .flat_map(|n| (n as f32).to_le_bytes())
            .collect();
        let data = Bytes::source(bytes);
        let uniform = self
            .create_buffer(
                resources.as_com_ref(),
                GpuBufferDesc {
                    byte_len: 48,
                    usage: GpuBufferUsage::UNIFORM,
                    update: GpuBufferUpdate::Static,
                },
                ComOption::Some(data.as_com_ref()),
            )
            .into_result()?;
        let domain = self.resources.resource_group(resources.as_com_ref())?;
        let imported = self.resources.import_texture(self.identity.clone(), domain, blit.source)?;
        let sampler = &cache.samplers[usize::from(blit.region.filter == GpuFilter::Linear)];
        let mut frame = self.begin_frame().into_result()?;
        let full = Rect {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
        };
        let mut view = self
            .begin_view(frame.as_com_mut(), RenderViewRoot { local: full, target: full }, resources.as_com_ref())
            .into_result()?;
        self.push_clip(view.as_com_mut(), d).into_result()?;
        self.bind_pipeline(view.as_com_mut(), cache.pipeline.as_com_ref()).into_result()?;
        self.bind_uniform_buffer(view.as_com_mut(), GpuShaderStage::Fragment, 0, uniform.as_com_ref(), 0, 48)
            .into_result()?;
        self.bind_texture(
            view.as_com_mut(),
            GpuShaderStage::Fragment,
            0,
            imported.as_com_ref(),
            Default::default(),
            sampler.as_com_ref(),
        )
        .into_result()?;
        self.draw(view.as_com_mut(), 3, 1, 0).into_result()?;
        self.pop(view.as_com_mut()).into_result()?;
        self.end_view(view.as_com_mut()).into_result()?;
        let block = self.take_block(frame.as_com_mut()).into_result()?;
        self.end_frame(frame.as_com_mut()).into_result()?;
        Ok(block)
    }
}

#[cfg(test)]
impl NativeDevice {
    /// Use the same transfer pass and request a crop before its only swap.
    pub(crate) fn capture_window_blit(
        &mut self,
        src: ComRef<'_, IRenderSurfaceAbi>,
        region: GpuBlit,
        crop: Rect,
    ) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.submit_window(completion::Window::Blit(src, region), ComOption::Some(crop))
    }
}
