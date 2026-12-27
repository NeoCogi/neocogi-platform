//! Explicit offscreen passes share the device's recording, preparation,
//! execution and completion queue. A failed pass leaves the old image live.
use super::*;
use crate::gpu::{blit::Aspects, resource::attachment};
use neocogi_com_sdk::ComOption;
mod depth;
mod present;
mod snapshot;
pub(super) use snapshot::Export;

/// All input images are snapshots. No head is overwritten while recording
/// and load validity is checked before invoking any stream provider.
struct ColorPass<I> {
    /// Invocation and block count for the normal submission path.
    info: RenderInfo,
    /// Window or single-color drivers consume the first clear directly.
    frame: FrameInfo,
    /// Indexed by fragment location, even for a single nonzero slot.
    init: Colors<ColorInit<I>>,
    /// Store or discard is independent for every active location.
    stores: [GpuStore; 4],
}

/// Validate all four clear lanes. Integer lanes consumed by the format
/// must fit exactly. Reuse the canonical upload conversion for packed widths.
fn clear_color(format: GpuTextureFormat, ops: GpuColorOps) -> Result<GpuClearColor, NcStatus> {
    use GpuClearColor as Color;
    let info = format.info()?;
    let n = info.components as usize;
    let clear = ops.load == GpuLoad::Clear;
    let mut scratch = [0; 16];
    let pixel = &mut scratch[..info.bytes as usize];
    match info.class {
        GpuTextureClass::Float => {
            if !clear {
                return Ok(Color::Float([0.; 4]));
            }
            let Color::Float(value) = ops.clear else { return Err(NC_E_INVALID_ARG) };
            if !value.iter().all(|v| v.is_finite()) {
                return Err(NC_E_INVALID_ARG);
            }
            Ok(Color::Float(value))
        }
        GpuTextureClass::Sint => {
            if !clear {
                return Ok(Color::Sint([0; 4]));
            }
            let Color::Sint(value) = ops.clear else { return Err(NC_E_INVALID_ARG) };
            encode_pixels(PixelSlice::I32(&value[..n]), format, pixel)?;
            Ok(Color::Sint(value))
        }
        GpuTextureClass::Uint => {
            if !clear {
                return Ok(Color::Uint([0; 4]));
            }
            let Color::Uint(value) = ops.clear else { return Err(NC_E_INVALID_ARG) };
            encode_pixels(PixelSlice::U32(&value[..n]), format, pixel)?;
            Ok(Color::Uint(value))
        }
        _ => Err(NC_E_INVALID_ARG),
    }
}

/// Validate presence, initialization and typed values for every attachment.
/// DontCare is initialized to zero to protect untouched pixels.
fn color_pass<I>(pass: GpuPassInfo, info: GpuTargetInfo, mut previous: Images<I>) -> Result<ColorPass<I>, NcStatus> {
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
    let mut init: Colors<ColorInit<I>> = Default::default();
    let mut stores = [GpuStore::Discard; 4];
    let mut frame = None;
    for (i, (format, ops)) in info.colors.into_iter().zip(pass.colors).enumerate() {
        let (format, color) = match (format, ops) {
            (ComOption::None, ComOption::None) => continue,
            (ComOption::Some(GpuTargetFormat::Texture(format)), ComOption::Some(color)) => (format, color),
            _ => return Err(NC_E_INVALID_ARG),
        };
        if !matches!(color.store, GpuStore::Store | GpuStore::Discard) {
            return Err(NC_E_INVALID_ARG);
        }
        let previous = match color.load {
            GpuLoad::Clear | GpuLoad::DontCare => None,
            GpuLoad::Load if info.samples != 1 => return Err(RENDER_E_UNSUPPORTED),
            GpuLoad::Load => Some(previous[i].take().ok_or(RENDER_E_STATE)?),
            _ => return Err(NC_E_INVALID_ARG),
        };
        let clear = clear_color(format, color)?;
        let primary = match clear {
            GpuClearColor::Float(v) => v,
            _ => [0.; 4],
        };
        let checked = FrameInfo::try_new_float(Dimensioni::new(pass.size.width, pass.size.height), primary).map_err(|_| NC_E_INVALID_ARG)?;
        frame.get_or_insert(checked);
        init[i] = Some(ColorInit { format, clear, previous });
        stores[i] = color.store;
    }
    // The ordinary frame also supplies dimensions for depth-only work.
    if frame.is_none() && (matches!(info.depth, ComOption::Some(_)) || matches!(info.stencil, ComOption::Some(_))) {
        frame = Some(FrameInfo::try_new_float(Dimensioni::new(pass.size.width, pass.size.height), [0.; 4]).map_err(|_| NC_E_INVALID_ARG)?);
    }
    Ok(ColorPass {
        info: render,
        frame: frame.ok_or(NC_E_INVALID_ARG)?,
        init,
        stores,
    })
}

