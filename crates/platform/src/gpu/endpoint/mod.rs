//! The exclusive COM owner is also the only execution path.
//! The native driver is selected at compile time. Test fixtures can substitute
//! a CPU driver while exercising the same generated interfaces and validator.
use crate::{
    render::{abi::*, backend::abi::*, source::DriverIdentity},
    gpu::{
        native::NativeResources,
        record::{Block, RenderState},
        target::{SubmissionTarget, SurfaceTarget},
        resource::{ResourceManager, ResourceGroup, TextureVersion, TextureRecord, SurfaceRecord, same_domain},
    },
};
use neocogi_com_sdk::{com_object, ComBox, ComArc, ComInterface, ComRef, ComResult, NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_MEMORY, NC_E_NOT_FOUND};
use std::rc::{Rc, Weak};
use crate::render::{FrameInfo, Color, prelude::Dimensioni};

mod capabilities;
#[cfg(feature = "extended-rendering")]
mod completion;
mod encoder;
pub(crate) mod execute;
#[cfg(any(test, feature = "test-support"))]
pub(crate) mod fixture;
mod prepared;
#[cfg(feature = "extended-rendering")]
mod transfer;
use prepared::{ValidatedBlocks, Submission};
#[cfg(feature = "extended-rendering")]
use crate::gpu::{
    blit::{ColorInit, Colors, Images, PassInit, PassImages, DepthInit},
    readback::WindowCapture,
    query,
};
mod resources;
mod surface;
#[cfg(feature = "extended-rendering")]
mod targets;
pub(crate) use execute::NativeDevice;

#[com_object(persist = false, interfaces(IRenderDriverIdentity))]
/// A retained token owns no execution, drawable or native resources.
struct Identity;
impl IRenderDriverIdentity for Identity {}

/// Minted exactly once when a device is assembled.
fn new_driver_identity() -> DriverIdentity {
    ComArc::new(Identity)
}

/// Static dispatch over the build-selected renderer and a CPU test fixture.
/// No independently constructed driver crosses the COM boundary.
pub(crate) trait Driver<B: NativeResources>: Sized + 'static {
    /// Prepared native resources own everything needed for issue.
    type Prepared;
    /// A point in the execution order of this exact device.
    #[cfg(feature = "extended-rendering")]
    type Fence: crate::gpu::native::Fence;
    /// Record completion of all preceding work on this device.
    #[cfg(feature = "extended-rendering")]
    fn fence(&mut self) -> Result<Self::Fence, String>;
    /// A staged native copy may briefly wait for the source pixels.
    /// Browser calls must yield to the event loop before polling again.
    #[cfg(feature = "extended-rendering")]
    const COPY_WAIT_NS: u64 = if cfg!(target_arch = "wasm32") { 0 } else { 5_000_000_000 };
    /// Additional storage beyond the canonical result. Charge physical
    /// copy pitches and any extra scratch before issuing the native read.
    #[cfg(feature = "extended-rendering")]
    fn readback_bytes(read: crate::gpu::readback::PixelRead) -> Result<usize, NcStatus> {
        Ok(read.packed_len())
    }
    /// Copy a stored image rectangle into private native staging.
    #[cfg(feature = "extended-rendering")]
    fn read_pixels(&mut self, image: &Rc<B::Image>, read: crate::gpu::readback::PixelRead) -> Result<Self::Fence, String>;
    /// Initialize a new destination before accepting its copy.
    #[cfg(feature = "extended-rendering")]
    fn prepare_buffer(&mut self, buffer: &crate::gpu::resource::BufferVersion<B>) -> Result<(), String>;
    /// Borrow the real physical owner without caching a second core.
    fn core_ref(&self) -> &Rc<B::Core>;
    /// Select the owning context before destruction, including early failure.
    fn select(&self) -> Result<(), String>;
    /// Vulkan performs the final drawable check when preparing the swapchain.
    const VALIDATES_WINDOW_SIZE: bool = false;
    /// Preserve backend-specific loss diagnostics where a report is available.
    fn window_size(&self, extent: &IRenderExtentWrapper) -> Result<Size, RenderError> {
        Ok(extent.size().into_result()?)
    }
    /// Report the active presentation format and logical renderable aspects
    /// without acquiring, clearing or resizing the window.
    #[cfg(feature = "extended-rendering")]
    fn window_info(&self, size: Size) -> Result<GpuTargetInfo, NcStatus>;
    /// Reserve a fresh, fixed native allocation without pinning its first
    /// writer behind a pending queue upload. No handle has been published.
    fn reserve_buffer(&mut self, buffer: &crate::gpu::resource::BufferVersion<B>) -> Result<(), String>;
    /// Drain last-owner packets without polling queues or ending active work.
    /// True means destruction may have released more application handles.
    fn drain_released(&mut self) -> Result<bool, String>;
    /// Reclaim work only when completion is proven.
    fn retire(&mut self) -> Result<(), String>;
    /// Allocate and initialize an immutable native image.
    fn upload_image(&mut self, size: Size, pixels: Option<&[u8]>) -> Result<Rc<B::Image>, String>;
    /// Prepare an imported version without acquiring a target.
    fn prepare_image(&mut self, texture: Rc<TextureVersion<B>>) -> Result<(), String>;
    /// Finish fallible resource preparation before target acquisition.
    /// An explicit Load supplies the exact previous accepted image. All
    /// blits preserve untouched pixels or start with transparent black.
    fn prepare(
        &mut self,
        frame: FrameInfo,
        blocks: ValidatedBlocks<'_, B>,
        #[cfg(feature = "extended-rendering")] init: Option<PassInit<B::Image>>,
        #[cfg(feature = "extended-rendering")] queries: Option<&mut query::Results>,
    ) -> Result<Self::Prepared, RenderError>;
    /// Snapshot the private destinations. Only the caller accepting the
    /// entire pass after execution can make their contents visible.
    #[cfg(feature = "extended-rendering")]
    fn prepared_images(prepared: &Self::Prepared) -> PassImages<B::Image>;
    /// Consume a fully prepared list without borrowing the stream or resource table.
    fn execute(
        &mut self,
        prepared: Self::Prepared,
        #[cfg(feature = "extended-rendering")] capture: Option<&mut WindowCapture<Self::Fence>>,
        #[cfg(all(feature = "glow", any(test, feature = "test-support")))] pixels: &mut Vec<u8>,
    ) -> Result<Option<Rc<B::Image>>, RenderError>;
    /// Check the canvas generation before a backing resize.
    #[cfg(target_arch = "wasm32")]
    fn synchronize(&self, canvas: &web_sys::HtmlCanvasElement) -> Result<(), String>;
}

