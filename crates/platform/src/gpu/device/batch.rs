//! A builder owns snapshots only. A submission owns a single ordered issue
//! and all its results, regardless of the number of physical attachments.
use super::*;
use crate::gpu::{
    resource::{
        batch::{Destination, Op},
        attachment::{self, Heads, StagedHeads},
    },
    readback::PixelRead,
    command::PassInput,
};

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
pub(super) fn check_input<B: NativeResources>(prior: &[Op<B>], input: &PassInput<B>) -> Result<(), NcStatus> {
    let producer = prior.get(input.producer.value as usize).ok_or(RENDER_E_STATE)?;
    let (surface, stored) = match producer {
        Op::Pass(Destination::Target(surface), pass, _) => {
            let valid = match input.point {
                GpuAttachmentPoint::Color(i) => pass.stores.get(i as usize) == Some(&GpuStore::Store),
                GpuAttachmentPoint::Depth => pass.store.depth,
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
impl<B: NativeResources, D: Driver<B>> Device<B, D> {
    /// Create a device-owned builder with no operations.
    pub(super) fn create_batch_handle(&mut self) -> Result<ComBox<IRenderBatchAbi>, NcStatus> {
        self.collect_storage()?;
        self.resources.new_batch()
    }
    /// Validate attachment operations and current drawable state before accepting
    /// the pass. Resolve loads against earlier writes only during submission.
    fn pass_entry(&mut self, commands: PassCommands<B>, ops: GpuPassInfo, window: Option<ComOption<Rect>>) -> Result<Op<B>, RenderError> {
        let surface = commands.target().clone();
        let size = commands.size;
        let (dest, pass) = match window {
            Some(capture) => {
                surface.drawable()?;
                let pass = targets::window_pass(size, ops)?;
                let capture = match capture {
                    ComOption::None => None,
                    ComOption::Some(rect) => {
                        PixelRead::window(size, rect)?;
                        Some(rect)
                    }
                };
                check_window_extent(size, self.synchronize(&surface)?, "stale window at pass finish")?;
                (Destination::Window(surface, capture), pass)
            }
            None => {
                let target = surface.selection.as_ref().ok_or(NC_E_INVALID_ARG)?;
                if size != target.info.size {
                    return Err(NC_E_INVALID_ARG.into());
                }
                let pass = Pass::target(target, ops)?;
                (Destination::Target(surface), pass)
            }
        };
        Ok(Op::Pass(dest, pass, Some(commands)))
    }

    /// Retire completed work before preparing the next submission.
    pub(super) fn prepare_submission(&mut self) -> Result<(), RenderError> {
        self.render.require_idle()?;
        self.driver.retire().map_err(failure)?;
        self.collect_result()
    }
    /// Implement one-operation receipt APIs without a public builder handle.
    /// Reserve before the first client callback just like an explicit batch.
    pub(super) fn single(&mut self, build: impl FnOnce(&mut Self) -> Result<Op<B>, RenderError>) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        let reservation = self.work.reserve(&self.success)?;
        let plan = (|| -> Result<_, RenderError> {
            self.collect_result()?;
            self.render.require_idle()?;
            let op = build(self)?;

            let mut list = crate::gpu::resource::batch::reserve(1)?;
            list.push(op);
            Ok(list)
        })();
        match plan {
            Ok(list) => self.submit_entries(list, reservation),
            Err(e) if e.status == RENDER_E_WINDOW_RETRY => completion::rejected(self.cleanup::<()>(Err(e)).unwrap_err()),
            Err(e) => {
                self.collect();
                completion::rejected(e)
            }
        }
    }
    /// Detach before reserving the receipt. A failed terminal attempt consumes
    /// this draft even if no receipt can be allocated.
    pub(super) fn single_pass(
        &mut self,
        pass: ComMut<'_, IRenderPassAbi>,
        ops: GpuPassInfo,
        window: Option<ComOption<Rect>>,
    ) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        let commands = match self.finish_pass(pass) {
            Ok(commands) => commands,
            Err(e) => return completion::rejected(e.into()),
        };
        self.single(|device| {
            if commands.inputs().next().is_some() {
                return Err(RENDER_E_STATE.into());
            }
            let entry = device.pass_entry(commands, ops, window)?;
            device.prepare_submission()?;
            Ok(entry)
        })
    }

    /// The private blit enters the same preparation path as a recorded pass.
    pub(super) fn submit_blit(
        &mut self,
        surface: ComRef<'_, IRenderSurfaceAbi>,
        src: ComRef<'_, IRenderSurfaceAbi>,
        blit: GpuBlit,
        capture: ComOption<Rect>,
    ) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.single(|device| {
            let target = device.resources.get(surface)?.borrow().target.clone();
            target.drawable()?;
            let (ops, commands) = device.prepare_window_blit(&target, src, blit)?;
            device.pass_entry(commands, ops, Some(capture))
        })
    }

    /// Authenticate both handles before consumption. Reserve only after all
    /// validation succeeds so an unsuccessful add preserves the prefix.
    pub(super) fn batch_add_pass(
        &mut self,
        batch: ComMut<'_, IRenderBatchAbi>,
        pass: ComMut<'_, IRenderPassAbi>,
        ops: GpuPassInfo,
        window: Option<ComOption<Rect>>,
    ) -> Result<PassIndex, NcStatus> {
        let builder = self.resources.get(batch.as_com_ref())?;
        let commands = self.finish_pass(pass)?;
        {
            let builder = builder.borrow();
            builder.check()?;
            let entries = builder.list.as_ref().ok_or(RENDER_E_STATE)?;
            for input in commands.inputs() {
                check_input(entries, input)?;
            }
        }
        let entry = match self.pass_entry(commands, ops, window) {
            Err(e) if e.status == RENDER_E_WINDOW_RETRY => return self.cleanup(Err(e)).map_err(|e| e.status),
            result => result.map_err(|e| e.status)?,
        };
        self.collect_storage()?;
        builder.borrow_mut().push(entry)
    }
    /// A blit uses the most recent earlier writes to its two endpoints.
    pub(super) fn batch_add_blit(
        &mut self,
        batch: ComMut<'_, IRenderBatchAbi>,
        src: ComRef<'_, IRenderSurfaceAbi>,
        dst: ComRef<'_, IRenderSurfaceAbi>,
        blit: GpuBlit,
    ) -> Result<PassIndex, NcStatus> {
        self.render.require_idle()?;
        self.resources.get(batch.as_com_ref())?.borrow().check()?;
        let src = self.resources.get(src)?.borrow().target.clone();
        let dst = self.resources.get(dst)?.borrow().target.clone();
        crate::gpu::blit::check_rect(blit.src_rect, target(&src)?.info.size)?;
        crate::gpu::blit::check_rect(blit.dst_rect, target(&dst)?.info.size)?;
        if dst.samples() != 1 {
            return Err(RENDER_E_UNSUPPORTED);
        }
        self.collect_storage()?;
        let builder = self.resources.get(batch.as_com_ref())?;
        let mut builder = builder.borrow_mut();

        builder.push(Op::Blit(src, dst, blit))
    }
    /// Consume a registered builder, including on preflight rejection.
    pub(super) fn submit_batch(&mut self, batch: ComMut<'_, IRenderBatchAbi>) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        let entries = match self
            .resources
            .get(batch.as_com_ref())
            .and_then(|b| b.borrow_mut().list.take().ok_or(RENDER_E_STATE))
        {
            Ok(entries) => entries,
            Err(e) => return completion::rejected(e.into()),
        };
        let reservation = self.work.reserve(&self.success)?;
        if let Err(error) = self.prepare_submission() {
            drop(entries);
            return completion::rejected(self.cleanup::<()>(Err(error)).unwrap_err());
        }
        self.submit_entries(entries, reservation)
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
            let work = Work::DepthCopy;
            let prepared = self.driver.prepare(
                frame,
                work,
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
        let commands = self.blit_commands(draw, &cache, &cache.target, size);
        self.render.discard_dropped_pass();
        let work = Work::Draw(commands?);
        let write = heads.blit_write(destination)?;
        let prepared = self.driver.prepare(
            frame,
            work,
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
        pass: &Pass,
        commands: PassCommands<B>,
        queries: &mut query::Results,
    ) -> Result<(D::Prepared, PassImages<B::Image>), RenderError> {
        let target = target(surface)?;
        let init = pass.resolve(heads, target)?;
        let work = Work::Draw(commands);
        let writes = heads.writes(target)?;
        let prepared = self.driver.prepare(pass.frame, work, Some(init), Some(queries))?;
        let images = D::prepared_images(&prepared);
        if crate::gpu::blit::color_mask(&images.colors) != target.mask() || images.depth.is_some() != target.depth.is_some() {
            return Err(RENDER_E_BACKEND.into());
        }
        for write in writes.colors.into_iter().flatten() {
            write.accept(&images.colors, pass.stores);
        }
        if let Some(write) = writes.depth {
            write.accept_depth(images.depth.clone(), pass.store);
        }
        Ok((prepared, images))
    }
    /// Reserve one report before any native work, regardless of pass count.
    /// All staged heads die together if any preflight check fails.
    fn submit_entries(&mut self, mut entries: Vec<Op<B>>, mut reservation: completion::Reservation) -> Result<ComBox<IGpuSubmissionAbi>, NcStatus> {
        let mut heads = StagedHeads::default();
        let mut capture = None;
        let mut result = None;
        let plan = (|| -> Result<_, RenderError> {
            self.render.require_idle()?;
            let entries = &mut entries;
            // A window is always last. Its provider can release a receipt
            // or builder during the final extent check.
            let window = match &entries.last().ok_or(NC_E_INVALID_ARG)? {
                Op::Pass(Destination::Window(target, _), pass, _) => {
                    check_window_extent(
                        crate::gpu::replay::size(pass.frame),
                        self.synchronize(target)?,
                        "stale batch window at submission",
                    )?;
                    Some(crate::gpu::replay::size(pass.frame))
                }
                _ => None,
            };
            self.work.maintain();
            self.collect_result()?;
            let mut outputs = crate::gpu::resource::batch::reserve(entries.len())?;
            let mut passes = crate::gpu::resource::batch::reserve(entries.len() + 1)?;

            for entry in entries.iter() {
                let (surface, point) = match entry {
                    Op::Pass(dest, pass, _) => match dest {
                        Destination::Window(_, rect) => {
                            if let Some(rect) = rect {
                                let read = PixelRead::window(crate::gpu::replay::size(pass.frame), *rect)?;
                                result = Some(transfer::Readback(crate::gpu::resource::zeroed(read.len)?));
                                capture = Some(WindowCapture { read, fence: None });
                            }
                            continue;
                        }
                        Destination::Target(surface) => (surface, None),
                    },
                    Op::Blit(from, to, blit) => {
                        heads.stage(target(from)?.blit_plane(blit.src)?)?;
                        (to, Some(blit.dst))
                    }
                };
                let selection = target(surface)?;
                if let Some(point) = point {
                    heads.stage(selection.blit_plane(point)?)?;
                } else {
                    for plane in selection.colors.iter().flatten().chain(&selection.depth) {
                        heads.stage(plane)?;
                    }
                }
            }
            reservation.queries.reserve_passes(entries.len())?;
            for (i, entry) in entries.iter_mut().enumerate() {
                let queries = reservation.queries.pass(i);
                let (prepared, images) = match entry {
                    Op::Pass(Destination::Target(surface), pass, work) => {
                        self.plan_pass(&mut heads, surface, pass, work.take().ok_or(RENDER_E_STATE)?, queries)?
                    }
                    Op::Blit(src, dst, region) => self.plan_blit(&mut heads, src, dst, *region)?,
                    Op::Pass(Destination::Window(_surface, _), pass, work) => {
                        let prepared = self
                            .driver
                            .prepare(pass.frame, Work::Draw(work.take().ok_or(RENDER_E_STATE)?), None, Some(queries))?;
                        let info = self.driver.window_info(crate::gpu::replay::size(pass.frame))?;
                        if capture.is_some() && info.window_capture == GpuSupport::Unsupported {
                            return Err(RENDER_E_UNSUPPORTED.into());
                        }
                        let images = D::prepared_images(&prepared);
                        #[cfg(any(feature = "wgpu", feature = "vulkan"))]
                        if let Some(source) = &images.colors[0] {
                            passes.push(prepared);
                            let present = self.prepare_presentation(_surface, crate::gpu::replay::size(pass.frame), source)?;
                            passes.push(present);
                            outputs.push(images);
                            continue;
                        }
                        (prepared, images)
                    }
                };
                passes.push(prepared);
                outputs.push(images);
            }

            if let Some(size) = window {
                check_window_extent(size, self.selected_size()?, "stale batch drawable before issue")?;
            }
            Ok((passes, outputs))
        })();
        let (passes, outputs) = match plan {
            Ok(pair) => pair,
            Err(error) => {
                // Drop query pools before cleanup. GL destruction can lose the context.
                drop((entries, heads, capture, result, reservation));
                return completion::rejected(self.cleanup::<()>(Err(error)).unwrap_err());
            }
        };
        let issued = self.driver.issue_batch(
            crate::gpu::backends::Delivery::Receipt,
            passes,
            &outputs,
            capture.as_mut(),
            #[cfg(all(feature = "glow", any(test, feature = "test-support")))]
            &mut self.last_pixels,
        );
        let outcome = match issued {
            Issue::Rejected(e) => {
                drop((entries, outputs, heads, capture, result, reservation));
                return completion::rejected(self.cleanup::<()>(Err(e)).unwrap_err());
            }
            Issue::Submitted(fence) => {
                heads.publish();
                let proof = transfer::SubmissionFence::batch(Some(fence), outputs, entries);
                self.work.register(reservation, Ok((proof, result)))
            }
            Issue::Failed(error, fence) => {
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
