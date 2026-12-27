//! Every color blit is a private typed draw. Using the ordinary sampling and
//! presentation path also works when WSI disallows a transfer destination.
//! No application group or imported texture handle is exposed by the draw.
use super::*;
use crate::gpu::{blit::Blit, resource::BlitResources};
use crate::render::source::{Bytes, PipelineDesc};
use neocogi_com_sdk::NcCopyFromBufferOffset;

/// A center at i + 0.5 maps to floor((i * n + floor(n / 2)) / d).
/// Reverse the destination index before this division for a reflected axis.
/// This avoids rounding into an adjacent ID at large source coordinates,
/// including on drivers whose native framebuffer blit uses floats.
fn program(sample: GpuSampleType) -> Vec<u8> {
    let (texture, result, linear) = match sample {
        GpuSampleType::Uint => ("texture_u32", "uvec4", ""),
        GpuSampleType::Sint => ("texture_i32", "ivec4", ""),
        _ => (
            "texture",
            "vec4",
            r#"
    (if (!= (. flags z) 0u)
      (then
        (let t (/ (+ (vec2 index2) (vec2 0.5)) (vec2 dst_size)))
        (let texel (+ (vec2 origin) (* t (vec2 span))))
        (return (sample-level image (/ texel (vec2 (dimensions image))) 0.0))))"#,
        ),
    };
    format!(
        r#"(module
  (struct Regions (src uvec4) (dst uvec4) (control uvec4))
  (uniform regions Regions fragment 0)
  ({texture} image fragment 0)
  (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
    (let corners ((array vec2 3) (vec2 (- 1.0) (- 1.0)) (vec2 3.0 (- 1.0)) (vec2 (- 1.0) 3.0)))
    (return (vec4 (index corners i) 0.5 1.0)))
  (fragment fs ((p vec4 (builtin position))) (returns {result} (location 0))
    (let origin (. (. regions src) xy))
    (let span (. (. regions src) zw))
    (let dst_size (. (. regions dst) zw))
    (let flags (. regions control))
    (let offset2 (- (uvec2 (. p xy)) (. (. regions dst) xy)))
    (let reversed (- (- dst_size (uvec2 1u)) offset2))
    (let index2 (select offset2 reversed (!= (. flags xy) (uvec2 0u))))
    {linear}
    (let mapped (/ (+ (* index2 span) (/ span (uvec2 2u))) dst_size))
    (return (load image (+ origin mapped)))))"#
    )
    .into_bytes()
}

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
    /// Compile once per device and output format using the profiled writer. A failed
    /// initialization drops the unpublished controller and all its handles.
    pub(super) fn blit_resources(&mut self, output: Option<GpuTextureFormat>) -> Result<Rc<BlitResources>, RenderError> {
        let key = output.map(|format| format.0);
        if let Some(resources) = self.resources.blits.get(&key) {
            return Ok(resources.clone());
        }
        self.resources.blits.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        let core = self.driver.core_ref().clone();
        let target = match output {
            None => SurfaceTarget::new(core, RenderSurfaceKind::Framebuffer)?,
            Some(format) => SurfaceTarget::blit(core, format),
        };
        let sample = match output.unwrap_or(GpuTextureFormat::Rgba8Unorm).info()?.class {
            GpuTextureClass::Float => GpuSampleType::Float,
            GpuTextureClass::Sint => GpuSampleType::Sint,
            GpuTextureClass::Uint => GpuSampleType::Uint,
            _ => return Err(NC_E_INVALID_ARG.into()),
        };
        let group = self.resources.create_group(
            self.identity.clone(),
            target,
            RenderGroupLimits::default(),
            RenderGroupPermissions {
                color_slots: 1,
                write_color: true,
                write_resources: true,
                import_images: true,
                ..RenderGroupPermissions::none()
            },
        )?;
        let resources = group.resources().into_result()?;
        let code = Bytes::source(program(sample));
        let mut shader = |stage, name: &[u8]| -> Result<_, RenderError> {
            let mut result = self
                .create_shader_result(resources.as_com_ref(), stage, code.as_com_ref(), NcCopyFromBufferOffset::new(0, name))
                .into_result()?;
            check_outcome(&result, "compile color blit")?;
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
                    kind: GpuBindingKind::SampledTexture(GpuSampledType {
                        dimension: GpuTextureDimension::D2,
                        sample,
                    }),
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
        let cache = Rc::new(BlitResources { group, pipeline, samplers });
        self.resources.blits.insert(key, cache.clone());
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
        self.collect_storage()?;
        if region.dst != GpuAttachmentPoint::Color(0) {
            return Err(NC_E_INVALID_ARG.into());
        }
        let surface = self.resources.surfaces.get(src)?;
        if surface.target.samples() != 1 {
            return Err(RENDER_E_UNSUPPORTED.into());
        }
        let source = stored(&self.resources, surface, region.src)?.ok_or(NC_E_NOT_FOUND)?;
        let from = B::image_format(&source);
        if from.info()?.class != GpuTextureClass::Float {
            return Err(RENDER_E_UNSUPPORTED.into());
        }
        let extent = B::image_size(&source);
        let size = self.synchronize()?;
        let (_, blit) = ColorInit::blit(source, extent, None, size, [from, GpuTextureFormat::Rgba8Unorm], region)?;
        if self.driver.window_info(size)?.window_blit == GpuSupport::Unsupported {
            return Err(RENDER_E_UNSUPPORTED.into());
        }
        // Native packets retain charges for each private import independently
        // of public receipts. Reclaim completed packets before charging again,
        // even when a full account would prevent reaching the next frame.
        self.driver.retire().map_err(failure)?;
        let cache = self.blit_resources(None)?;
        let block = self.blit_block(blit, &cache, size);
        // A failed recording may have dropped the last live frame handle.
        self.render.discard_dropped_frame();
        let stream = ComArc::try_new(Transfer { block: block? })?;
        Ok((GpuPassInfo::window(size, 1, 1, [0.; 4]), stream))
    }

    /// The host may copy private attachments. Import only into the private
    /// controller and charge its own quotas for the exact sampled version.
    pub(super) fn blit_block(&mut self, blit: Blit<B::Image>, cache: &BlitResources, size: Size) -> Result<ComBox<IRenderViewBlockAbi>, RenderError> {
        let resources = cache.group.resources().into_result()?;
        let d = blit.region.dst_rect;
        let data = Bytes::source(blit.uniforms());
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
        let imported = self.resources.import_texture(
            self.identity.clone(),
            domain,
            &TextureRecord::Native {
                image: blit.source,
                usage: GpuTextureUsage::SAMPLED,
            },
        )?;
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

/// Render-only swapchains have no transfer source. Keep the user's
/// attachment immutable while the final fullscreen draw presents it.
#[cfg(any(feature = "wgpu", feature = "vulkan"))]
impl<B: NativeResources, D: Driver<B>> Device<B, D> {
    /// Prepare both passes before execution and retain the exact input
    /// blocks across the private program's compiler and writer callbacks.
    pub(in crate::gpu::endpoint) fn present_intermediate(
        &mut self,
        size: Size,
        render: D::Prepared,
        image: &Rc<B::Image>,
        originals: &[Rc<Block<B>>],
        capture: Option<&mut WindowCapture<D::Fence>>,
    ) -> Result<(), RenderError> {
        let rect = Rect {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
        };
        let point = GpuAttachmentPoint::Color(0);
        let region = GpuBlit {
            src: point,
            dst: point,
            src_rect: rect,
            dst_rect: rect,
            flip_x: false,
            flip_y: false,
            filter: GpuFilter::Nearest,
        };
        self.driver.retire().map_err(failure)?;
        let cache = self.blit_resources(None)?;
        // The private import charges the full color allocation to the
        // device's blit group, even for a tiny capture rectangle.
        let block = self.blit_block(Blit { source: image.clone(), region }, &cache, size);
        self.render.discard_dropped_frame();
        let snapshots = [self.resources.block_snapshot(block?.as_com_ref())?];
        let batch = ValidatedBlocks::present(&snapshots, self.driver.core_ref())?;
        if !D::VALIDATES_WINDOW_SIZE {
            check_window_extent(
                size,
                self.driver.window_size(&self.extent)?,
                "window drawable size changed before intermediate rendering",
            )?;
        }
        batch.recheck()?;
        let frame = FrameInfo::try_new_float(Dimensioni::new(size.width, size.height), [0.; 4]).map_err(|_| NC_E_INVALID_ARG)?;
        let presentation = self.driver.prepare(frame, batch, None, None)?;
        let current = self.driver.window_info(size)?;
        if current.window_capture != GpuSupport::Emulated || current.colors[0] != ComOption::Some(GpuTargetFormat::Texture(B::image_format(image))) {
            return Err(RENDER_E_UNSUPPORTED.into());
        }
        for block in originals {
            block.admit().map_err(preparation_error)?;
        }
        // No callbacks or acquisitions occur between the original pass
        // and its readback. Only the presentation draw acquires an image.
        self.driver.execute(render, None)?.ok_or(RENDER_E_BACKEND)?;
        let copy = capture
            .map(|out| {
                let fence = self.driver.read_pixels(image, out.read).map_err(failure)?;
                Ok::<_, RenderError>((out, fence))
            })
            .transpose()?;
        self.driver.execute(presentation, None).map_err(|mut error| {
            // Even a failed acquisition is too late to replay the user pass.
            if error.status == RENDER_E_WINDOW_RETRY {
                error.status = RENDER_E_BACKEND;
                return error.context("window acquisition after intermediate rendering");
            }
            error
        })?;
        if let Some((out, fence)) = copy {
            out.fence = Some(fence);
        }
        Ok(())
    }
}
