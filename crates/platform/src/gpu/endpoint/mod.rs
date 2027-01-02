//! The exclusive COM owner is also the only execution path.
//! The native driver is selected at compile time. Test fixtures can substitute
//! a CPU driver while exercising the same generated interfaces and validator.
use crate::{
    render::{abi::*, backend::abi::*, source::DriverIdentity},
    gpu::{
        native::{IssueState, NativeResources},
        record::{Block, RenderState},
        target::SurfaceTarget,
        resource::{ResourceManager, TextureVersion, TextureRecord, SurfaceRecord},
    },
};
use neocogi_com_sdk::{
    ComMut, ComOption, com_object, ComBox, ComArc, ComInterface, ComRef, ComResult, NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_MEMORY, NC_E_NOT_FOUND,
};
use std::rc::{Rc, Weak};
use crate::render::{FrameInfo, Color, prelude::Dimensioni};

pub(crate) mod batch;
mod capabilities;
mod completion;
mod encoder;
pub(crate) mod execute;
#[cfg(any(test, feature = "test-support"))]
pub(crate) mod fixture;
mod prepared;
mod transfer;
pub(crate) use transfer::{CopyStorage, DirectCopy};
#[cfg(not(feature = "vulkan"))]
pub(crate) use transfer::ImageArea;
#[cfg(test)]
pub(crate) use transfer::DIRECT_COPIES;
use prepared::{ValidatedBlocks, Submission};
use crate::gpu::{
    blit::{ColorInit, Colors, Images, PassInit, PassImages, DepthInit},
    readback::WindowCapture,
    query,
};
mod resources;
mod surface;
mod targets;
pub(crate) use execute::{NativeDevice, WindowState};

/// The window owns presentation authorization independently of public
/// surface references. Drop invalidates all views and prepared batches.
pub(crate) struct WindowBinding {
    /// Only this window may keep the presentation state alive.
    pub(crate) state: Rc<WindowState>,
    /// Repeated surface requests share this exact target.
    pub(crate) surface: ComArc<IRenderSurfaceAbi>,
}

#[com_object(persist = false, interfaces(IRenderDriverIdentity))]
/// A retained token owns no execution, drawable or native resources.
struct Identity;
impl IRenderDriverIdentity for Identity {}

/// Minted exactly once when a device is assembled.
pub(crate) fn new_driver_identity() -> DriverIdentity {
    ComArc::new(Identity)
}

/// Classify a successful drawable observation before any user commands issue.
/// No observation token distinguishes an initially incorrect positive size
/// from a resize. Both require a fresh recording, including after suspension.
pub(crate) fn check_window_extent(requested: Size, actual: Size, detail: &'static str) -> Result<(), RenderError> {
    if requested.width <= 0 || requested.height <= 0 || actual.width < 0 || actual.height < 0 {
        return Err(NC_E_INVALID_ARG.into());
    }
    if requested != actual {
        return Err(RenderError::new(RENDER_E_WINDOW_RETRY, detail));
    }
    Ok(())
}

