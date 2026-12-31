//! A builder owns snapshots only. A submission owns a single ordered issue
//! and all its results, regardless of the number of physical attachments.
use super::*;
use crate::gpu::{
    resource::{
        batch::{Destination, Entry, Op},
        attachment::{self, Heads, StagedHeads},
    },
    readback::PixelRead,
    command::PassInput,
    record::FrameCounters,
};
use neocogi_com_sdk::NC_E_OUT_OF_RANGE;

pub(crate) use crate::gpu::resource::batch::ChargedList;

/// A rejected operation has no native effects. An accepted failure can have
/// an observable proof or require retaining all work until device teardown.
pub(crate) enum Issue<F> {
    /// No queue or immediate rendering operation was attempted.
    Rejected(RenderError),
    /// All commands were accepted and any swap succeeded.
    Submitted(F),
    /// The first terminal issue error and any available retirement proof.
    Failed(RenderError, Option<F>),
}
/// Select the immutable layout. Implicit image surfaces can resize and
/// continue to use their own standalone render and blit calls.
fn target<B: NativeResources>(surface: &SurfaceTarget<B>) -> Result<&attachment::Target<B>, NcStatus> {
    surface.selection.as_ref().ok_or(RENDER_E_UNSUPPORTED)
}
/// A pass can consume only a stored result at its declared ordinal and
/// attachment. Aliased later writes cannot silently redirect an earlier read.
fn check_input<B: NativeResources>(prior: &[Entry<B>], input: &PassInput<B>) -> Result<(), NcStatus> {
    let producer = prior.get(input.producer as usize).ok_or(RENDER_E_STATE)?;
    let (surface, stored) = match &producer.op {
        Op::Pass(Destination::Target(surface), pass, _) => {
            let valid = match input.point {
                GpuAttachmentPoint::Color(i) => matches!(pass.colors.get(i as usize),Some(ComOption::Some(ops)) if ops.store==GpuStore::Store),
                GpuAttachmentPoint::Depth => matches!(pass.depth,ComOption::Some(ops) if ops.store==GpuStore::Store),
                _ => false,
            };
            (surface, valid)
        }
        Op::Blit(_, surface, blit) => {
            // A packed copy transfers both aspects. A depth sampler consumes
            // only the depth aspect, and never authorizes sampling stencil.
            let stored = match input.point {
                GpuAttachmentPoint::Color(_) => blit.dst == input.point,
                GpuAttachmentPoint::Depth if blit.src == blit.dst && matches!(blit.dst, GpuAttachmentPoint::Depth | GpuAttachmentPoint::DepthStencil) => {
                    targets::depth::plane(target(surface)?, blit.dst)?.1.depth
                }
                _ => false,
            };
            (surface, stored)
        }
        _ => return Err(RENDER_E_STATE),
    };
    if !stored {
        return Err(RENDER_E_STATE);
    }
    let target = target(surface)?;
    let selected = match input.point {
        GpuAttachmentPoint::Depth => target.depth.as_ref().ok_or(NC_E_INVALID_ARG)?,
        color => target.color(color)?,
    };
    if selected.plane != 0 || !Rc::ptr_eq(&input.storage, &selected.storage) {
        return Err(RENDER_E_OWNER);
    }
    Ok(())
}
/// Validate the shape before the stream can run. Load availability depends
/// on prior operations and is checked against private heads at submit.
fn envelope(pass: GpuPassInfo) -> Result<RenderInfo, NcStatus> {
    let info = RenderInfo {
        size: pass.size,
        block_count: pass.block_count,
        invocation: pass.invocation,
        clear: 0,
    };
    prepared::validate_info(info)?;
    Ok(info)
}
impl<B: NativeResources, D: Driver<B>> Device<B, D> {
    /// Charge the builder independently of future appends.
    pub(super) fn create_batch_handle(&mut self) -> Result<ComBox<IRenderBatchAbi>, NcStatus> {
        self.render.require_idle()?;
        self.collect_storage()?;
        self.resources.new_batch(self.identity.clone(), &self.account)
    }
    /// Standalone loads must already be possible at the first callback.
    /// A builder may load a plane stored by an earlier operation in the same list.
    fn pass_info(&mut self, dest: &Destination<B>, pass: GpuPassInfo, standalone: bool) -> Result<RenderInfo, RenderError> {
        let info = envelope(pass)?;
        match dest {
            Destination::Window(_) => {
                targets::window_pass(pass)?;
                check_window_extent(info.size, self.synchronize()?, "stale batch window before stream")?;
            }
            Destination::Target(surface) => {
                let target = target(surface)?;
                if standalone {
                    targets::pass_inputs(&self.resources.images, target, pass)?;
                } else {
                    targets::validate_ops(target, pass)?;
                }
            }
        }
        if standalone {
            self.prepare_submission()?;
        }
        Ok(info)
    }