#[cfg_attr(feature = "extended-rendering",com_object(persist=false,interfaces(IRenderDevice,IRenderCompletion,IRenderTransfer,IRenderTargets),ownership=exclusive))]
#[cfg_attr(not(feature = "extended-rendering"),com_object(persist=false,interfaces(IRenderDevice),ownership=exclusive))]
/// Own one renderer directly. Field order keeps the driver and extent alive
/// until command payloads and resource tables have released their references.
pub(crate) struct Device<B: NativeResources, D: Driver<B>> {
    /// Immutable public ceilings negotiated before the device is exposed.
    limits: GpuLimits,
    /// Native format limits frozen at device creation.
    sampled_formats: capabilities::SampledFormats,
    /// Exclusive CPU recorder and frame scratch space.
    render: RenderState<B>,
    /// All mutable resource storage and handle registrations.
    resources: ResourceManager<B>,
    /// Submitted operations outlive their public handles and retire before the driver.
    #[cfg(feature = "extended-rendering")]
    work: completion::Queue<transfer::SubmissionFence<B, D::Fence>>,
    /// At most one pending import read for copies into device storage.
    /// It cannot hold a destination borrow across a caller retry.
    #[cfg(feature = "extended-rendering")]
    staging: Option<transfer::Staging<B, D::Fence>>,
    /// At most one in-progress multi-plane attachment export.
    #[cfg(feature = "extended-rendering")]
    export: Option<targets::Export<B, D::Fence>>,
    /// The concrete renderer, fixed for the lifetime of this object.
    driver: D,
    /// Stable child metadata, minted only by this device.
    identity: DriverIdentity,
    /// Bound to the selected writer before opening this device.
    compiler: ComArc<ShaderCompilerAbi>,
    /// Separate projection for callback-safe metadata observation.
    extent: ComArc<IRenderExtentAbi>,
    /// Reuse the immutable empty success result.
    success: ComArc<IRenderOutcomeAbi>,
    /// DOM element owned by this WebGL generation.
    #[cfg(target_arch = "wasm32")]
    canvas: Option<web_sys::HtmlCanvasElement>,
    /// Only a locally created test observer knows this allocation lifetime.
    #[cfg(any(test, feature = "test-support"))]
    alive: Rc<()>,
    /// Native test readback before presentation.
    #[cfg(all(feature = "glow", any(test, feature = "test-support")))]
    last_pixels: Vec<u8>,
}
impl<B: NativeResources, D: Driver<B>> Drop for Device<B, D> {
    fn drop(&mut self) {
        // GL needs the owning context while releasing native allocations.
        // Loss paths remain responsible for abandoning invalid native handles.
        let _ = self.driver.select();
        self.render = RenderState::new();
        self.resources = ResourceManager::new();
        #[cfg(feature = "extended-rendering")]
        self.staging.take();
        #[cfg(feature = "extended-rendering")]
        self.export.take();
        let _ = self.driver.retire();
    }
}

