//! Explicit offscreen passes share the device's recording, preparation,
//! execution and completion queue. A failed pass leaves the old image live.
use super::*;
use crate::gpu::resource::attachment;
use neocogi_com_sdk::ComOption;

/// Validate the envelope before reading any stream blocks. The RGBA8
/// destination is new, so a DontCare load explicitly initializes to zero.
fn color_pass(pass: GpuPassInfo, info: GpuTargetInfo, initialized: bool) -> Result<(RenderInfo, GpuLoad, GpuStore), NcStatus> {
    let mut render = RenderInfo {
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
    match color.load {
        GpuLoad::Clear => {
            let GpuClearColor::Float(clear) = color.clear else {
                return Err(NC_E_INVALID_ARG);
            };
            if !clear.iter().all(|v| v.is_finite()) {
                return Err(NC_E_INVALID_ARG);
            }
            render.clear = u32::from_le_bytes(clear.map(|v| (v.clamp(0., 1.) * 255.).round() as u8));
        }
        GpuLoad::DontCare => {}
        GpuLoad::Load if !initialized => return Err(RENDER_E_STATE),
        GpuLoad::Load => {}
        _ => return Err(NC_E_INVALID_ARG),
    }
    Ok((render, color.load, color.store))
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
            record.image_size.map(attachment::color_info).ok_or(RENDER_E_UNSUPPORTED)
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
                // Host authority is independent of sampled and copy export rights.
                let image = if let Some(target) = &surface.target.selection {
                    self.resources.images.contents(&target.color)?.image.clone().ok_or(NC_E_NOT_FOUND)?
                } else {
                    let size = surface.image_size.ok_or(RENDER_E_UNSUPPORTED)?;
                    let image = self.resources.texture(surface.completed.as_ref().ok_or(NC_E_NOT_FOUND)?.as_com_ref())?;
                    if B::image_size(&image) != size {
                        return Err(RENDER_E_STATE.into());
                    }
                    image
                };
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
            let (info, load, store) = color_pass(pass, selection.info, initialized)?;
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
            let prepared = self.driver.prepare(info, blocks, previous)?;
            let image = self
                .driver
                .execute(
                    prepared,
                    #[cfg(all(feature = "glow", any(test, feature = "test-support")))]
                    &mut self.last_pixels,
                )?
                .ok_or(RENDER_E_BACKEND)?;
            self.driver.retire().map_err(failure)?;
            let fence = self.driver.fence().map_err(failure)?;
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