/// Static dispatch over the build-selected renderer and a CPU test fixture.
/// No independently constructed driver crosses the COM boundary.
pub(crate) trait Driver<B: NativeResources>: Sized + 'static {
    /// Prepared native resources own everything needed for issue.
    type Prepared;
    /// A point in the execution order of this exact device.
    type Fence: crate::gpu::native::Fence;
    /// Record completion of all preceding work on this device.
    fn fence(&mut self, state: &mut IssueState) -> Result<Self::Fence, String>;
    /// Byte-copy granularity, independent of uniform and vertex alignment.
    const LINEAR_ALIGNMENT: usize = 1;
    /// Execute a validated native transfer exactly once.
    fn direct_copy(&mut self, state: &mut IssueState, copy: DirectCopy<'_, B>) -> Result<Self::Fence, RenderError>;
    /// Copy a stored image rectangle into private native staging.
    fn read_pixels(&mut self, state: &mut IssueState, image: &Rc<B::Image>, read: crate::gpu::readback::PixelRead) -> Result<Self::Fence, String>;
    /// Read an exact byte interval from the native allocation.
    fn read_linear(
        &mut self,
        state: &mut IssueState,
        source: &crate::gpu::resource::BufferVersion<B>,
        offset: usize,
        len: usize,
    ) -> Result<Self::Fence, RenderError>;
    /// Borrow the real physical owner without caching a second core.
    fn core_ref(&self) -> &Rc<B::Core>;
    /// Exchange only the native presentation state, retaining shared execution.
    fn replace_window(&mut self, next: execute::WindowTarget) -> Result<execute::WindowTarget, String>;
    /// Select the owning context before destruction, including early failure.
    fn select(&self) -> Result<(), String>;
    /// Stop queue work before releasing the device's resources and proofs.
    fn shutdown(&mut self) {
        let _ = self.select();
    }
    /// Vulkan performs the final drawable check when preparing the swapchain.
    const VALIDATES_WINDOW_SIZE: bool = false;
    /// Preserve backend-specific loss diagnostics where a report is available.
    fn window_size(&self, extent: &IRenderExtentWrapper) -> Result<Size, RenderError> {
        Ok(extent.size().into_result()?)
    }
    /// Report the active presentation format and logical renderable aspects
    /// without acquiring, clearing or resizing the window.
    fn window_info(&self, size: Size) -> Result<GpuTargetInfo, NcStatus>;
    /// Reserve a fresh, fixed native allocation without pinning its first
    /// writer behind a pending queue upload. No handle has been published.
    fn reserve_buffer(&mut self, buffer: &crate::gpu::resource::BufferVersion<B>) -> Result<(), String>;
    /// Export only a verified capture from the issuing device. Drivers
    /// without transform feedback never publish a nonempty slot.
    fn feedback_storage(&self, _: &crate::gpu::feedback::Output) -> Result<Rc<B::Buffer>, NcStatus> {
        Err(RENDER_E_UNSUPPORTED)
    }
    /// Reclaim work only when completion is proven.
    fn retire(&mut self) -> Result<(), String>;
    /// Allocate and initialize an immutable native image.
    fn upload_image(&mut self, size: Size, pixels: Option<&[u8]>) -> Result<Rc<B::Image>, RenderError>;
    /// Prepare an imported version without acquiring a target.
    fn prepare_image(&mut self, state: &mut IssueState, texture: Rc<TextureVersion<B>>) -> Result<(), RenderError>;
    /// Finish fallible resource preparation before target acquisition.
    /// An explicit Load supplies the exact previous accepted image. All
    /// blits preserve untouched pixels or start with transparent black.
    fn prepare(
        &mut self,
        frame: FrameInfo,
        blocks: ValidatedBlocks<B>,
        init: Option<PassInit<B::Image>>,
        queries: Option<&mut query::Results>,
    ) -> Result<Self::Prepared, RenderError>;
    /// Snapshot the private destinations. Only the caller accepting the
    /// entire pass after execution can make their contents visible.
    fn prepared_images(prepared: &Self::Prepared) -> PassImages<B::Image>;
    /// Poll completed native work after publishing the entire batch.
    /// Any late loss remains latched and cannot undo an accepted issue.
    fn finish_batch(&mut self) {}
    /// Execute all prepared operations under one completion proof.
    fn issue_batch(
        &mut self,
        delivery: crate::gpu::backends::Delivery,
        passes: Vec<Self::Prepared>,
        outputs: &[PassImages<B::Image>],
        capture: Option<&mut WindowCapture<Self::Fence>>,
        #[cfg(all(feature = "glow", any(test, feature = "test-support")))] pixels: &mut Vec<u8>,
    ) -> batch::Issue<Self::Fence>;
    /// Check the canvas generation before a backing resize.
    #[cfg(target_arch = "wasm32")]
    fn synchronize(&self, canvas: &web_sys::HtmlCanvasElement) -> Result<(), String>;
}

#[com_object(persist=false,interfaces(IRenderDevice,IRenderCompletion,IRenderTransfer,IRenderTargets),ownership=exclusive)]
/// Own one renderer directly. Field order keeps the driver and extent alive
/// through release of recording state and pending submissions. An escaped
/// resource independently retains its own native dependencies.
pub(crate) struct Device<B: NativeResources, D: Driver<B>> {
    /// Immutable public ceilings negotiated before the device is exposed.
    limits: GpuLimits,
    /// Native format limits frozen at device creation.
    sampled_formats: capabilities::SampledFormats,
    /// Exclusive CPU recorder and frame scratch space.
    render: RenderState<B>,
    /// Device identity and private resource state.
    resources: ResourceManager<B>,
    /// Submitted operations outlive their public handles and retire before the driver.
    work: completion::Queue<transfer::SubmissionFence<B, D::Fence>>,
    /// The concrete renderer, fixed for the lifetime of this object.
    driver: D,
    /// Bound to the selected writer before opening this device.
    compiler: ComArc<ShaderCompilerAbi>,
    /// Identifies the selected native presentation state without keeping a window open.
    active: Weak<WindowState>,
    /// Graphics-only attachments keep their original drawable. An application
    /// host transfers this ownership to its first window before initialization.
    attached: Option<Rc<WindowState>>,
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
        self.attached.take();
        // Retain all resources and standalone proofs through final synchronization.
        self.driver.shutdown();
    }
}