impl<B: NativeResources, D: Driver<B>> Device<B, D> {
    /// A prepared block slice or transfer queue can borrow the rest of
    /// the device. Reclaim storage before charging that operation's quota.
    /// GLES destruction can release another registration in an earlier
    /// table. Every retry destroyed a packet and the exclusive device
    /// prevents a callback from adding resources through this endpoint.
    fn reclaim(resources: &mut ResourceManager<B>, driver: &mut D) -> Result<(), RenderError> {
        loop {
            resources.remove_dropped_handles();
            if !driver.drain_released().map_err(failure)? {
                return Ok(());
            }
        }
    }

    /// Discard expired auxiliary snapshots before storage admission. Draws
    /// must save a failed selection before observing any concurrent closure.
    fn reclaim_recording(&mut self) -> Result<(), RenderError> {
        self.render.discard_dropped_frame();
        #[cfg(feature = "extended-rendering")]
        transfer::Staging::collect(&mut self.staging);
        #[cfg(feature = "extended-rendering")]
        targets::Export::collect(&mut self.export, &self.resources);
        Self::reclaim(&mut self.resources, &mut self.driver)
    }

    /// A provider may abandon a frame during destruction, even on failure.
    fn collect_result(&mut self) -> Result<(), RenderError> {
        let result = self.reclaim_recording();
        self.render.discard_dropped_frame();
        result
    }

    /// Encoder operations expose only the status of a failed selection.
    fn collect_storage(&mut self) -> Result<(), NcStatus> {
        self.collect_result().map_err(|error| error.status)
    }

    /// Cleanup after an operation already has a result. Never replace an
    /// accepted submission or an earlier error with a destructor failure.
    /// A lost native context stays failed on every subsequent selection.
    fn collect(&mut self) {
        let _ = self.collect_storage();
    }

    /// Both the controller and the physical device can disappear during
    /// context selection. A physical failure retains its own diagnostic.
    fn check_group_and_storage(&self, group: &ResourceGroup<B>) -> Result<(), RenderError> {
        group.ensure_open()?;
        if !Rc::ptr_eq(self.driver.core_ref(), &group.target.core) {
            return Err(RENDER_E_OWNER.into());
        }
        B::storage_available(self.driver.core_ref()).map_err(failure)?;
        group.ensure_open()?;
        Ok(())
    }

    /// A resource callback can abandon a recording even on failure. Release
    /// its commands before propagating the original selection result. Draws
    /// handle selection separately so rejection can retain the first error.
    fn select_resource_storage(&mut self, group: &ResourceGroup<B>) -> Result<(), RenderError> {
        let result = self.check_group_and_storage(group);
        self.render.discard_dropped_frame();
        result
    }

    /// Mutable browser synchronization is a device operation, separate from observation.
    fn synchronize(&mut self) -> Result<Size, RenderError> {
        self.render.require_idle()?;
        #[cfg(target_arch = "wasm32")]
        if let Some(canvas) = &self.canvas {
            self.driver.synchronize(canvas).map_err(failure)?;
        }
        self.driver.window_size(&self.extent)
    }