    /// Retain exact, charged storage independently for every successful add.
    fn snapshot_pass(
        &mut self,
        private: bool,
        dest: &Destination<B>,
        info: RenderInfo,
        stream: ComRef<'_, IRenderStreamAbi>,
    ) -> Result<ChargedList<Rc<Block<B>>>, RenderError> {
        let account = if private { &self.blit_account } else { &self.account };
        let mut blocks = ChargedList::new(account, info.block_count as usize)?;
        Submission::read_into(&mut blocks.items, info, stream, &mut self.resources)?;
        if matches!(dest, Destination::Window(_)) {
            check_window_extent(info.size, self.synchronize()?, "window drawable size changed during frame preparation")?;
        }
        // The provider can release another builder or block. Return its capacity
        // before reserving replay bytes, without retaining a mutable builder borrow.
        self.collect_result()?;
        Ok(blocks)
    }
    /// Return completed native owners before the first charged list. Retiring
    /// a proof may run a provider callback that abandons a recording.
    pub(super) fn prepare_submission(&mut self) -> Result<(), RenderError> {
        self.render.require_idle()?;
        self.driver.retire().map_err(failure)?;
        self.collect_result()
    }
    /// Implement one-operation receipt APIs without a public builder handle.
    /// Reserve before the first client callback just like an explicit batch.
    pub(super) fn single(&mut self, private: bool, build: impl FnOnce(&mut Self) -> Result<Op<B>, RenderError>) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        let Some(reservation) = self.work.reserve(&self.success)? else {
            return completion::rejected(RENDER_E_BUSY.into());
        };
        let plan = (|| -> Result<_, RenderError> {
            self.collect_result()?;
            self.render.require_idle()?;
            let op = build(self)?;
            let account = if private { &self.blit_account } else { &self.account };
            let mut list = ChargedList::new(account, 1)?;
            list.items.push(Entry::new(op, account)?);
            Ok(list)
        })();
        match plan {
            Ok(list) => self.submit_entries(list, reservation, private),
            Err(e) if e.status == RENDER_E_WINDOW_RETRY => completion::rejected(self.cleanup::<()>(Err(e)).unwrap_err()),
            Err(e) => {
                self.collect();
                completion::rejected(e)
            }
        }
    }
    /// Adapt the single-target API without changing its target error.
    pub(super) fn single_target(
        &mut self,
        surface: ComRef<'_, IRenderSurfaceAbi>,
        pass: GpuPassInfo,
        stream: ComRef<'_, IRenderStreamAbi>,
    ) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.single(false, |device| {
            let target = device.resources.get(surface)?.read().target.clone();
            target.selection.as_ref().ok_or(NC_E_INVALID_ARG)?;
            let dest = Destination::Target(target);
            let info = device.pass_info(&dest, pass, true)?;
            let blocks = device.snapshot_pass(false, &dest, info, stream)?;
            Ok(Op::Pass(dest, pass, blocks))
        })
    }
    /// A private window blit draws from its independent transfer budget.
    pub(super) fn submit_window(&mut self, request: completion::Window<'_>, capture: ComOption<Rect>) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        let private = matches!(request, completion::Window::Blit(..));
        self.single(private, |device| {
            let internal;
            let (pass, stream) = match request {
                completion::Window::Draw(pass, stream) => (pass, stream),
                completion::Window::Blit(src, blit) => {
                    let (pass, blocks) = device.prepare_window_blit(src, blit)?;
                    internal = blocks;
                    (pass, internal.as_com_ref())
                }
            };
            let dest = Destination::Window(match capture {
                ComOption::None => None,
                ComOption::Some(rect) => {
                    PixelRead::window(pass.size, rect)?;
                    Some(rect)
                }
            });
            let info = device.pass_info(&dest, pass, true)?;
            let blocks = device.snapshot_pass(private, &dest, info, stream)?;
            Ok(Op::Pass(dest, pass, blocks))
        })
    }
    /// Capture one stream in caller order. Failed additions leave no partial
    /// entry and cannot change any previously returned ordinal.
    fn append_pass(
        &mut self,
        batch: ComMut<'_, IRenderBatchAbi>,
        dest: Destination<B>,
        pass: GpuPassInfo,
        stream: ComRef<'_, IRenderStreamAbi>,
    ) -> Result<u32, RenderError> {
        let info = self.pass_info(&dest, pass, false)?;
        self.collect_result()?;
        let candidate = self.resources.get(batch.as_com_ref())?.read().candidate(&self.account)?;
        let blocks = self.snapshot_pass(false, &dest, info, stream)?;
        let builder = self.resources.get(batch.as_com_ref())?;
        let mut builder = builder.edit();
        let entries = &builder.list.as_ref().ok_or(RENDER_E_STATE)?.items;
        let target = match &dest {
            Destination::Window(_) => SubmissionTarget::Framebuffer,
            Destination::Target(surface) => SubmissionTarget::Exact(surface),
        };
        for block in &blocks.items {
            target.check(block.target())?;
            for input in block.inputs() {
                check_input(entries, input)?;
            }
        }
        Ok(builder.push(Op::Pass(dest, pass, blocks), candidate, &self.account)?)
    }
    /// Capture a fixed explicit target, including otherwise empty clear passes.
    pub(super) fn batch_add_pass(
        &mut self,
        batch: ComMut<'_, IRenderBatchAbi>,
        surface: ComRef<'_, IRenderSurfaceAbi>,
        pass: GpuPassInfo,
        stream: ComRef<'_, IRenderStreamAbi>,
    ) -> Result<u32, NcStatus> {
        self.render.require_idle()?;
        self.resources.get(batch.as_com_ref())?.read().check(pass.block_count)?;
        let surface = self.resources.get(surface)?.read().target.clone();
        if pass.size != target(&surface)?.info.size {
            return Err(NC_E_INVALID_ARG);
        }
        self.append_pass(batch, Destination::Target(surface), pass, stream).map_err(|e| e.status)
    }
    /// A blit uses the most recent earlier writes to its two endpoints.
    pub(super) fn batch_add_blit(
        &mut self,
        batch: ComMut<'_, IRenderBatchAbi>,
        src: ComRef<'_, IRenderSurfaceAbi>,
        dst: ComRef<'_, IRenderSurfaceAbi>,
        blit: GpuBlit,
    ) -> Result<u32, NcStatus> {
        self.render.require_idle()?;
        self.resources.get(batch.as_com_ref())?.read().check(0)?;
        let src = self.resources.get(src)?.read().target.clone();
        let dst = self.resources.get(dst)?.read().target.clone();
        crate::gpu::blit::check_rect(blit.src_rect, target(&src)?.info.size)?;
        crate::gpu::blit::check_rect(blit.dst_rect, target(&dst)?.info.size)?;
        if dst.samples() != 1 {
            return Err(RENDER_E_UNSUPPORTED);
        }
        self.collect_storage()?;
        let builder = self.resources.get(batch.as_com_ref())?;
        let mut builder = builder.edit();
        let candidate = builder.candidate(&self.account)?;
        builder.push(Op::Blit(src, dst, blit), candidate, &self.account)
    }
    /// No operation can follow presentation.
    pub(super) fn batch_add_window_pass(
        &mut self,
        batch: ComMut<'_, IRenderBatchAbi>,
        pass: GpuPassInfo,
        stream: ComRef<'_, IRenderStreamAbi>,
        capture: ComOption<Rect>,
    ) -> Result<u32, NcStatus> {
        self.render.require_idle()?;
        self.resources.get(batch.as_com_ref())?.read().check(pass.block_count)?;
        let capture = match capture {
            ComOption::None => None,
            ComOption::Some(rect) => {
                PixelRead::window(pass.size, rect)?;
                Some(rect)
            }
        };
        let result = self.append_pass(batch, Destination::Window(capture), pass, stream);
        if result.as_ref().is_err_and(|e| e.status == RENDER_E_WINDOW_RETRY) {
            return self.cleanup(result).map_err(|e| e.status);
        }
        result.map_err(|e| e.status)
    }
    /// Consume a registered builder, including on preflight rejection.
    pub(super) fn submit_batch(&mut self, batch: ComMut<'_, IRenderBatchAbi>) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        let entries = match self
            .resources.get(batch.as_com_ref())
            .and_then(|b| b.edit().list.take().ok_or(RENDER_E_STATE))
        {
            Ok(entries) => entries,
            Err(e) => return completion::rejected(e.into()),
        };
        let Some(reservation) = self.work.reserve(&self.success)? else {
            return completion::rejected(RENDER_E_BUSY.into());
        };
        if let Err(error) = self.prepare_submission() {
            drop(entries);
            return completion::rejected(self.cleanup::<()>(Err(error)).unwrap_err());
        }
        self.submit_entries(entries, reservation, false)
    }
    /// Plan a private color draw or a depth/stencil copy against the same
    /// heads used for loads. A sparse color blit uses native location zero.
    fn plan_blit(
        &mut self,
        heads: &mut StagedHeads<B>,
        from: &Rc<SurfaceTarget<B>>,
        to: &Rc<SurfaceTarget<B>>,
        blit: GpuBlit,
    ) -> Result<(D::Prepared, PassImages<B::Image>), RenderError> {
        let src = target(from)?;
        let dst = target(to)?;
        let size = dst.info.size;
        let frame = FrameInfo::try_new_float(Dimensioni::new(size.width, size.height), [0.; 4]).map_err(|_| NC_E_INVALID_ARG)?;
        if !matches!(blit.src, GpuAttachmentPoint::Color(_)) || !matches!(blit.dst, GpuAttachmentPoint::Color(_)) {
            if from.samples() != 1 {
                return Err(RENDER_E_UNSUPPORTED.into());
            }
            let (depth, aspects) = self.depth_init(heads, src, dst, blit)?;
            let write = heads.blit_write(dst.depth.as_ref().ok_or(NC_E_INVALID_ARG)?)?;
            let blocks = ValidatedBlocks::new(&[], self.driver.core_ref(), SubmissionTarget::Exact(to), &self.account)?;
            let prepared = self.driver.prepare(
                frame,
                blocks,
                Some(PassInit {
                    samples: 1,
                    colors: Default::default(),
                    depth: Some(depth),
                }),
                None,
            )?;
            let outputs = D::prepared_images(&prepared);
            if outputs.depth.is_none() {
                return Err(RENDER_E_BACKEND.into());
            }
            write.accept_depth(outputs.depth.clone(), aspects);
            return Ok((prepared, outputs));
        }
        let source = heads.image(src.color(blit.src)?)?.ok_or(NC_E_NOT_FOUND)?;
        let destination = dst.color(blit.dst)?;
        let previous = heads.image(destination)?;
        let format = B::image_format(&source);
        let output = to.color_format(blit.dst)?;
        if from.samples() != 1 && (format != output || blit.src_rect != blit.dst_rect || blit.flip_x || blit.flip_y || blit.filter != GpuFilter::Nearest) {
            return Err(NC_E_INVALID_ARG.into());
        }
        let (init, draw) = ColorInit::blit(source, src.info.size, previous, size, [format, output], blit)?;
        let cache = self.blit_resources(Some(output))?;
        let block = self.blit_block(draw, &cache, size);
        self.render.discard_dropped_frame();
        let snapshots = [self.resources.block_snapshot(block?.as_com_ref())?];
        let blocks = ValidatedBlocks::new(&snapshots, self.driver.core_ref(), SubmissionTarget::Exact(&cache.target), &self.blit_account)?;
        let write = heads.blit_write(destination)?;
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
        let mut outputs = D::prepared_images(&prepared);
        if outputs.colors[0].is_none() {
            return Err(RENDER_E_BACKEND.into());
        }
        write.accept(&outputs.colors, [GpuStore::Store; 4]);
        let GpuAttachmentPoint::Color(n) = blit.dst else { unreachable!() };
        outputs.colors.swap(0, n as usize);
        Ok((prepared, outputs))
    }
    /// One private image per selected plane, with a separate store decision
    /// for each output. Retain discarded images through native completion.
    fn plan_pass(
        &mut self,
        heads: &mut StagedHeads<B>,
        surface: &Rc<SurfaceTarget<B>>,
        pass: GpuPassInfo,
        blocks: ChargedList<Rc<Block<B>>>,
        prior: &[PassImages<B::Image>],
        queries: &mut query::Results,
    ) -> Result<(D::Prepared, PassImages<B::Image>), RenderError> {
        let target = target(surface)?;
        let (color, (depth, aspects)) = targets::pass_inputs(heads, target, pass)?;
        let blocks = ValidatedBlocks::ordered(blocks, self.driver.core_ref(), SubmissionTarget::Exact(surface), &self.account, prior)?;
        let writes = heads.writes(target)?;
        let prepared = self.driver.prepare(
            color.frame,
            blocks,
            Some(PassInit {
                samples: target.info.samples,
                colors: color.init,
                depth,
            }),
            Some(queries),
        )?;
        let images = D::prepared_images(&prepared);
        if crate::gpu::blit::color_mask(&images.colors) != target.mask() || images.depth.is_some() != target.depth.is_some() {
            return Err(RENDER_E_BACKEND.into());
        }
        for write in writes.colors.into_iter().flatten() {
            write.accept(&images.colors, color.stores);
        }
        if let Some(write) = writes.depth {
            write.accept_depth(images.depth.clone(), aspects);
        }
        Ok((prepared, images))
    }
    /// Reserve one report before any native work, regardless of pass count.
    /// All staged heads die together if any preflight check fails.
    fn submit_entries(
        &mut self,
        mut entries: ChargedList<Entry<B>>,
        mut reservation: completion::Reservation,
        private: bool,
    ) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        let account = if private { self.blit_account.clone() } else { self.account.clone() };
        let mut heads = StagedHeads::default();
        let mut capture = None;
        let mut result = None;
        let plan = (|| -> Result<_, RenderError> {
            self.render.require_idle()?;
            let entries = &mut entries.items;
            // A window is always last. Its provider can release a receipt
            // or builder, just like a stream or native retirement callback.
            let window = match &entries.last().ok_or(NC_E_INVALID_ARG)?.op {
                Op::Pass(Destination::Window(_), pass, _) => {
                    check_window_extent(pass.size, self.synchronize()?, "stale batch window at submission")?;
                    Some(pass.size)
                }
                _ => None,
            };
            self.work.maintain();
            self.collect_result()?;
            let mut outputs = ChargedList::new(&account, entries.len())?;
            let mut passes = ChargedList::new(&account, entries.len() + 1)?;
            let mut totals = FrameCounters::default();
            let mut queries = 0usize;
            for entry in entries.iter() {
                let (surface, point) = match &entry.op {
                    Op::Pass(dest, pass, blocks) => {
                        totals.include(&blocks.items, &account.limits)?;
                        for block in &blocks.items {
                            queries = queries.checked_add(block.operations.len()).ok_or(NC_E_OUT_OF_RANGE)?;
                            if queries > query::MAX_RESULTS {
                                return Err(NC_E_OUT_OF_RANGE.into());
                            }
                        }
                        match dest {
                            Destination::Window(rect) => {
                                if let Some(rect) = rect {
                                    let read = PixelRead::window(pass.size, *rect)?;
                                    if read.len > MAX_IMAGE_BYTES.saturating_sub(self.work.pixel_bytes()) {
                                        return Err(RENDER_E_BUSY.into());
                                    }
                                    result = Some(transfer::Readback::Pixels(crate::gpu::resource::zeroed(read.len)?));
                                    capture = Some(WindowCapture { read, fence: None });
                                }
                                continue;
                            }
                            Destination::Target(surface) => (surface, None),
                        }
                    }
                    Op::Blit(from, to, blit) => {
                        heads.stage(&self.resources.images, target(from)?.blit_plane(blit.src)?, &self.account)?;
                        (to, Some(blit.dst))
                    }
                };
                let selection = target(surface)?;
                // Only actual inputs and outputs consume staging budget.
                // Every output remains occupied until one proof retires.
                let mut stage_output = |plane: &attachment::Selection<B>| -> Result<(), RenderError> {
                    let head = heads.stage(&self.resources.images, plane, &self.account)?;
                    let p = &mut head.planes[plane.plane];
                    p.planned += 1;
                    if p.planned > 3 {
                        return Err(NC_E_OUT_OF_RANGE.into());
                    }
                    Ok(())
                };
                if let Some(point) = point {
                    stage_output(selection.blit_plane(point)?)?;
                } else {
                    for plane in selection.colors.iter().flatten().chain(&selection.depth) {
                        stage_output(plane)?;
                    }
                }
            }
            reservation.queries.reserve_passes(entries.len(), &account)?;
            for (i, entry) in entries.iter_mut().enumerate() {
                let queries = reservation.queries.pass(i);
                let (prepared, images) = match &mut entry.op {
                    Op::Pass(Destination::Target(surface), pass, blocks) => {
                        self.plan_pass(&mut heads, surface, *pass, blocks.take(), &outputs.items, queries)?
                    }
                    Op::Blit(src, dst, region) => self.plan_blit(&mut heads, src, dst, *region)?,
                    Op::Pass(Destination::Window(_), pass, blocks) => {
                        let (_, frame) = targets::window_pass(*pass)?;
                        let blocks = ValidatedBlocks::ordered(blocks.take(), self.driver.core_ref(), SubmissionTarget::Framebuffer, &account, &outputs.items)?;
                        let prepared = self.driver.prepare(frame, blocks, None, Some(queries))?;
                        let info = self.driver.window_info(pass.size)?;
                        if capture.is_some() && info.window_capture == GpuSupport::Unsupported {
                            return Err(RENDER_E_UNSUPPORTED.into());
                        }
                        let images = D::prepared_images(&prepared);
                        #[cfg(any(feature = "wgpu", feature = "vulkan"))]
                        if let Some(source) = &images.colors[0] {
                            passes.items.push(prepared);
                            let present = self.prepare_presentation(pass.size, source)?;
                            passes.items.push(present);
                            outputs.items.push(images);
                            continue;
                        }
                        (prepared, images)
                    }
                };
                passes.items.push(prepared);
                outputs.items.push(images);
            }
            reservation.queries.validate_segments()?;
            if let Some(size) = window {
                check_window_extent(size, self.driver.window_size(&self.extent)?, "stale batch drawable before issue")?;
            }
            Ok((passes, outputs))
        })();
        let (passes, outputs) = match plan {
            Ok(pair) => pair,
            Err(error) => {
                drop((entries, heads));
                return completion::rejected(self.cleanup::<()>(Err(error)).unwrap_err());
            }
        };
        let issued = self.driver.issue_batch(
            #[cfg(feature = "vulkan")]
            crate::gpu::backends::vulkan::Delivery::Receipt,
            passes,
            &outputs.items,
            capture.as_mut(),
            #[cfg(all(feature = "glow", any(test, feature = "test-support")))]
            &mut self.last_pixels,
        );
        let outcome = match issued {
            Issue::Rejected(e) => {
                drop((entries, outputs, heads));
                return completion::rejected(self.cleanup::<()>(Err(e)).unwrap_err());
            }
            Issue::Submitted(fence) => {
                heads.publish();
                let proof = transfer::SubmissionFence::batch(Some(fence), outputs, entries);
                self.work.register(reservation, Ok((proof, result)))
            }
            Issue::Failed(error, fence) => {
                heads.retain_slots();
                let proof = transfer::SubmissionFence::batch(fence, outputs, entries);
                Ok(self.work.failed(reservation, error, (proof, result)))
            }
        };
        // Publish heads and install completion ownership before dropping
        // displaced images. A later loss cannot turn issued work into a retry.
        drop(heads);
        self.driver.finish_batch();
        outcome
    }
}