/// Initialization for the driver and the independent decision to retain
/// the result on the device after the submission succeeds.
type DepthPass<I> = (Option<DepthInit<I>>, Aspects);

/// Track the validity of both aspects even though they share one image.
/// A store of one must never make a discarded sibling readable.
fn depth_pass<B: NativeResources>(
    resources: &ResourceManager<B>,
    target: &attachment::Target,
    pass: &mut GpuPassInfo,
) -> Result<DepthPass<B::Image>, NcStatus> {
    let mut load = Aspects::default();
    let mut store = Aspects::default();
    let mut clear = 1.;
    let mut stencil = 0;
    let flags = |load: GpuLoad, store: GpuStore| match (load, store) {
        (GpuLoad::Clear | GpuLoad::DontCare | GpuLoad::Load, GpuStore::Store | GpuStore::Discard) => Ok((load == GpuLoad::Load, store == GpuStore::Store)),
        _ => Err(NC_E_INVALID_ARG),
    };
    match (target.info.depth, std::mem::replace(&mut pass.depth, ComOption::None)) {
        (ComOption::None, ComOption::None) => {}
        (ComOption::Some(_), ComOption::Some(ops)) => {
            (load.depth, store.depth) = flags(ops.load, ops.store)?;
            if ops.load == GpuLoad::Clear {
                if !(0.0..=1.0).contains(&ops.clear) {
                    return Err(NC_E_INVALID_ARG);
                }
                clear = ops.clear;
            }
        }
        _ => return Err(NC_E_INVALID_ARG),
    }
    match (target.info.stencil, std::mem::replace(&mut pass.stencil, ComOption::None)) {
        (ComOption::None, ComOption::None) => {}
        (ComOption::Some(_), ComOption::Some(ops)) => {
            (load.stencil, store.stencil) = flags(ops.load, ops.store)?;
            if ops.load == GpuLoad::Clear {
                stencil = ops.clear as u8;
            }
        }
        _ => return Err(NC_E_INVALID_ARG),
    }
    let Some(selected) = &target.depth else { return Ok((None, store)) };
    if target.info.samples != 1 && (load.any() || store.any()) {
        return Err(RENDER_E_UNSUPPORTED);
    }
    let contents = resources.images.contents(&selected.storage)?;
    let plane = &contents.planes[selected.plane];
    if (load.depth && !plane.stored.depth) || (load.stencil && !plane.stored.stencil) {
        return Err(RENDER_E_STATE);
    }
    let previous = if load.any() { Some(plane.image.clone().ok_or(RENDER_E_STATE)?) } else { None };
    let format = contents.desc.texture.format;
    Ok((
        Some(DepthInit {
            format,
            clear,
            stencil,
            load,
            previous,
            #[cfg(not(feature = "wgpu"))]
            region: None,
        }),
        store,
    ))
}