    /// Keep failures per call. A successful frame allocates no diagnostic data.
    fn complete(&self, result: Result<(), RenderError>, operation: &str) -> ComArc<IRenderOutcomeAbi> {
        match result {
            Ok(()) => self.success.clone(),
            Err(error) => operation_result(Err(error.context(operation))),
        }
    }
    /// Submission intake may release the final sealed blocks and images.
    /// Prune weak records only after the borrowed block slice is gone.
    fn collect_submitted(&mut self) {
        self.collect();
        self.resources.blocks.retain(|_, v| v.strong_count() != 0);
        self.resources.textures.retain(|_, v| v.strong_count() != 0);
    }

    /// A real failure wins over cleanup. Retry is legal only after successful cleanup.
    fn cleanup<T>(&mut self, result: Result<T, RenderError>) -> Result<T, RenderError> {
        self.collect_submitted();
        #[cfg(feature = "extended-rendering")]
        self.work.maintain();
        let cleanup = self.driver.retire().map_err(failure);
        self.render.discard_dropped_frame();
        match result {
            Err(error) if error.status == RENDER_E_WINDOW_RETRY => cleanup.and(Err(error)),
            result => result.and_then(|value| cleanup.map(|()| value)),
        }
    }

    /// Validate the envelope before provider calls, then snapshot each block.
    /// The final size read can revoke any group, even one seen in the first block.
    fn submit(
        &mut self,
        target: SubmissionTarget<'_, B>,
        info: RenderInfo,
        stream: ComRef<'_, IRenderStreamAbi>,
        #[cfg(feature = "extended-rendering")] explicit: Option<FrameInfo>,
        #[cfg(feature = "extended-rendering")] queries: Option<&mut query::Results>,
        #[cfg(feature = "extended-rendering")] capture: Option<&mut WindowCapture<D::Fence>>,
    ) -> Result<Option<Rc<B::Image>>, RenderError> {
        self.render.require_idle()?;
        prepared::validate_info(info)?;
        let window = matches!(target, SubmissionTarget::Framebuffer);
        if window && self.synchronize()? != info.size {
            return Err(RenderError::new(NC_E_INVALID_ARG, "submitted frame size differs from the window drawable size"));
        }
        let result = (|| {
            let mut submission = Submission::new(&mut self.render.prepared);
            submission.read(info, stream, &self.resources)?;
            // The stream may have dropped unrelated resources, including
            // the last owner of storage needed for variant admission.
            #[cfg(feature = "extended-rendering")]
            Self::reclaim(&mut self.resources, &mut self.driver)?;
            #[cfg(feature = "extended-rendering")]
            let batch = submission.validate(self.driver.core_ref(), target)?;
            // Vulkan validates authoritative swapchain dimensions during prepare_window.
            if window && !D::VALIDATES_WINDOW_SIZE && self.driver.window_size(&self.extent)? != info.size {
                return Err(RenderError::new(NC_E_INVALID_ARG, "window drawable size changed during frame preparation"));
            }
            #[cfg(feature = "extended-rendering")]
            if queries.is_some() && batch.has_queries() {
                // Waiting on an earlier receipt proves completion but the
                // native commands can still hold the slot map and pool.
                // Retire both those owners and receipts dropped by providers.
                self.driver.retire().map_err(failure)?;
                self.work.maintain();
                batch.recheck()?;
            } else if window && !D::VALIDATES_WINDOW_SIZE {
                batch.recheck()?;
            }
            #[cfg(not(feature = "extended-rendering"))]
            let batch = submission.validate(self.driver.core_ref(), target)?;
            let packed = || {
                let [r, g, b, a] = info.clear.to_le_bytes();
                FrameInfo::try_new(Dimensioni::new(info.size.width, info.size.height), Color { r, g, b, a }).map_err(|_| NC_E_INVALID_ARG)
            };
            #[cfg(feature = "extended-rendering")]
            let frame = match explicit {
                Some(frame) => frame,
                None => packed()?,
            };
            #[cfg(not(feature = "extended-rendering"))]
            let frame = packed()?;
            let prepared = self.driver.prepare(
                frame,
                batch,
                #[cfg(feature = "extended-rendering")]
                None,
                #[cfg(feature = "extended-rendering")]
                queries,
            )?;
            // Vulkan may replace the swapchain during preparation. Validate
            // against that generation before acquiring or executing anything.
            #[cfg(feature = "extended-rendering")]
            if explicit.is_some() {
                let current = self.driver.window_info(info.size)?;
                if capture.is_some() && current.window_capture == GpuSupport::Unsupported {
                    return Err(RENDER_E_UNSUPPORTED.into());
                }
            }
            #[cfg(all(feature = "extended-rendering", any(feature = "vulkan", feature = "wgpu")))]
            if window && let Some(image) = D::prepared_images(&prepared).colors[0].clone() {
                let originals = submission.retain_blocks()?;
                drop(submission);
                self.present_intermediate(info.size, prepared, &image, &originals, capture)?;
                // Retain the source of the standalone read in its completion ticket.
                return Ok(Some(image));
            }
            self.driver.execute(
                prepared,
                #[cfg(feature = "extended-rendering")]
                capture,
                #[cfg(all(feature = "glow", any(test, feature = "test-support")))]
                &mut self.last_pixels,
            )
        })();
        self.cleanup(result)
    }
}
/// Classify validation errors independently from driver failures.
fn preparation_error(status: NcStatus) -> RenderError {
    RenderError::from(status).context("frame preparation")
}
/// Copy a driver failure into the operation's owned outcome.
fn failure(message: String) -> RenderError {
    RenderError::new(RENDER_E_BACKEND, message)
}