impl<B: NativeResources, D: Driver<B>> Device<B, D> {
    /// Each export owns an independent logical version of the same captured
    /// allocation. Check the actual native owner before importing storage.
    fn captured_buffer(&mut self, output: &crate::gpu::feedback::Output) -> Result<crate::gpu::resource::BufferObject<B>, NcStatus> {
        let native = self.driver.feedback_storage(output)?;
        crate::gpu::resource::BufferObject::captured(self.driver.core_ref(), self.resources.content_key()?, output.info.byte_len, native)
    }

    /// Discard abandoned recordings before checking for context loss.
    fn collect_result(&mut self) -> Result<(), RenderError> {
        self.finish_resource(Ok(()))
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

    /// Preserve physical failures across callbacks.
    fn check_storage(&self) -> Result<(), RenderError> {
        crate::gpu::native::physical::Device::storage_available(&**self.driver.core_ref()).map_err(failure)
    }

    /// A resource callback can abandon a recording even on failure. Release
    /// its commands before propagating the original selection result. Draws
    /// handle selection separately so rejection can retain the first error.
    fn select_resource_storage(&mut self) -> Result<(), RenderError> {
        let result = self.check_storage();
        self.finish_resource(result)
    }

    /// A callback can abandon a recording. Discarding its last command can
    /// in turn lose the context. Inspect passive health only after that drop
    /// and preserve any earlier error supplied by the operation.
    fn finish_resource<T>(&mut self, result: Result<T, RenderError>) -> Result<T, RenderError> {
        self.render.discard_dropped_frame();
        let value = result?;
        self.check_health()?;
        Ok(value)
    }

    /// Encoder status follows the same ordering. Disposal stays effective
    /// even if releasing its final native owner caused context loss.
    fn finish_local<T>(&mut self, result: Result<T, NcStatus>) -> Result<T, NcStatus> {
        self.render.discard_dropped_frame();
        let value = result?;
        self.check_health().map_err(|error| error.status)?;
        Ok(value)
    }

    /// Check for loss after last-owner deletion without selecting the device.
    /// Keep the original diagnostic for submission and synchronization errors.
    fn check_health(&self) -> Result<(), RenderError> {
        crate::gpu::native::physical::Device::health(&**self.driver.core_ref()).map_err(failure)
    }

    /// Move the original drawable to its window. Subsequent framebuffer
    /// selection, including for this window, must use an explicit surface.
    pub(crate) fn take_window(&mut self) -> Result<WindowBinding, NcStatus> {
        if self.attached.is_none() {
            return Err(RENDER_E_STATE);
        }
        let surface = self.resources.register_surface(self.resources.framebuffer.clone(), None)?;
        let state = self.attached.take().ok_or(RENDER_E_STATE)?;
        Ok(WindowBinding { state, surface })
    }

    /// Select a live surface from this core. A closed previous window has
    /// nowhere to park its state, so the switch retires it immediately.
    fn select_window(&mut self, target: &Rc<SurfaceTarget<B>>) -> Result<(), RenderError> {
        if !Rc::ptr_eq(self.driver.core_ref(), &target.core) {
            return Err(RENDER_E_OWNER.into());
        }
        let window = target.drawable()?;
        if !self.active.ptr_eq(&target.window) {
            let next = window.parked.take().ok_or(RENDER_E_STATE)?;
            let previous = self.driver.replace_window(next).map_err(failure)?;
            let old = std::mem::replace(&mut self.active, target.window.clone());
            if let Some(old) = old.upgrade() {
                old.parked.set(Some(previous));
            }
        }
        Ok(())
    }

    /// The observer is independent of the registration. Recheck liveness
    /// after provider calls, including the Vulkan and WebGL size overrides.
    fn selected_size(&self) -> Result<Size, RenderError> {
        let extent = self.active.upgrade().ok_or(neocogi_com_sdk::NC_E_DROPPED)?.extent.clone();
        let size = self.driver.window_size(&extent)?;
        if self.active.strong_count() == 0 {
            return Err(neocogi_com_sdk::NC_E_DROPPED.into());
        }
        Ok(size)
    }

    /// Mutable browser synchronization is a device operation, separate from observation.
    fn synchronize(&mut self, target: &Rc<SurfaceTarget<B>>) -> Result<Size, RenderError> {
        self.render.require_idle()?;
        self.check_health()?;
        self.select_window(target)?;
        #[cfg(target_arch = "wasm32")]
        if let Some(canvas) = &self.canvas {
            self.driver.synchronize(canvas).map_err(failure)?;
        }
        let size = self.selected_size();
        self.finish_resource(size)
    }

    /// Keep failures per call. A successful frame allocates no diagnostic data.
    fn complete(&self, result: Result<(), RenderError>, operation: &str) -> ComArc<IRenderOutcomeAbi> {
        match result {
            Ok(()) => self.success.clone(),
            Err(error) => operation_result(Err(error.context(operation))),
        }
    }
    /// A real failure wins over cleanup. Retry is legal only after successful cleanup.
    fn cleanup<T>(&mut self, result: Result<T, RenderError>) -> Result<T, RenderError> {
        let collected = self.collect_result();
        self.work.maintain();
        let retired = self.driver.retire().map_err(failure);
        // Retirement can abandon the frame. Its final capture can then
        // fail native deletion, even if retirement itself succeeded.
        let cleanup = self.finish_resource(collected.and(retired));
        match result {
            Err(error) if error.status == RENDER_E_WINDOW_RETRY => cleanup.and(Err(error)),
            result => result.and_then(|value| cleanup.map(|()| value)),
        }
    }

    /// Validate the envelope before provider calls, then snapshot each block.
    /// Captured commands are independent of later public handle releases.
    fn submit(
        &mut self,
        target: &Rc<SurfaceTarget<B>>,
        info: RenderInfo,
        stream: ComRef<'_, IRenderStreamAbi>,
    ) -> Result<Option<ComArc<ITextureAbi>>, RenderError> {
        self.render.require_idle()?;
        prepared::validate_info(info)?;
        let window = target.kind() == RenderSurfaceKind::Framebuffer;
        let result = (|| {
            // Even entry rejection must retire prior work before promising a retry.
            if window {
                check_window_extent(info.size, self.synchronize(target)?, "submitted frame size differs from the window drawable size")?;
            }
            // Retiring work can select a context and release a builder
            // through its provider. Reclaim afterwards so both sources of
            // storage are available before the first stream callback.
            self.work.maintain();
            self.driver.retire().map_err(failure)?;
            self.collect_result()?;
            let mut submission = Submission::new(info.block_count as usize)?;
            submission.read(info, stream, &mut self.resources)?;
            // The stream may have dropped unrelated resources, including
            // the last owner of storage needed for variant admission.
            self.check_health()?;
            let batch = submission.validate(self.driver.core_ref(), target)?;
            // Vulkan validates authoritative swapchain dimensions during prepare_window.
            if window {
                target.drawable()?;
            }
            if window && !D::VALIDATES_WINDOW_SIZE {
                check_window_extent(
                    info.size,
                    self.selected_size()?,
                    "window drawable size changed during frame preparation",
                )?;
            }
            let packed = || {
                let [r, g, b, a] = info.clear.to_le_bytes();
                FrameInfo::try_new(Dimensioni::new(info.size.width, info.size.height), Color { r, g, b, a }).map_err(|_| NC_E_INVALID_ARG)
            };
            let prepared = self.driver.prepare(packed()?, batch, None, None)?;

            // A synchronous call owns its private output from registration
            // through mandatory cleanup. Both destinations use the same
            // deferred compiler and native completion ledger as a batch.
            let mut passes = crate::gpu::resource::batch::reserve(if window { 2 } else { 1 })?;
            let source = D::prepared_images(&prepared).colors[0].clone();
            passes.push(prepared);
            // The prepared image is available before issue. Allocate its
            // complete public owner now so a failure cannot submit any work.
            let handle = if !window {
                let record = TextureRecord::output(source.ok_or(RENDER_E_BACKEND)?);
                Some(self.resources.issue::<ITextureAbi>(info.size, Rc::new(record))?)
            } else {
                #[cfg(any(feature = "vulkan", feature = "wgpu"))]
                if let Some(image) = source {
                    passes.push(self.prepare_presentation(target, info.size, &image)?);
                }
                target.drawable()?;
                if !D::VALIDATES_WINDOW_SIZE {
                    check_window_extent(info.size, self.selected_size()?, "drawable changed before synchronous issue")?;
                }
                None
            };
            match self.driver.issue_batch(
                crate::gpu::backends::Delivery::Synchronous,
                passes,
                &[],
                None,
                #[cfg(all(feature = "glow", any(test, feature = "test-support")))]
                &mut self.last_pixels,
            ) {
                batch::Issue::Submitted(_) => Ok(handle),
                batch::Issue::Rejected(error) => Err(error),
                batch::Issue::Failed(mut error, _) => {
                    if matches!(error.status, RENDER_E_WINDOW_RETRY | RENDER_E_BUSY) {
                        error.status = RENDER_E_BACKEND;
                    }
                    Err(error)
                }
            }
        })();
        // Cleanup itself can reject a successful finish. Its discarded handle
        // must no longer retain the provisional image after this call.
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
        ComResult::Ok(self.resources.images.identity.clone())
    }
}
impl<B: NativeResources, D: Driver<B>> IRenderDevice for Device<B, D> {
    fn create_batch(&mut self) -> ComResult<ComBox<IRenderBatchAbi>, NcStatus> {
        self.create_batch_handle().into()
    }
    fn add_pass(
        &mut self,
        batch: ComMut<'_, IRenderBatchAbi>,
        target: ComRef<'_, IRenderSurfaceAbi>,
        pass: GpuPassInfo,
        stream: ComRef<'_, IRenderStreamAbi>,
    ) -> ComResult<u32, NcStatus> {
        self.batch_add_pass(batch, target, pass, stream).into()
    }
    fn add_blit(
        &mut self,
        batch: ComMut<'_, IRenderBatchAbi>,
        src: ComRef<'_, IRenderSurfaceAbi>,
        dst: ComRef<'_, IRenderSurfaceAbi>,
        blit: GpuBlit,
    ) -> ComResult<u32, NcStatus> {
        self.batch_add_blit(batch, src, dst, blit).into()
    }
    fn add_window_pass(
        &mut self,
        batch: ComMut<'_, IRenderBatchAbi>,
        surface: ComRef<'_, IRenderSurfaceAbi>,
        pass: GpuPassInfo,
        stream: ComRef<'_, IRenderStreamAbi>,
        capture: ComOption<Rect>,
    ) -> ComResult<u32, NcStatus> {
        self.batch_add_window_pass(batch, surface, pass, stream, capture).into()
    }
    fn submit_batch_result(&mut self, batch: ComMut<'_, IRenderBatchAbi>) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.submit_batch(batch).into()
    }
    fn extent(&self, surface: ComRef<'_, IRenderSurfaceAbi>) -> ComResult<ComArc<IRenderExtentAbi>, NcStatus> {
        ComResult::from_fn(|| Ok(self.resources.get(surface)?.borrow().target.drawable()?.extent.clone()))
    }
    fn synchronize_size(&mut self, surface: ComRef<'_, IRenderSurfaceAbi>) -> ComResult<Size, NcStatus> {
        ComResult::from_fn(|| {
            let target = self.resources.get(surface)?.borrow().target.clone();
            self.synchronize(&target).map_err(|e| e.status)
        })
    }
    fn blit_window_result(
        &mut self,
        surface: ComRef<'_, IRenderSurfaceAbi>,
        src: ComRef<'_, IRenderSurfaceAbi>,
        blit: GpuBlit,
    ) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.submit_window(surface, completion::Window::Blit(src, blit), neocogi_com_sdk::ComOption::None).into()
    }
    fn submit_window_result(
        &mut self,
        surface: ComRef<'_, IRenderSurfaceAbi>,
        pass: GpuPassInfo,
        stream: ComRef<'_, IRenderStreamAbi>,
        capture: neocogi_com_sdk::ComOption<Rect>,
    ) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.submit_window(surface, completion::Window::Draw(pass, stream), capture).into()
    }
    fn render_window_result(
        &mut self,
        surface: ComRef<'_, IRenderSurfaceAbi>,
        info: RenderInfo,
        stream: ComRef<'_, IRenderStreamAbi>,
    ) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        let result = (|| {
            let target = self.resources.get(surface)?.borrow().target.clone();
            target.drawable()?;
            self.submit(&target, info, stream).map(|_| ())
        })();
        ComResult::Ok(self.complete(result, "render window"))
    }
    fn create_image_result(&mut self, size: Size, pixels: InitialGpuData<'_>) -> ComResult<ComBox<ITextureCreationResultAbi>, NcStatus> {
        self.render.discard_dropped_frame();
        let result = (|| -> Result<_, RenderError> {
            let len = rgba_bytes(size)?;
            self.check_texture_size(size)?;

            // Use the same bounded reader as device allocations.
            let bytes = match pixels {
                InitialGpuData::None => None,
                InitialGpuData::Some(source) => {
                    if source.byte_count().into_result()? != len as u64 {
                        return Err(NC_E_INVALID_ARG.into());
                    }
                    let mut bytes = crate::gpu::resource::zeroed(len)?;
                    crate::gpu::resource::read_bytes(source, &mut bytes)?;
                    Some(bytes)
                }
            };
            self.driver.upload_image(size, bytes.as_deref())
        })();
        let result = self.cleanup(result).map(TextureRecord::output);
        let result = self.finish_export(result);
        ComResult::Ok(texture_creation_result(result.map_err(|e| e.context("create native texture"))))
    }
}
impl<B: NativeResources, D: Driver<B>> IRenderCompletion for Device<B, D> {
    fn fence_result(&mut self) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.insert_fence().into()
    }
    fn poll(&mut self, work: ComRef<'_, IGpuSubmissionAbi>) -> ComResult<GpuCompletion, NcStatus> {
        self.wait(work, 0)
    }
    fn wait(&mut self, work: ComRef<'_, IGpuSubmissionAbi>, timeout_ns: u64) -> ComResult<GpuCompletion, NcStatus> {
        // Proof retirement can release a provider. Finish the recording
        // after the queue borrow ends, without changing the receipt or
        // retrying even a zero-timeout wait. Context loss remains latched.
        let result = self.work.wait(work, timeout_ns);
        self.render.discard_dropped_frame();
        result.into()
    }
    fn wait_gpu(&mut self, work: ComRef<'_, IGpuSubmissionAbi>) -> ComResult<(), NcStatus> {
        let result = self.work.wait_gpu(work);
        self.render.discard_dropped_frame();
        result.into()
    }
    fn readback(&mut self, work: ComRef<'_, IGpuSubmissionAbi>, output: neocogi_com_sdk::NcOutputWriter<'_, u8>) -> ComResult<(), NcStatus> {
        self.work.readback(work, output).into()
    }
    fn feedback_info(&mut self, work: ComRef<'_, IGpuSubmissionAbi>, index: GpuResultIndex, slot: u32) -> ComResult<GpuFeedbackInfo, NcStatus> {
        self.work.feedback(work, index, slot).map(|o| o.info).into()
    }
    fn feedback_buffer(&mut self, work: ComRef<'_, IGpuSubmissionAbi>, index: GpuResultIndex, slot: u32) -> ComResult<ComBox<IImmutableGpuBufferAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let output = self.work.feedback(work, index, slot)?;
            if output.info.byte_len == 0 {
                return Err(NC_E_NOT_FOUND);
            }
            self.select_resource_storage().map_err(|error| error.status)?;
            let buffer = self.captured_buffer(output)?;
            self.resources
                .issue::<IImmutableGpuBufferAbi>(buffer.desc, crate::gpu::resource::BufferBinding::ready(buffer))
        })
    }
    fn store_feedback_result(
        &mut self,
        work: ComRef<'_, IGpuSubmissionAbi>,
        index: GpuResultIndex,
        slot: u32,
        dst: neocogi_com_sdk::ComMut<'_, IWritableGpuBufferAbi>,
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
            if matches!(desc, RenderSurfaceDesc::Framebuffer) && self.attached.is_none() {
                return Err(RENDER_E_STATE);
            }
            self.resources.create_surface(self.driver.core_ref().clone(), desc, &self.limits)
        })
    }
    fn surface_size(&mut self, surface: ComRef<'_, IRenderSurfaceAbi>) -> ComResult<Size, NcStatus> {
        let result = self.resources.get(surface).and_then(|record| {
            let target = {
                let record = record.borrow();
                if let Some(size) = record.image_size {
                    return Ok(size);
                }
                record.target.clone()
            };
            let extent = target.drawable()?.extent.clone();
            extent.size().into_result()
        });
        self.finish_local(result).into()
    }
    fn resize(&mut self, surface: ComRef<'_, IRenderSurfaceAbi>, size: Size) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.render.require_idle()?;
            self.check_health().map_err(|error| error.status)?;
            let record = self.resources.get(surface)?;
            let mut record = record.borrow_mut();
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
        let result = self
            .resources
            .get(surface)
            .and_then(|record| record.borrow().completed.clone().ok_or(NC_E_NOT_FOUND));
        self.finish_local(result).into()
    }
    fn render_image_result(
        &mut self,
        surface: ComRef<'_, IRenderSurfaceAbi>,
        info: RenderInfo,
        stream: ComRef<'_, IRenderStreamAbi>,
    ) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        let result = (|| -> Result<(), RenderError> {
            self.render.require_idle()?;
            let owner = self.resources.get(surface)?;
            let record = owner.borrow();
            if record.target.kind() != RenderSurfaceKind::Image || record.image_size != Some(info.size) || info.clear.to_le_bytes()[3] != 255 {
                return Err(NC_E_INVALID_ARG.into());
            }
            let target = record.target.clone();
            drop(record);
            let image = self.submit(&target, info, stream)?.ok_or(RENDER_E_BACKEND)?;
            // Commit before dropping the displaced image. Its destructor may
            // select GL. Late loss stays latched for the next operation.
            let previous = owner.borrow_mut().completed.replace(image);
            drop(previous);
            Ok(())
        })();
        ComResult::Ok(self.complete(result, "render image"))
    }

    fn import_texture_result(&mut self, image: ComRef<'_, ITextureAbi>) -> ComResult<ComBox<ITextureImportResultAbi>, NcStatus> {
        let result = (|| -> Result<_, RenderError> {
            self.render.discard_dropped_frame();
            let record = self.resources.texture_record(image)?;
            if !record.compatible(self.driver.core_ref()) {
                return Err(RENDER_E_OWNER.into());
            }
            self.select_resource_storage()?;
            self.collect_storage()?;
            Ok(self.resources.import_texture(self.driver.core_ref(), &record)?)
        })();
        ComResult::Ok(texture_import_result(result.map_err(|e| e.context("import texture"))))
    }
    fn prepare_texture_result(&mut self, texture: ComRef<'_, IGpuTextureAbi>) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        let result = (|| -> Result<_, RenderError> {
            self.render.discard_dropped_frame();
            let buffer = self.resources.get(texture)?;
            let version = buffer.borrow().texture()?.clone();
            self.select_resource_storage()?;
            let result = self.driver.prepare_image(&mut IssueState::default(), version);
            self.cleanup(result)?;
            Ok(())
        })();
        ComResult::Ok(self.complete(result, "prepare texture"))
    }
    fn begin_frame(&mut self) -> ComResult<ComBox<IRenderRecordingFrameAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.render.require_idle()?;
            self.check_health().map_err(|error| error.status)?;
            let (handle, frame) = self.resources.create_frame_handle()?;
            self.render.begin_frame(frame)?;
            Ok(handle)
        })
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
impl NativeDevice {
    /// Inspect physical reservations without causing any native realization.
    pub(crate) fn reserved_appends(&self) -> usize {
        self.resources.appends.iter().filter(|slot| slot.native.inspect(true).unwrap().is_some()).count()
    }
}

