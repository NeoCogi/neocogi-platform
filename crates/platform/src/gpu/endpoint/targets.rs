//! Explicit offscreen passes share the device's recording, preparation,
//! execution and completion queue. A failed pass leaves the old image live.
use super::*;
use crate::gpu::resource::attachment;
use neocogi_com_sdk::ComOption;
mod present;

/// Validated commands and attachment operations for a single color slot.
struct ColorPass {
    /// Stream metadata. The packed clear is unused by explicit passes.
    info: RenderInfo,
    /// Full precision initialization consumed by the chosen driver.
    frame: FrameInfo,
    /// Whether the previous stored version needs to be copied.
    load: GpuLoad,
    /// Determines visibility of the completed version.
    store: GpuStore,
}

/// Validate the envelope before reading any stream blocks. The RGBA8
/// destination is new, so a DontCare load explicitly initializes to zero.
fn color_pass(pass: GpuPassInfo, info: GpuTargetInfo, initialized: bool) -> Result<ColorPass, NcStatus> {
    let render = RenderInfo {
        size: pass.size,
        invocation: pass.invocation,
        block_count: pass.block_count,
        clear: 0,
    };
    prepared::validate_info(render)?;
    if pass.size != info.size || !matches!(pass.depth, ComOption::None) || !matches!(pass.stencil, ComOption::None) {
        return Err(NC_E_INVALID_ARG);
    }
    let [ComOption::Some(color), ComOption::None, ComOption::None, ComOption::None] = pass.colors else {
        return Err(NC_E_INVALID_ARG);
    };
    if !matches!(color.store, GpuStore::Store | GpuStore::Discard) {
        return Err(NC_E_INVALID_ARG);
    }
    let rgba = match color.load {
        GpuLoad::Clear => {
            let GpuClearColor::Float(clear) = color.clear else {
                return Err(NC_E_INVALID_ARG);
            };
            clear
        }
        GpuLoad::Load if !initialized => return Err(RENDER_E_STATE),
        GpuLoad::Load | GpuLoad::DontCare => [0.; 4],
        _ => return Err(NC_E_INVALID_ARG),
    };
    let frame = FrameInfo::try_new_float(Dimensioni::new(pass.size.width, pass.size.height), rgba).map_err(|_| NC_E_INVALID_ARG)?;
    Ok(ColorPass {
        info: render,
        frame,
        load: color.load,
        store: color.store,
    })
}
/// The window has no history. Both color and depth must be initialized
/// before first use, and presentation consumes the stored color exactly once.
pub(super) fn window_pass(mut pass: GpuPassInfo) -> Result<(RenderInfo, FrameInfo), NcStatus> {
    let ComOption::Some(depth) = pass.depth else { return Err(NC_E_INVALID_ARG) };
    pass.depth = ComOption::None;
    let ColorPass { info, frame, store, .. } = color_pass(pass, attachment::color_info(pass.size), false)?;
    if store != GpuStore::Store || depth.store != GpuStore::Discard {
        return Err(NC_E_INVALID_ARG);
    }
    let clear = match depth.load {
        GpuLoad::Clear => depth.clear,
        GpuLoad::DontCare => 1.,
        GpuLoad::Load => return Err(RENDER_E_STATE),
        _ => return Err(NC_E_INVALID_ARG),
    };
    Ok((info, frame.with_clear_depth(clear).map_err(|_| NC_E_INVALID_ARG)?))
}

/// Host transfers operate on a stored image even when the group cannot
/// sample it. A resize leaves the previous export intact but invalidates
/// the surface as a transfer source until its new extent is initialized.
fn stored<B: NativeResources>(resources: &ResourceManager<B>, record: &SurfaceRecord<B>) -> Result<Option<Rc<B::Image>>, NcStatus> {
    if let Some(target) = &record.target.selection {
        return Ok(resources.images.contents(&target.color)?.image.clone());
    }
    let size = record.image_size.ok_or(RENDER_E_UNSUPPORTED)?;
    let image = record.completed.as_ref().map(|handle| resources.texture(handle.as_com_ref())).transpose()?;
    if image.as_ref().is_some_and(|image| B::image_size(image) != size) {
        return Err(RENDER_E_STATE);
    }
    Ok(image)
}