/// Canonical address for retained COM identities.
pub(crate) fn identity<I: ComInterface>(value: &ComArc<I>) -> usize {
    value.as_raw().object as usize
}

impl<B: NativeResources, D: Driver<B>> IRenderDriverBound for Device<B, D> {
    fn driver_identity(&self) -> ComResult<DriverIdentity, NcStatus> {
        ComResult::Ok(self.identity.clone())
    }
}
impl<B: NativeResources, D: Driver<B>> IRenderDevice for Device<B, D> {
    fn extent(&self) -> ComResult<ComArc<IRenderExtentAbi>, NcStatus> {
        ComResult::Ok(self.extent.clone())
    }
    fn synchronize_size(&mut self) -> ComResult<Size, NcStatus> {
        self.synchronize().map_err(|e| e.status).into()
    }
    fn blit_window_result(&mut self, src: ComRef<'_, IRenderSurfaceAbi>, blit: GpuBlit) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        #[cfg(feature = "extended-rendering")]
        return self.submit_window(completion::Window::Blit(src, blit), neocogi_com_sdk::ComOption::None).into();
        #[cfg(not(feature = "extended-rendering"))]
        {
            let _ = (src, blit);
            ComResult::Err(RENDER_E_UNSUPPORTED)
        }
    }
    fn submit_window_result(
        &mut self,
        pass: GpuPassInfo,
        stream: ComRef<'_, IRenderStreamAbi>,
        capture: neocogi_com_sdk::ComOption<Rect>,
    ) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        #[cfg(feature = "extended-rendering")]
        return self.submit_window(completion::Window::Draw(pass, stream), capture).into();
        #[cfg(not(feature = "extended-rendering"))]
        {
            let _ = (pass, stream, capture);
            ComResult::Err(RENDER_E_UNSUPPORTED)
        }
    }
    fn render_window_result(&mut self, info: RenderInfo, stream: ComRef<'_, IRenderStreamAbi>) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        let result = self
            .submit(
                SubmissionTarget::Framebuffer,
                info,
                stream,
                #[cfg(feature = "extended-rendering")]
                None,
                #[cfg(feature = "extended-rendering")]
                None,
                #[cfg(feature = "extended-rendering")]
                None,
            )
            .map(|_| ());
        ComResult::Ok(self.complete(result, "render window"))
    }
    fn create_image_result(&mut self, size: Size, pixels: InitialGpuData<'_>) -> ComResult<ComBox<ITextureCreationResultAbi>, NcStatus> {
        self.render.discard_dropped_frame();
        let result = (|| -> Result<_, RenderError> {
            let len = rgba_bytes(size)?;
            self.check_texture_size(size)?;
            // Host images have no resource group. Use the same bounded reader as
            // group resources without granting this path access to a group.
            let bytes = match pixels {
                InitialGpuData::None => None,
                InitialGpuData::Some(source) => {
                    if source.byte_count().into_result()? != len as u64 {
                        return Err(NC_E_INVALID_ARG.into());
                    }
                    let mut bytes = crate::gpu::resource::zeroed(len)?;
                    crate::gpu::resource::read_bytes::<B>(None, source, &mut bytes)?;
                    Some(bytes)
                }
            };
            self.driver.upload_image(size, bytes.as_deref()).map_err(failure)
        })();
        let result = self
            .cleanup(result)
            .and_then(|image| Ok(self.resources.register_texture(self.identity.clone(), image)?));
        ComResult::Ok(texture_creation_result(result.map_err(|e| e.context("create native texture"))))
    }
}
#[cfg(feature = "extended-rendering")]
impl<B: NativeResources, D: Driver<B>> IRenderCompletion for Device<B, D> {
    fn fence_result(&mut self) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.insert_fence().into()
    }
    fn poll(&mut self, work: ComRef<'_, IGpuSubmissionAbi>) -> ComResult<GpuCompletion, NcStatus> {
        self.wait(work, 0)
    }
    fn wait(&mut self, work: ComRef<'_, IGpuSubmissionAbi>, timeout_ns: u64) -> ComResult<GpuCompletion, NcStatus> {
        self.work.wait(work, timeout_ns).into()
    }
    fn wait_gpu(&mut self, work: ComRef<'_, IGpuSubmissionAbi>) -> ComResult<(), NcStatus> {
        self.work.wait_gpu(work).into()
    }
    fn readback(&mut self, work: ComRef<'_, IGpuSubmissionAbi>, output: neocogi_com_sdk::NcOutputWriter<'_, u8>) -> ComResult<(), NcStatus> {
        self.work.readback(work, output).into()
    }
    fn feedback_info(&mut self, work: ComRef<'_, IGpuSubmissionAbi>, index: GpuResultIndex, slot: u32) -> ComResult<GpuFeedbackInfo, NcStatus> {
        self.work.feedback(work, index, slot).map(|o| o.info).into()
    }
    fn feedback_buffer(
        &mut self,
        work: ComRef<'_, IGpuSubmissionAbi>,
        index: GpuResultIndex,
        slot: u32,
        resources: ComRef<'_, IRenderResourcesAbi>,
    ) -> ComResult<ComBox<IGpuBufferAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let group = self.resources.resource_group(resources)?;
            let data = self.work.feedback(work, index, slot)?.data.clone();
            data.authorize(&group)?;
            self.select_resource_storage(&group).map_err(|e| e.status)?;
            self.collect_storage()?;
            group.ensure_open()?;
            let buffer = crate::gpu::resource::BufferObject::feedback(&group, self.resources.content_key()?, &data)?;
            self.resources.register_buffer(self.identity.clone(), buffer)
        })
    }
    fn store_feedback_result(
        &mut self,
        work: ComRef<'_, IGpuSubmissionAbi>,
        index: GpuResultIndex,
        slot: u32,
        dst: neocogi_com_sdk::ComMut<'_, IGpuBufferAbi>,
        dst_offset: u64,
    ) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.store_feedback(work, index, slot, dst.as_com_ref(), dst_offset)
    }
    fn query_result(&mut self, work: ComRef<'_, IGpuSubmissionAbi>, index: GpuResultIndex) -> ComResult<u64, NcStatus> {
        self.work.query_result(work, index).into()
    }
    fn completion_result(&mut self, work: ComRef<'_, IGpuSubmissionAbi>) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        self.work.outcome(work, &self.success).into()
    }
}
impl<B: NativeResources, D: Driver<B>> IRenderHost for Device<B, D> {
    fn maintain_result(&mut self) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        let result = self.cleanup(Ok(()));
        ComResult::Ok(self.complete(result, "maintain renderer"))
    }
    fn create_surface(&mut self, desc: RenderSurfaceDesc) -> ComResult<ComArc<IRenderSurfaceAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.collect_storage()?;
            self.resources
                .create_surface(self.identity.clone(), self.driver.core_ref().clone(), desc, &self.limits)
        })
    }
    fn surface_size(&mut self, surface: ComRef<'_, IRenderSurfaceAbi>) -> ComResult<Size, NcStatus> {
        self.render.discard_dropped_frame();
        match self.resources.surfaces.get(surface) {
            Ok(record) => match record.image_size {
                Some(size) => ComResult::Ok(size),
                None => self.extent.size(),
            },
            Err(error) => ComResult::Err(error),
        }
    }
    fn resize(&mut self, surface: ComRef<'_, IRenderSurfaceAbi>, size: Size) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.render.require_idle()?;
            let record = self.resources.surfaces.get_mut(surface)?;
            if record.target.kind() != RenderSurfaceKind::Image {
                return Err(NC_E_INVALID_ARG);
            }
            let extent = record.image_size.as_mut().ok_or(NC_E_INVALID_ARG)?;
            surface::validate_size(&self.limits, size)?;
            *extent = size;
            Ok(())
        })
    }
    fn completed_image(&mut self, surface: ComRef<'_, IRenderSurfaceAbi>) -> ComResult<ComArc<ITextureAbi>, NcStatus> {
        self.render.discard_dropped_frame();
        ComResult::from_fn(|| self.resources.surfaces.get(surface)?.completed.clone().ok_or(NC_E_NOT_FOUND))
    }
    fn render_image_result(
        &mut self,
        surface: ComRef<'_, IRenderSurfaceAbi>,
        info: RenderInfo,
        stream: ComRef<'_, IRenderStreamAbi>,
    ) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        let result = (|| -> Result<(), RenderError> {
            self.render.require_idle()?;
            let record = self.resources.surfaces.get(surface)?;
            if record.target.kind() != RenderSurfaceKind::Image || record.image_size != Some(info.size) || info.clear.to_le_bytes()[3] != 255 {
                return Err(NC_E_INVALID_ARG.into());
            }
            let target = record.target.clone();
            let image = self
                .submit(
                    SubmissionTarget::Exact(&target),
                    info,
                    stream,
                    #[cfg(feature = "extended-rendering")]
                    None,
                    #[cfg(feature = "extended-rendering")]
                    None,
                    #[cfg(feature = "extended-rendering")]
                    None,
                )?
                .ok_or(RENDER_E_BACKEND)?;
            let image = self.resources.register_texture(self.identity.clone(), image)?;
            self.resources.surfaces.get_mut(surface)?.completed = Some(image);
            Ok(())
        })();
        ComResult::Ok(self.complete(result, "render image"))
    }
    fn create_group(
        &mut self,
        limits: RenderGroupLimits,
        surface: ComRef<'_, IRenderSurfaceAbi>,
        permissions: RenderGroupPermissions,
    ) -> ComResult<ComBox<IRenderResourceGroupAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.collect_storage()?;
            let target = self.resources.surfaces.get(surface)?.target.clone();
            if !Rc::ptr_eq(self.driver.core_ref(), &target.core) {
                return Err(RENDER_E_OWNER);
            }
            self.resources.create_group(self.identity.clone(), target, limits, permissions)
        })
    }
    fn import_texture_result(
        &mut self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        image: ComRef<'_, ITextureAbi>,
    ) -> ComResult<ComBox<ITextureImportResultAbi>, NcStatus> {
        let result = (|| -> Result<_, RenderError> {
            self.render.discard_dropped_frame();
            let group = self.resources.resource_group(resources)?;
            if !group.permissions.import_images {
                return Err(RENDER_E_PERMISSION.into());
            }
            let record = self.resources.texture_record(image)?;
            if !record.compatible(self.driver.core_ref()) {
                return Err(RENDER_E_OWNER.into());
            }
            self.select_resource_storage(&group)?;
            self.collect_storage()?;
            group.ensure_open()?;
            Ok(self.resources.import_texture(self.identity.clone(), group, &record)?)
        })();
        ComResult::Ok(texture_import_result(result.map_err(|e| e.context("import texture"))))
    }
    fn prepare_texture_result(
        &mut self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        texture: ComRef<'_, IGpuTextureAbi>,
    ) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        let result = (|| -> Result<_, RenderError> {
            self.render.discard_dropped_frame();
            let group = self.resources.resource_group(resources)?;
            if !group.permissions.import_images {
                return Err(RENDER_E_PERMISSION.into());
            }
            let buffer = self.resources.gpu_textures.get(texture)?;
            same_domain(&group, &buffer.domain)?;
            let version = buffer.texture()?.clone();
            self.select_resource_storage(&group)?;
            let result = self.driver.prepare_image(version).map_err(failure);
            self.cleanup(result)?;
            group.ensure_open()?;
            Ok(())
        })();
        ComResult::Ok(self.complete(result, "prepare texture"))
    }
    fn begin_frame(&mut self) -> ComResult<ComBox<IRenderRecordingFrameAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.render.require_idle()?;
            let (handle, frame) = self.resources.create_frame_handle()?;
            self.render.begin_frame(frame)?;
            Ok(handle)
        })
    }
}