#[cfg(all(test, feature = "wgpu"))]
impl NativeDevice {
    /// Hold graphics retirement to exercise lifetime independently of driver timing.
    pub(crate) fn hold_graphics(&mut self, hold: bool) {
        self.driver.hold_graphics(hold);
    }

    /// Inspect publication without a maintenance call masking delayed cleanup.
    pub(crate) fn buffer_registrations(&self) -> usize {
        self.resources.occupied::<IImmutableGpuBufferAbi>() + self.resources.occupied::<IWritableGpuBufferAbi>() + self.resources.occupied::<ITransientGpuBufferAbi>()
    }
    /// Inject registration failure before publishing a resource.
    pub(crate) fn fail_creation_registration(&mut self, geometry: bool) {
        if geometry {
            self.resources.fail_next_reservation::<IGpuGeometryAbi>();
        } else {
            self.resources.fail_next_reservation::<IImmutableGpuBufferAbi>();
        }
    }
}

#[cfg(all(test, feature = "glow", target_os = "linux"))]
impl NativeDevice {
    /// Pin the revision a draw would capture without allocating a pipeline.
    pub(crate) fn pin_texture(&self, image: ComRef<'_, IGpuTextureAbi>) -> Rc<TextureVersion<execute::Backend>> {
        self.resources.get(image).unwrap().borrow().texture().unwrap().clone()
    }
    /// Reject the first handle reservation after physical storage was created.
    pub(crate) fn fail_next_buffer_registration(&mut self) {
        self.resources.fail_next_reservation::<IImmutableGpuBufferAbi>();
    }
    /// Fail transfer before publishing a committed block.
    pub(crate) fn fail_block_registration(&mut self) {
        self.resources.fail_next_reservation::<IRenderViewBlockAbi>();
    }
    /// Inspect recording state and live image and block handles before any collecting call.
    pub(crate) fn audit_publications(&self) -> (bool, usize, usize) {
        (
            self.render.is_recording(),
            self.resources.occupied::<ITextureAbi>(),
            self.resources.occupied::<IRenderViewBlockAbi>(),
        )
    }
}