/// No output is observable until the renderer has accepted all work,
/// serviced retirement, and established a real queue completion point.
fn execute_offscreen<B: NativeResources, D: Driver<B>>(
    driver: &mut D,
    frame: FrameInfo,
    blocks: ValidatedBlocks<'_, B>,
    init: Option<ColorInit<B::Image>>,
    #[cfg(all(feature = "glow", any(test, feature = "test-support")))] last_pixels: &mut Vec<u8>,
) -> Result<(Rc<B::Image>, D::Fence), RenderError> {
    let prepared = driver.prepare(frame, blocks, init)?;
    let image = driver
        .execute(
            prepared,
            None,
            #[cfg(all(feature = "glow", any(test, feature = "test-support")))]
            last_pixels,
        )?
        .ok_or(RENDER_E_BACKEND)?;
    driver.retire().map_err(failure)?;
    Ok((image, driver.fence().map_err(failure)?))
}
impl<B: NativeResources, D: Driver<B>> IRenderTargets for Device<B, D> {
    fn create_attachment(&mut self, desc: GpuAttachmentDesc) -> ComResult<ComArc<IRenderAttachmentAbi>, NcStatus> {
        self.collect();
        self.resources.attachment(self.identity.clone(), desc, &self.limits).into()
    }
    fn create_target(&mut self, source: ComRef<'_, IRenderTargetSourceAbi>) -> ComResult<ComArc<IRenderSurfaceAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.collect();
            let selected = self.resources.select_target(source);
            self.collect();
            let selected = selected?;
            let size = selected.info.size;
            let target = SurfaceTarget::explicit(self.driver.core_ref().clone(), selected);
            self.resources.register_surface(self.identity.clone(), target, Some(size))
        })
    }
    fn target_info(&mut self, target: ComRef<'_, IRenderSurfaceAbi>) -> ComResult<GpuTargetInfo, NcStatus> {
        ComResult::from_fn(|| {
            let record = self.resources.surfaces.get(target)?;
            if let Some(selected) = &record.target.selection {
                return Ok(selected.info);
            }
            if let Some(size) = record.image_size {
                return Ok(attachment::color_info(size));
            }
            let size = self.driver.window_size(&self.extent).map_err(|e| e.status)?;
            self.driver.window_info(size)
        })
    }
    fn completed_attachment(&mut self, attachment: ComRef<'_, IRenderAttachmentAbi>) -> ComResult<ComArc<ITextureAbi>, NcStatus> {
        ComResult::from_fn(|| {
            // An export can be repeated without submitting more frames.
            // Prune expired public registrations before allocating another.
            self.resources.textures.retain(|_, v| v.strong_count() != 0);
            let id = self.resources.attachments.get(attachment)?;
            let contents = self.resources.images.contents(id)?;
            if !contents.desc.texture.usage.contains(GpuTextureUsage::SAMPLED) {
                return Err(RENDER_E_PERMISSION);
            }
            let image = contents.image.clone().ok_or(NC_E_NOT_FOUND)?;
            self.resources.register_texture(self.identity.clone(), image)
        })
    }
    fn image_info(&mut self, image: ComRef<'_, ITextureAbi>) -> ComResult<GpuTextureDesc, NcStatus> {
        ComResult::from_fn(|| {
            let image = self.resources.texture(image)?;
            Ok(GpuTextureDesc::sampled_2d(
                B::image_size(&image),
                GpuTextureFormat::Rgba8Unorm,
                GpuBufferUpdate::Device,
            ))
        })
    }
    fn blit_result(
        &mut self,
        src: ComRef<'_, IRenderSurfaceAbi>,
        dst: ComRef<'_, IRenderSurfaceAbi>,
        blit: GpuBlit,
    ) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.collect();
        self.work
            .issue(&self.success, || {
                self.render.require_idle()?;
                let source = stored(&self.resources, self.resources.surfaces.get(src)?)?.ok_or(NC_E_NOT_FOUND)?;
                let destination = self.resources.surfaces.get(dst)?;
                let size = destination.image_size.ok_or(RENDER_E_UNSUPPORTED)?;
                let surface = destination.target.clone();
                // A resized destination has no initialized pixels in its new extent.
                let previous = match stored(&self.resources, destination) {
                    Err(RENDER_E_STATE) => None,
                    value => value?,
                };
                let source_size = B::image_size(&source);
                let init = ColorInit::blit(source, source_size, previous, size, blit)?;
                if !self.sampled_formats.blit || size.width as u32 > self.limits.max_render_width || size.height as u32 > self.limits.max_render_height {
                    return Err(RENDER_E_UNSUPPORTED.into());
                }
                self.driver.retire().map_err(failure)?;
                let blocks = ValidatedBlocks::new(&[], self.driver.core_ref(), SubmissionTarget::Exact(&surface))?;
                let write = surface
                    .selection
                    .as_ref()
                    .map(|target| self.resources.images.contents_mut(&target.color)?.write())
                    .transpose()?;
                let frame = FrameInfo::try_new_float(Dimensioni::new(size.width, size.height), [0.; 4]).map_err(|_| NC_E_INVALID_ARG)?;
                let (image, fence) = execute_offscreen(
                    &mut self.driver,
                    frame,
                    blocks,
                    Some(init),
                    #[cfg(all(feature = "glow", any(test, feature = "test-support")))]
                    &mut self.last_pixels,
                )?;
                if let Some(write) = write {
                    write.accept(&image, GpuStore::Store);
                } else {
                    let handle = self.resources.register_texture(self.identity.clone(), image.clone())?;
                    self.resources.surfaces.get_mut(dst)?.completed = Some(handle);
                }
                Ok(transfer::SubmissionFence::rendered(fence, image))
            })
            .into()
    }

    fn read_pixels_result(
        &mut self,
        src: ComRef<'_, IRenderSurfaceAbi>,
        point: GpuAttachmentPoint,
        rect: Rect,
        layout: GpuImageLayout,
    ) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.collect();
        self.work
            .issue_result(&self.success, |retained| {
                self.render.require_idle()?;
                let surface = self.resources.surfaces.get(src)?;
                if point != GpuAttachmentPoint::Color(0) {
                    return Err(NC_E_INVALID_ARG.into());
                }
                let image = stored(&self.resources, surface)?.ok_or(NC_E_NOT_FOUND)?;
                let read = crate::gpu::readback::PixelRead::new(B::image_size(&image), rect, layout)?;
                if read.len > MAX_IMAGE_BYTES.saturating_sub(retained) {
                    return Err(RENDER_E_BUSY.into());
                }
                let result = transfer::Readback::Pixels(crate::gpu::resource::zeroed(read.len)?);
                self.driver.retire().map_err(failure)?;
                let fence = self.driver.read_pixels(&image, read).map_err(failure)?;
                Ok((transfer::SubmissionFence::rendered(fence, image), Some(result)))
            })
            .into()
    }
    fn submit_result(
        &mut self,
        target: ComRef<'_, IRenderSurfaceAbi>,
        pass: GpuPassInfo,
        stream: ComRef<'_, IRenderStreamAbi>,
    ) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.collect();
        let result = self.work.issue(&self.success, || {
            self.render.require_idle()?;
            let surface = self.resources.surfaces.get(target)?.target.clone();
            let selection = surface.selection.as_ref().ok_or(NC_E_INVALID_ARG)?;
            let initialized = self.resources.images.contents(&selection.color)?.image.is_some();
            let ColorPass { info, frame, load, store } = color_pass(pass, selection.info, initialized)?;
            let mut submission = Submission::new(&mut self.render.prepared);
            submission.read(info, stream, &self.resources)?;
            self.resources.remove_dropped_handles();
            let blocks = submission.validate(self.driver.core_ref(), SubmissionTarget::Exact(&surface))?;
            self.driver.retire().map_err(failure)?;
            blocks.recheck()?;
            // Snapshot only the old image, never the storage owner. The
            // pending destination remains private until all issue checks pass.
            let contents = self.resources.images.contents_mut(&selection.color)?;
            let previous = if load == GpuLoad::Load {
                Some(contents.image.clone().ok_or(RENDER_E_STATE)?)
            } else {
                None
            };
            let write = contents.write()?;
            let init = previous.map(|image| ColorInit { previous: Some(image), blit: None });
            let (image, fence) = execute_offscreen(
                &mut self.driver,
                frame,
                blocks,
                init,
                #[cfg(all(feature = "glow", any(test, feature = "test-support")))]
                &mut self.last_pixels,
            )?;
            write.accept(&image, store);
            Ok(transfer::SubmissionFence::rendered(fence, image))
        });
        // Provider calls may drop the final handles. Release the temporary
        // snapshot set and collect its weak registrations even on a short read.
        self.collect_submitted();
        result.into()
    }
}

#[cfg(test)]
mod tests;
