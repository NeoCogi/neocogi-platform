//! Explicit offscreen passes share the device's recording, preparation,
//! execution and completion queue. A failed pass leaves the old image live.
use super::*;
use crate::gpu::resource::attachment::Heads as _;
use crate::gpu::{blit::Aspects, resource::attachment};
use neocogi_com_sdk::ComOption;
pub(super) mod depth;
mod present;
mod snapshot;
pub(super) use snapshot::Export;

/// All input images are snapshots. No head is overwritten while recording
/// and load validity is checked before invoking any stream provider.
pub(super) struct ColorPass<I> {
    /// Invocation and block count for the normal submission path.
    pub(super) info: RenderInfo,
    /// Window or single-color drivers consume the first clear directly.
    pub(super) frame: FrameInfo,
    /// Indexed by fragment location, even for a single nonzero slot.
    pub(super) init: Colors<ColorInit<I>>,
    /// Store or discard is independent for every active location.
    pub(super) stores: [GpuStore; 4],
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
pub(super) fn color_pass<I>(pass: GpuPassInfo, info: GpuTargetInfo, mut previous: Images<I>) -> Result<ColorPass<I>, NcStatus> {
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
pub(super) fn depth_pass<B: NativeResources>(
    images: &impl attachment::Heads<B>,
    target: &attachment::Target<B>,
    pass: &mut GpuPassInfo,
) -> Result<DepthPass<B::Image>, NcStatus> {
    let (load, store, clear, stencil) = depth_ops(target, pass)?;
    let Some(selected) = &target.depth else { return Ok((None, store)) };
    let contents = images.contents(&selected.storage)?;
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

/// Color and depth initialization for the same selected target.
type PassInputs<I> = (ColorPass<I>, DepthPass<I>);

/// Match load and clear semantics on committed and transaction-local storage.
/// Private snapshots used for the standalone precheck never span a callback.
pub(super) fn pass_inputs<B: NativeResources>(
    heads: &impl attachment::Heads<B>,
    target: &attachment::Target<B>,
    mut pass: GpuPassInfo,
) -> Result<PassInputs<B::Image>, NcStatus> {
    let mut previous: Images<B::Image> = Default::default();
    for (i, color) in target.colors.iter().enumerate() {
        if let Some(selected) = color {
            previous[i] = heads.image(selected)?;
        }
    }
    let depth = depth_pass(heads, target, &mut pass)?;
    Ok((color_pass(pass, target.info, previous)?, depth))
}

/// Validate attachment operations before calling a stream. A Load needs a
/// prior image only at submission, after the earlier writes are known.
pub(super) fn validate_ops<B: NativeResources>(target: &attachment::Target<B>, mut pass: GpuPassInfo) -> Result<(), NcStatus> {
    depth_ops(target, &mut pass)?;
    for op in &mut pass.colors {
        if let ComOption::Some(color) = op
            && color.load == GpuLoad::Load
        {
            if target.info.samples != 1 {
                return Err(RENDER_E_UNSUPPORTED);
            }
            color.load = GpuLoad::DontCare;
        }
    }
    color_pass::<()>(pass, target.info, Default::default()).map(|_| ())
}

/// Decode depth/stencil commands independently of the selected revision.
fn depth_ops<B: NativeResources>(target: &attachment::Target<B>, pass: &mut GpuPassInfo) -> Result<(Aspects, Aspects, f32, u8), NcStatus> {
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
    if target.info.samples != 1 && (load.any() || store.any()) {
        return Err(RENDER_E_UNSUPPORTED);
    }
    Ok((load, store, clear, stencil))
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

/// Host transfers can use a stored image without sampled usage. A resize leaves the previous export intact but invalidates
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
            let record = self.resources.get(target)?;
            let record = record.read();
            if let Some(selected) = &record.target.selection {
                return Ok(selected.info);
            }
            if let Some(size) = record.image_size {
                return Ok(attachment::color_info(size));
            }
            drop(record);
            let result = self
                .driver
                .window_size(&self.extent)
                .map_err(|e| e.status)
                .and_then(|size| self.driver.window_info(size));
            self.finish_local(result)
        })
    }
    fn completed_attachment(&mut self, attachment: ComRef<'_, IRenderAttachmentAbi>) -> ComResult<ComArc<ITextureAbi>, NcStatus> {
        let record = (|| {
            Export::collect(&mut self.export, &self.resources);
            let id = self.resources.get(attachment)?;
            let id = id.read().clone();
            let mut contents = self.resources.images.contents_mut(&id)?;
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
                let owner = self.resources.observe(attachment)?;
                // Reclaim old exports before allocating a new packed snapshot.

                self.driver.retire().map_err(|_| RENDER_E_BACKEND)?;
                TextureRecord::Packed(Export::complete(&mut self.export, &mut self.driver, &mut contents, owner, desc)?)
            };
            Ok(record)
        })();
        self.finish_export(record.map_err(Into::into)).map_err(|error| error.status).into()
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
        if self.resources.get(src).is_ok_and(|s| s.read().target.selection.is_some())
            && self.resources.get(dst).is_ok_and(|s| s.read().target.selection.is_some())
        {
            return self
                .single(false, |device| {
                    let src = device.resources.get(src)?.read().target.clone();
                    let dst = device.resources.get(dst)?.read().target.clone();
                    if dst.samples() != 1 {
                        return Err(RENDER_E_UNSUPPORTED.into());
                    }
                    device.prepare_submission()?;
                    Ok(crate::gpu::resource::batch::Op::Blit(src, dst, blit))
                })
                .into();
        }
        if let Err(error) = self.collect_result() {
            return completion::rejected(error).into();
        }
        let reservation = match self.work.reserve(&self.success) {
            Ok(Some(reservation)) => reservation,
            Ok(None) => return completion::rejected(RENDER_E_BUSY.into()).into(),
            Err(error) => return ComResult::Err(error),
        };
        let mut partial = None;
        // Dropping either previous owner may select a GL context through
        // the provider. Hold both until the work table is consistent.
        let mut previous_planes = None;
        let mut previous_handle = None;
        let result = (|| {
            self.render.require_idle()?;
            let samples = self.resources.get(src)?.read().target.samples();
            if self.resources.get(dst)?.read().target.samples() != 1 {
                return Err(RENDER_E_UNSUPPORTED.into());
            }
            if !matches!(blit.src, GpuAttachmentPoint::Color(_)) || !matches!(blit.dst, GpuAttachmentPoint::Color(_)) {
                if samples != 1 {
                    return Err(RENDER_E_UNSUPPORTED.into());
                }
                return Err(NC_E_INVALID_ARG.into());
            }
            let source = stored(&self.resources, &self.resources.get(src)?.read(), blit.src)?.ok_or(NC_E_NOT_FOUND)?;
            let destination = self.resources.get(dst)?;
            let size = destination.read().image_size.ok_or(RENDER_E_UNSUPPORTED)?;
            let surface = destination.read().target.clone();
            let from = B::image_format(&source);
            let to = surface.color_format(blit.dst)?;
            if samples != 1 && (from != to || blit.src_rect != blit.dst_rect || blit.flip_x || blit.flip_y || blit.filter != GpuFilter::Nearest) {
                return Err(NC_E_INVALID_ARG.into());
            }
            // A resized destination has no initialized pixels in its new extent.
            let previous = match stored(&self.resources, &destination.read(), blit.dst) {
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
            let block = self.blit_block(draw, &cache, size);
            self.render.discard_dropped_frame();
            let snapshots = [self.resources.block_snapshot(block?.as_com_ref())?];
            let blocks = ValidatedBlocks::new(&snapshots, self.driver.core_ref(), SubmissionTarget::Exact(&cache.target), &self.blit_account)?;
            let frame = FrameInfo::try_new_float(Dimensioni::new(size.width, size.height), [0.; 4]).map_err(|_| NC_E_INVALID_ARG)?;
            let prepared = self.driver.prepare(
                frame,
                blocks,
                Some(PassInit {
                    samples: 1,
                    colors: [Some(init), None, None, None],
                    depth: None,
                }),
                None,
            )?;
            let images = D::prepared_images(&prepared);
            let image = images.colors[0].clone().ok_or(RENDER_E_BACKEND)?;
            // Pre-register any implicit destination. Exclusive access keeps
            // the borrowed record stable through the final driver call.
            let handle = if surface.selection.is_none() {
                Some(self.finish_export(Ok(TextureRecord::output(image)))?)
            } else {
                None
            };
            let destination = self.resources.get(dst)?;
            let mut destination = destination.edit();
            let plane = surface.selection.as_ref().map(|target| target.color(blit.dst)).transpose()?;
            let mut contents = plane.map(|p| self.resources.images.contents_mut(&p.storage)).transpose()?;
            let write = contents
                .as_mut()
                .zip(plane)
                .map(|(c, p)| c.write([Some(p.plane), None, None, None]))
                .transpose()?;
            let mut passes = batch::ChargedList::new(&self.blit_account, 1)?;
            let mut outputs = batch::ChargedList::new(&self.blit_account, 1)?;
            passes.items.push(prepared);
            outputs.items.push(images);
            let issued = self.driver.issue_batch(
                #[cfg(feature = "vulkan")]
                crate::gpu::backends::vulkan::Delivery::Receipt,
                passes,
                &outputs.items,
                None,
                #[cfg(all(feature = "glow", any(test, feature = "test-support")))]
                &mut self.last_pixels,
            );
            match issued {
                batch::Issue::Rejected(error) => Err(error),
                batch::Issue::Failed(error, fence) => {
                    if let Some(write) = write {
                        write.retain_slots(&outputs.items[0].colors);
                    }
                    partial = Some(transfer::SubmissionFence::batch(fence, outputs, batch::ChargedList::empty()));
                    Err(error)
                }
                batch::Issue::Submitted(fence) => {
                    if let Some(write) = write {
                        previous_planes = Some(write.accept(&outputs.items[0].colors, [GpuStore::Store; 4]));
                    } else {
                        previous_handle = std::mem::replace(&mut destination.completed, handle);
                    }
                    Ok((transfer::SubmissionFence::batch(Some(fence), outputs, batch::ChargedList::empty()), None))
                }
            }
        })();
        let receipt = match (partial, result) {
            (Some(proof), Err(error)) => ComResult::Ok(self.work.failed(reservation, error, (proof, None))),
            (_, result) => self.work.register(reservation, result).into(),
        };
        drop((previous_planes, previous_handle));
        self.driver.finish_batch();
        receipt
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
            .issue_result(&self.success, |retained, failed| {
                self.render.require_idle()?;
                let surface = self.resources.get(src)?;
                if surface.read().target.samples() != 1 {
                    return Err(RENDER_E_UNSUPPORTED.into());
                }
                let image = stored(&self.resources, &surface.read(), point)?.ok_or(NC_E_NOT_FOUND)?;
                let read = crate::gpu::readback::PixelRead::color(B::image_size(&image), B::image_format(&image), rect, layout)?;
                if read.len > MAX_IMAGE_BYTES.saturating_sub(retained) {
                    return Err(RENDER_E_BUSY.into());
                }
                let result = transfer::Readback::Pixels(crate::gpu::resource::zeroed(read.len)?);
                self.driver.retire().map_err(failure)?;
                let fence = transfer::issue(failed, &mut self.driver, |d, state| d.read_pixels(state, &image, read).map_err(failure));
                transfer::finish_read(failed, fence, image, result)
            })
            .into()
    }
    fn submit_result(
        &mut self,
        target: ComRef<'_, IRenderSurfaceAbi>,
        pass: GpuPassInfo,
        stream: ComRef<'_, IRenderStreamAbi>,
    ) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.single_target(target, pass, stream).into()
    }
}

#[cfg(test)]
mod tests;