#[cfg(any(test, feature = "test-support"))]
impl NativeDevice {
    /// Weak observations cannot submit, select a context, or delay teardown.
    pub(crate) fn observe(&self) -> (Weak<()>, Weak<<execute::Backend as NativeResources>::Core>) {
        (Rc::downgrade(&self.alive), Rc::downgrade(self.driver.core_ref()))
    }

    /// Inspect a sealed block for a test-only native measurement.
    #[cfg(any(feature = "glow", all(test, any(feature = "vulkan", feature = "wgpu"))))]
    pub(crate) fn snapshot(&mut self, block: ComRef<'_, IRenderViewBlockAbi>) -> Result<Rc<Block<execute::Backend>>, NcStatus> {
        let value = self.resources.block_snapshot(block)?;
        value.freeze_uploads();
        Ok(value)
    }
    /// A callback can observe final release without borrowing the device.
    #[cfg(all(test, feature = "glow", target_os = "linux"))]
    pub(crate) fn input_expired(&self, input: ComRef<'_, IGpuBufferAbi>) -> impl Fn() -> bool + use<> {
        let observer = Rc::downgrade(self.resources.input(input).unwrap());
        move || observer.strong_count() == 0
    }
    /// Observe pending commands without entering the device or triggering collection.
    #[cfg(all(test, feature = "glow", target_os = "linux"))]
    pub(crate) fn audit_pending(&self, mesh: ComRef<'_, IGpuGeometryAbi>) -> bool {
        self.resources.get(mesh).unwrap();
        self.render.is_recording()
    }
    /// Read the installed stream after loss without reselecting the context.
    #[cfg(all(test, feature = "glow", target_os = "linux"))]
    pub(crate) fn audit_stream(&self, mesh: ComRef<'_, IGpuGeometryAbi>) -> GpuVertexStreamInfo {
        self.resources.get(mesh).unwrap().borrow().stream(0).unwrap()
    }
    /// Copy the committed index identity, contents and dirty bit.
    #[cfg(all(test, feature = "glow", target_os = "linux"))]
    pub(crate) fn audit_indices(&self, mesh: ComRef<'_, IGpuGeometryAbi>) -> (usize, Vec<u8>, bool) {
        self.resources.get(mesh).unwrap().borrow().audit_indices()
    }

    /// Inspect the completed physical image for a native pixel comparison.
    #[cfg(all(test, feature = "glow"))]
    pub(crate) fn image(&self, handle: ComRef<'_, ITextureAbi>) -> Result<Rc<<execute::Backend as NativeResources>::Image>, NcStatus> {
        Ok(self.resources.texture_record(handle)?.image.clone())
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

#[cfg(all(test, feature = "glow"))]
impl NativeDevice {
    /// Fail image handle allocation before issuing work.
    pub(crate) fn fail_image_registration(&mut self) {
        self.resources.fail_next_reservation::<ITextureAbi>();
    }
}