#[cfg(any(test, feature = "test-support"))]
impl NativeDevice {
    /// Weak observations cannot submit, select a context, or delay teardown.
    pub(crate) fn observe(&self) -> (Weak<()>, Weak<<execute::Backend as NativeResources>::Core>) {
        (Rc::downgrade(&self.alive), Rc::downgrade(self.driver.core_ref()))
    }
    /// Inspect quota after releasing objects whose public handles were dropped.
    pub(crate) fn live_bytes(&mut self, handle: ComRef<'_, IRenderResourcesAbi>) -> Result<u64, NcStatus> {
        self.collect();
        Ok(self.resources.resource_group(handle)?.account.live_bytes())
    }
    /// Check the final resource slot after a WebGL publication failure.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn can_allocate(&self, handle: ComRef<'_, IRenderResourcesAbi>) -> bool {
        self.resources.resource_group(handle).and_then(|g| g.account.resource()).is_ok()
    }
    /// Inspect a sealed block for a test-only native measurement.
    pub(crate) fn snapshot(&self, block: ComRef<'_, IRenderViewBlockAbi>) -> Result<Rc<Block<execute::Backend>>, NcStatus> {
        self.resources.block_snapshot(block)
    }
    /// Observe pending commands without entering the device or triggering collection.
    #[cfg(all(test, feature = "glow", target_os = "linux"))]
    pub(crate) fn audit_pending(&self, mesh: ComRef<'_, IGpuGeometryAbi>) -> u64 {
        self.resources.geometries.get(mesh).unwrap().domain.account.pending_bytes()
    }
    /// Copy the index identity, contents and dirty bit even after group revocation.
    #[cfg(all(test, feature = "glow", target_os = "linux"))]
    pub(crate) fn audit_indices(&self, mesh: ComRef<'_, IGpuGeometryAbi>) -> (usize, Vec<u8>, bool) {
        self.resources.geometries.get(mesh).unwrap().audit_indices()
    }
    /// Check draw accounting before abort discards the rejected frame.
    #[cfg(all(test, feature = "glow", target_os = "linux"))]
    pub(crate) fn audit_attempts(&self) -> (u32, u64) {
        self.render.audit_attempts()
    }
    /// Inspect an already revoked group without reopening it. Only the native
    /// regression test may compare bytes and charges across a failed operation.
    #[cfg(all(test, feature = "glow", target_os = "linux"))]
    pub(crate) fn audit_buffer(&self, buffer: ComRef<'_, IGpuBufferAbi>) -> (u64, Vec<u8>) {
        let storage = self.resources.buffer(buffer).unwrap();
        let account = &storage.domain.account;
        (account.live_bytes(), storage.committed_bytes())
    }
    /// Inspect the completed physical image for a native pixel comparison.
    #[cfg(all(test, feature = "glow"))]
    pub(crate) fn image(&self, handle: ComRef<'_, ITextureAbi>) -> Result<Rc<<execute::Backend as NativeResources>::Image>, NcStatus> {
        self.resources.texture_record(handle)?.native()
    }
    /// Check whether this image registration is still live.
    pub(crate) fn contains_image(&self, key: usize) -> bool {
        self.resources.textures.get(&key).is_some_and(|v| v.strong_count() > 0)
    }
    /// A surface owner may drop while its target and previous image remain valid.
    pub(crate) fn contains_surface(&self, key: usize) -> bool {
        self.resources.surfaces.contains(key)
    }
    /// Inspect CPU ownership after submission returns.
    #[cfg(test)]
    pub(crate) fn prepared_is_empty(&self) -> bool {
        self.render.prepared.is_empty()
    }
    /// Simulate a permanent surface failure through the real Vulkan observer.
    #[cfg(all(test, feature = "vulkan"))]
    pub(crate) fn inject_surface_loss(&self) {
        self.driver.surface_observer().inject_surface_loss();
    }
    /// The physical owner is accessible only through an exclusive, authenticated test borrow.
    #[cfg(any(feature = "glow", feature = "webgl"))]
    pub(crate) fn physical(&self) -> &Rc<<execute::Backend as NativeResources>::Core> {
        self.driver.core_ref()
    }
    /// Read a copy of the captured framebuffer before swap.
    #[cfg(feature = "glow")]
    pub(crate) fn pixels(&self) -> Vec<u8> {
        self.last_pixels.clone()
    }
}