/// The window has no history. Both color and depth must be initialized
/// before first use, and presentation consumes the stored color exactly once.
pub(super) fn window_pass(mut pass: GpuPassInfo) -> Result<(RenderInfo, FrameInfo), NcStatus> {
    let ComOption::Some(depth) = pass.depth else { return Err(NC_E_INVALID_ARG) };
    pass.depth = ComOption::None;
    let ColorPass { info, frame, stores, .. } = color_pass::<()>(pass, attachment::color_info(pass.size), Default::default())?;
    if stores[0] != GpuStore::Store || depth.store != GpuStore::Discard {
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
fn stored<B: NativeResources>(resources: &ResourceManager<B>, record: &SurfaceRecord<B>, point: GpuAttachmentPoint) -> Result<Option<Rc<B::Image>>, NcStatus> {
    if let Some(target) = &record.target.selection {
        return resources.images.image(target.color(point)?);
    }
    if point != GpuAttachmentPoint::Color(0) {
        return Err(NC_E_INVALID_ARG);
    }
    let size = record.image_size.ok_or(RENDER_E_UNSUPPORTED)?;
    let image = record
        .completed
        .as_ref()
        .map(|handle| resources.texture_record(handle.as_com_ref())?.native())
        .transpose()?;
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
    init: PassInit<B::Image>,
    queries: Option<&mut query::Results>,
    #[cfg(all(feature = "glow", any(test, feature = "test-support")))] last_pixels: &mut Vec<u8>,
) -> Result<(PassImages<B::Image>, D::Fence), RenderError> {
    let mask = crate::gpu::blit::color_mask(&init.colors);
    let depth = init.depth.is_some();
    let prepared = driver.prepare(frame, blocks, Some(init), queries)?;
    let images = D::prepared_images(&prepared);
    if crate::gpu::blit::color_mask(&images.colors) != mask || images.depth.is_some() != depth {
        return Err(RENDER_E_BACKEND.into());
    }
    driver
        .execute(
            prepared,
            None,
            #[cfg(all(feature = "glow", any(test, feature = "test-support")))]
            last_pixels,
        )?
        .ok_or(RENDER_E_BACKEND)?;
    driver.retire().map_err(failure)?;
    Ok((images, driver.fence().map_err(failure)?))
}
impl<B: NativeResources, D: Driver<B>> IRenderTargets for Device<B, D> {
    fn create_attachment(&mut self, desc: GpuAttachmentDesc) -> ComResult<ComArc<IRenderAttachmentAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.collect_storage()?;
            self.sampled_formats.validate_attachment(desc, &self.limits)?;
            self.resources.attachment(self.identity.clone(), desc)
        })
    }
    fn create_target(&mut self, source: ComRef<'_, IRenderTargetSourceAbi>) -> ComResult<ComArc<IRenderSurfaceAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.collect_storage()?;
            let selected = self.resources.select_target(source);
            let cleanup = self.collect_storage();
            let selected = selected?;
            cleanup?;
            if selected.mask() >> self.limits.max_color_targets != 0 {
                return Err(RENDER_E_UNSUPPORTED);
            }
            self.sampled_formats.validate_colors(&selected.info, &self.limits)?;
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
            Export::collect(&mut self.export, &self.resources);
            // An export can be repeated without submitting more frames.
            // Prune expired public registrations before allocating another.
            self.resources.textures.retain(|_, v| v.strong_count() != 0);
            let id = self.resources.attachments.get(attachment)?;
            let contents = self.resources.images.contents_mut(id)?;
            if contents.desc.samples != 1 || contents.desc.texture.format == GpuTextureFormat::Stencil8 {
                return Err(RENDER_E_UNSUPPORTED);
            }
            let usage = GpuTextureUsage {
                bits: contents.desc.texture.usage.bits & (GpuTextureUsage::SAMPLED | GpuTextureUsage::COPY_SRC).bits,
            };
            if !usage.valid() {
                return Err(RENDER_E_PERMISSION);
            }
            let desc = GpuTextureDesc { usage, ..contents.desc.texture };
            let record = if desc.dimension == GpuTextureDimension::D2 && desc.mip_count == 1 {
                // Packed exports expose only depth, even when stencil alone was stored.
                if desc.format.info()?.class == GpuTextureClass::DepthStencil && !contents.planes[0].stored.depth {
                    return Err(NC_E_NOT_FOUND);
                }
                let image = contents.planes[0].image.clone().ok_or(NC_E_NOT_FOUND)?;
                TextureRecord::Native { image, usage }
            } else {
                self.render.require_idle()?;
                let owner = self.resources.attachments.binding(attachment)?;
                self.driver.retire().map_err(|_| RENDER_E_BACKEND)?;
                TextureRecord::Packed(Export::complete(&mut self.export, &mut self.driver, contents, owner, desc)?)
            };
            self.resources.register_export(self.identity.clone(), record)
        })
    }
    fn image_info(&mut self, image: ComRef<'_, ITextureAbi>) -> ComResult<GpuTextureDesc, NcStatus> {
        ComResult::from_fn(|| {
            let record = self.resources.texture_record(image)?;
            Ok(record.desc())
        })
    }
    fn blit_result(
        &mut self,
        src: ComRef<'_, IRenderSurfaceAbi>,
        dst: ComRef<'_, IRenderSurfaceAbi>,
        blit: GpuBlit,
    ) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        if let Err(error) = self.collect_result() {
            return completion::rejected(error).into();
        }
        let reservation = match self.work.reserve(&self.success) {
            Ok(Some(reservation)) => reservation,
            Ok(None) => return completion::rejected(RENDER_E_BUSY.into()).into(),
            Err(error) => return ComResult::Err(error),
        };
        let result = (|| {
            self.render.require_idle()?;
            let samples = self.resources.surfaces.get(src)?.target.samples();
            if self.resources.surfaces.get(dst)?.target.samples() != 1 {
                return Err(RENDER_E_UNSUPPORTED.into());
            }
            if !matches!(blit.src, GpuAttachmentPoint::Color(_)) || !matches!(blit.dst, GpuAttachmentPoint::Color(_)) {
                if samples != 1 {
                    return Err(RENDER_E_UNSUPPORTED.into());
                }
                return Ok((self.blit_depth(src, dst, blit)?, None));
            }
            let source = stored(&self.resources, self.resources.surfaces.get(src)?, blit.src)?.ok_or(NC_E_NOT_FOUND)?;
            let destination = self.resources.surfaces.get(dst)?;
            let size = destination.image_size.ok_or(RENDER_E_UNSUPPORTED)?;
            let surface = destination.target.clone();
            let from = B::image_format(&source);
            let to = surface.color_format(blit.dst)?;
            if samples != 1 && (from != to || blit.src_rect != blit.dst_rect || blit.flip_x || blit.flip_y || blit.filter != GpuFilter::Nearest) {
                return Err(NC_E_INVALID_ARG.into());
            }
            // A resized destination has no initialized pixels in its new extent.
            let previous = match stored(&self.resources, destination, blit.dst) {
                Err(RENDER_E_STATE) => None,
                value => value?,
            };
            let source_size = B::image_size(&source);
            let (init, draw) = ColorInit::blit(source, source_size, previous, size, [from, to], blit)?;
            if size.width as u32 > self.limits.max_render_width || size.height as u32 > self.limits.max_render_height {
                return Err(RENDER_E_UNSUPPORTED.into());
            }
            self.driver.retire().map_err(failure)?;
            let cache = self.blit_resources(Some(to))?;
            let resources = cache.group.resources().into_result()?;
            let domain = self.resources.resource_group(resources.as_com_ref())?;
            let block = self.blit_block(draw, &cache, size);
            self.render.discard_dropped_frame();
            let snapshots = [self.resources.block_snapshot(block?.as_com_ref())?];
            let blocks = ValidatedBlocks::new(&snapshots, self.driver.core_ref(), SubmissionTarget::Exact(&domain.target))?;
            let write = surface
                .selection
                .as_ref()
                .map(|target| self.resources.images.blit_write(target.color(blit.dst)?))
                .transpose()?;
            let frame = FrameInfo::try_new_float(Dimensioni::new(size.width, size.height), [0.; 4]).map_err(|_| NC_E_INVALID_ARG)?;
            let (images, fence) = execute_offscreen(
                &mut self.driver,
                frame,
                blocks,
                PassInit {
                    samples: 1,
                    colors: [Some(init), None, None, None],
                    depth: None,
                },
                None,
                #[cfg(all(feature = "glow", any(test, feature = "test-support")))]
                &mut self.last_pixels,
            )?;
            // A transfer writes just the chosen destination storage,
            // using location zero on its private single-color framebuffer.
            let image = images.colors[0].clone().ok_or(RENDER_E_BACKEND)?;
            if let Some(write) = write {
                write.accept(&images.colors, [GpuStore::Store; 4]);
            } else {
                let handle = self.resources.register_texture(self.identity.clone(), image.clone())?;
                self.resources.surfaces.get_mut(dst)?.completed = Some(handle);
            }
            Ok((transfer::SubmissionFence::rendered(fence, image), None))
        })();
        self.work.register(reservation, result).into()
    }

    fn read_pixels_result(
        &mut self,
        src: ComRef<'_, IRenderSurfaceAbi>,
        point: GpuAttachmentPoint,
        rect: Rect,
        layout: GpuImageLayout,
    ) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        if let Err(error) = self.collect_result() {
            return completion::rejected(error).into();
        }
        self.work
            .issue_result(&self.success, |retained| {
                self.render.require_idle()?;
                let surface = self.resources.surfaces.get(src)?;
                if surface.target.samples() != 1 {
                    return Err(RENDER_E_UNSUPPORTED.into());
                }
                let image = stored(&self.resources, surface, point)?.ok_or(NC_E_NOT_FOUND)?;
                let read = crate::gpu::readback::PixelRead::color(B::image_size(&image), B::image_format(&image), rect, layout)?;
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
        if let Err(error) = self.collect_result() {
            return completion::rejected(error).into();
        }
        let result = self.work.issue_pass(&self.success, |queue, queries| {
            self.render.require_idle()?;
            let surface = self.resources.surfaces.get(target)?.target.clone();
            let selection = surface.selection.as_ref().ok_or(NC_E_INVALID_ARG)?;
            let mut previous: Images<B::Image> = Default::default();
            for (i, color) in selection.colors.iter().enumerate() {
                if let Some(id) = color {
                    previous[i] = self.resources.images.image(id)?;
                }
            }
            let mut pass = pass;
            let (depth, depth_store) = depth_pass(&self.resources, selection, &mut pass)?;
            let ColorPass { info, frame, init, stores } = color_pass(pass, selection.info, previous)?;
            let mut submission = Submission::new(&mut self.render.prepared);
            submission.read(info, stream, &self.resources)?;
            Self::reclaim(&mut self.resources, &mut self.driver)?;
            let blocks = submission.validate(self.driver.core_ref(), SubmissionTarget::Exact(&surface))?;
            self.driver.retire().map_err(failure)?;
            // The last writer or stream callback may have dropped the last
            // receipt holding this group's result count and storage.
            queue.maintain();
            blocks.recheck()?;
            // Borrow every distinct head and reserve all slots before the
            // first native allocation. Even a full final slot rejects the set.
            let writes = self.resources.images.writes(selection)?;
            let (images, fence) = execute_offscreen(
                &mut self.driver,
                frame,
                blocks,
                PassInit {
                    samples: selection.info.samples,
                    colors: init,
                    depth,
                },
                Some(queries),
                #[cfg(all(feature = "glow", any(test, feature = "test-support")))]
                &mut self.last_pixels,
            )?;
            // The set of private images was checked against the pass before
            // execution. No allocation, callback or failure can split commit.
            for write in writes.colors.into_iter().flatten() {
                write.accept(&images.colors, stores);
            }
            if let Some(write) = writes.depth {
                write.accept_depth(images.depth.clone(), depth_store);
            }
            Ok(transfer::SubmissionFence::rendered_pass(fence, images))
        });
        // Provider calls may drop the final handles. Release the temporary
        // snapshot set and collect its weak registrations even on a short read.
        self.collect_submitted();
        result.into()
    }
}

#[cfg(test)]
mod tests;
