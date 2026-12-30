//! The exclusive COM owner is also the only execution path.
//! The native driver is selected at compile time. Test fixtures can substitute
//! a CPU driver while exercising the same generated interfaces and validator.
use crate::{
    render::{abi::*, backend::abi::*, source::DriverIdentity},
    gpu::{
        native::{IssueState, NativeResources},
        record::{Block, RenderState},
        budget::{Account, PendingCharge},
        target::{SubmissionTarget, SurfaceTarget},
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
use prepared::{ValidatedBlocks, Submission};
use crate::gpu::{
    blit::{ColorInit, Colors, Images, PassInit, PassImages, DepthInit},
    readback::WindowCapture,
    query,
};
mod resources;
mod surface;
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
    /// Only native devices retain one cleared vector of their concrete
    /// block type. The CPU fixture exercises cold admission every time.
    fn inspection(_account: &Account) -> Option<&prepared::Inspection<B>> {
        None
    }

    /// Prepared native resources own everything needed for issue.
    type Prepared;
    /// A point in the execution order of this exact device.
    type Fence: crate::gpu::native::Fence;
    /// Record completion of all preceding work on this device.
    fn fence(&mut self, state: &mut IssueState) -> Result<Self::Fence, String>;
    /// A staged native copy may briefly wait for the source pixels.
    /// Browser calls must yield to the event loop before polling again.
    const COPY_WAIT_NS: u64 = if cfg!(target_arch = "wasm32") { 0 } else { 5_000_000_000 };
    /// Additional storage beyond the canonical result. Charge physical
    /// copy pitches and any extra scratch before issuing the native read.
    fn readback_bytes(read: crate::gpu::readback::PixelRead) -> Result<usize, NcStatus> {
        Ok(read.packed_len())
    }
    /// Copy a stored image rectangle into private native staging.
    fn read_pixels(&mut self, state: &mut IssueState, image: &Rc<B::Image>, read: crate::gpu::readback::PixelRead) -> Result<Self::Fence, String>;
    /// Read a reusable Readback page. Drivers with exact CPU mirrors may
    /// return None and let the host stage the canonical interval directly.
    fn read_linear(
        &mut self,
        _state: &mut IssueState,
        _source: &crate::gpu::resource::BufferVersion<B>,
        _offset: usize,
    ) -> Result<Option<Self::Fence>, RenderError> {
        Ok(None)
    }
    /// Initialize a new destination before accepting its copy.
    fn prepare_buffer(&mut self, state: &mut IssueState, buffer: &crate::gpu::resource::BufferVersion<B>) -> Result<(), RenderError>;
    /// Borrow the real physical owner without caching a second core.
    fn core_ref(&self) -> &Rc<B::Core>;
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
    /// An immutable creation can issue a copy before returning its handle.
    const IMMEDIATE_CREATION: bool = false;
    /// Make room before external source reads. Only the native wgpu driver
    /// owns a separate queue of immutable creation submissions.
    fn admit_creation(&mut self, _account: &Rc<Account>, _logical: usize, _physical: usize, _issue: bool) -> Result<(), NcStatus> {
        Ok(())
    }
    /// All registration and storage reservations precede this call.
    fn initialize_immutable(&mut self, buffer: &crate::gpu::resource::BufferVersion<B>) -> Result<(), String> {
        self.reserve_buffer(buffer)
    }
    /// Reclaim work only when completion is proven.
    fn retire(&mut self) -> Result<(), String>;
    /// Allocate and initialize an immutable native image.
    fn upload_image(&mut self, account: &Rc<Account>, size: Size, pixels: Option<&[u8]>) -> Result<Rc<B::Image>, RenderError>;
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
    /// Execute all prepared operations under one completion proof.
    fn issue_batch(
        &mut self,
        #[cfg(feature = "vulkan")] delivery: crate::gpu::backends::vulkan::Delivery,
        passes: batch::ChargedList<Self::Prepared>,
        outputs: &[PassImages<B::Image>],
        capture: Option<&mut WindowCapture<Self::Fence>>,
        #[cfg(all(feature = "glow", any(test, feature = "test-support")))] pixels: &mut Vec<u8>,
    ) -> batch::Issue<Self::Fence>;
    /// Check the canvas generation before a backing resize.
    #[cfg(target_arch = "wasm32")]
    fn synchronize(&self, canvas: &web_sys::HtmlCanvasElement) -> Result<(), String>;
}

/// One-shot outcomes at the driver boundary of a native reservation test.
#[cfg(all(test, feature = "glow", target_os = "linux"))]
enum ReservationTest {
    /// Simulate a recoverable allocation error before creating a GL store.
    Fail,
}

#[com_object(persist=false,interfaces(IRenderDevice,IRenderCompletion,IRenderTransfer,IRenderTargets),ownership=exclusive)]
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
    work: completion::Queue<transfer::SubmissionFence<B, D::Fence>>,
    /// At most one pending import read for copies into device storage.
    /// It cannot hold a destination borrow across a caller retry.
    staging: Option<transfer::Staging<B, D::Fence>>,
    /// At most one in-progress multi-plane attachment export.
    export: Option<targets::Export<B, D::Fence>>,
    /// Application limits shared across all registered surfaces.
    account: Rc<Account>,
    /// One private presentation reserve independent of public pressure.
    blit_account: Rc<Account>,
    /// The concrete renderer, fixed for the lifetime of this object.
    driver: D,
    /// Stable child metadata, minted only by this device.
    identity: DriverIdentity,
    /// Bound to the selected writer before opening this device.
    compiler: ComArc<ShaderCompilerAbi>,
    /// Separate projection for callback-safe metadata observation.
    extent: ComArc<IRenderExtentAbi>,
    /// Sole live authorization for size queries, revoked before backend work.
    extent_source: Option<Rc<execute::ExtentSource>>,
    /// Reuse the immutable empty success result.
    success: ComArc<IRenderOutcomeAbi>,
    /// DOM element owned by this WebGL generation.
    #[cfg(target_arch = "wasm32")]
    canvas: Option<web_sys::HtmlCanvasElement>,
    /// Only a locally created test observer knows this allocation lifetime.
    #[cfg(any(test, feature = "test-support"))]
    alive: Rc<()>,
    /// Only the next attempted reservation on this device consumes the injection.
    #[cfg(all(test, feature = "glow", target_os = "linux"))]
    next_reservation: Option<ReservationTest>,
    /// Native test readback before presentation.
    #[cfg(all(feature = "glow", any(test, feature = "test-support")))]
    last_pixels: Vec<u8>,
}
impl<B: NativeResources, D: Driver<B>> Drop for Device<B, D> {
    fn drop(&mut self) {
        self.extent_source.take();
        // Retain all resources and standalone proofs through final synchronization.
        self.driver.shutdown();
        // No old shell may keep this generation's drawable pinned. A
        // finalizer can destroy another mesh while the index is detached.
        self.resources.geometries.revoke();
        // Field order now releases recording, tables, proofs and private
        // transfers before the renderer's presentation and physical owners.
    }
}

impl<B: NativeResources, D: Driver<B>> Device<B, D> {
    /// A prepared block slice or transfer queue can borrow the rest of
    /// the device. Reclaim storage before charging that operation's quota.
    /// A destructor may drop a registration in an earlier table. Sweep
    /// again only while such a registration exists. No physical queue is
    /// involved and the exclusive device prevents additions here.
    fn reclaim(resources: &mut ResourceManager<B>, driver: &mut D) -> Result<(), RenderError> {
        loop {
            resources.drain_releases();
            if !resources.has_resource_releases() {
                return crate::gpu::native::physical::Device::health(&**driver.core_ref()).map_err(failure);
            }
        }
    }

    /// Discard expired auxiliary snapshots before storage admission. Draws
    /// must preserve the first error when a callback also drops the frame.
    fn reclaim_recording(&mut self) -> Result<(), RenderError> {
        self.render.discard_dropped_frame();
        transfer::Staging::collect(&mut self.staging);
        targets::Export::collect(&mut self.export, &self.resources);
        Self::reclaim(&mut self.resources, &mut self.driver)
    }

    /// A provider may abandon a frame during destruction, even on failure.
    fn collect_result(&mut self) -> Result<(), RenderError> {
        let result = self.reclaim_recording();
        self.finish_reclamation(result)
    }

    /// Discarding the last draw can itself release native storage. No new
    /// recording can begin here, so one more drain and health check suffice.
    /// Preserve the first failure even if this last cleanup also fails.
    fn finish_reclamation(&mut self, result: Result<(), RenderError>) -> Result<(), RenderError> {
        if self.render.discard_dropped_frame() {
            result.and(Self::reclaim(&mut self.resources, &mut self.driver))
        } else {
            result
        }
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

    /// The selected driver owns every table. Preserve physical failures across callbacks.
    fn check_storage(&self) -> Result<(), RenderError> {
        crate::gpu::native::physical::Device::storage_available(&**self.driver.core_ref()).map_err(failure)
    }

    /// A resource callback can abandon a recording even on failure. Release
    /// its commands before propagating the original selection result. Draws
    /// handle selection separately so rejection can retain the first error.
    fn select_resource_storage(&mut self) -> Result<(), RenderError> {
        let result = self.check_storage();
        self.render.discard_dropped_frame();
        // A stream may release the last reader of a fixed-capacity slot,
        // including during selection. Reclaim it before a write chooses a slot.
        self.resources.blocks.drain();
        // A last native owner may have run another provider callback
        // during collection. Observe loss and reclaim earlier registrations.
        let result = result.and_then(|()| {
            if self.resources.has_resource_releases() {
                Self::reclaim(&mut self.resources, &mut self.driver)
            } else {
                crate::gpu::native::physical::Device::health(&**self.driver.core_ref()).map_err(failure)
            }
        });
        // Deletion can reselect the context after the first check. Even a
        // failed selection must refund an abandoned recording before return.
        self.finish_reclamation(result)
    }

    /// A callback can abandon a recording. Discarding its last command can
    /// in turn lose the context. Inspect passive health only after that drop
    /// and preserve any earlier error supplied by the operation.
    fn finish_resource<T>(&mut self, result: Result<T, RenderError>) -> Result<T, RenderError> {
        self.render.discard_dropped_frame();
        let value = result?;
        crate::gpu::native::physical::Device::health(&**self.driver.core_ref()).map_err(failure)?;
        Ok(value)
    }

    /// Encoder status follows the same ordering. Disposal stays effective
    /// even if releasing its final native owner caused context loss.
    fn finish_local<T>(&mut self, result: Result<T, NcStatus>) -> Result<T, NcStatus> {
        self.render.discard_dropped_frame();
        let value = result?;
        self.check_health()?;
        Ok(value)
    }

    /// Passive device check after any last-owner deletion. No selection or
    /// provider callback can intervene between this check and publication.
    fn check_health(&self) -> Result<(), NcStatus> {
        crate::gpu::native::physical::Device::health(&**self.driver.core_ref()).map_err(|_| RENDER_E_BACKEND)
    }

    /// Mutable browser synchronization is a device operation, separate from observation.
    fn synchronize(&mut self) -> Result<Size, RenderError> {
        self.render.require_idle()?;
        self.check_health()?;
        #[cfg(target_arch = "wasm32")]
        if let Some(canvas) = &self.canvas {
            self.driver.synchronize(canvas).map_err(failure)?;
        }
        let size = self.driver.window_size(&self.extent);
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
        target: SubmissionTarget<'_, B>,
        account: Rc<Account>,
        info: RenderInfo,
        stream: ComRef<'_, IRenderStreamAbi>,
    ) -> Result<Option<ComArc<ITextureAbi>>, RenderError> {
        self.render.require_idle()?;
        prepared::validate_info(info)?;
        let window = matches!(target, SubmissionTarget::Framebuffer);
        let result = (|| {
            // Even entry rejection must retire prior work before promising a retry.
            if window {
                check_window_extent(info.size, self.synchronize()?, "submitted frame size differs from the window drawable size")?;
            }
            // Retiring work can select a context and release a builder
            // through its provider. Reclaim afterwards so both sources of
            // storage are available before the first stream callback.
            self.work.maintain();
            self.driver.retire().map_err(failure)?;
            self.collect_result()?;
            let mut submission = Submission::new(&account, D::inspection(&account), info.block_count as usize)?;
            submission.read(info, stream, &mut self.resources)?;
            // The stream may have dropped unrelated resources, including
            // the last owner of storage needed for variant admission.
            Self::reclaim(&mut self.resources, &mut self.driver)?;
            let export = if window {
                None
            } else {
                Some(self.resources.reserve_export(self.identity.clone(), info.size)?)
            };
            let batch = submission.validate(self.driver.core_ref(), target, &account)?;
            // Vulkan validates authoritative swapchain dimensions during prepare_window.
            if window && !D::VALIDATES_WINDOW_SIZE {
                check_window_extent(
                    info.size,
                    self.driver.window_size(&self.extent)?,
                    "window drawable size changed during frame preparation",
                )?;
            }
            let packed = || {
                let [r, g, b, a] = info.clear.to_le_bytes();
                FrameInfo::try_new(Dimensioni::new(info.size.width, info.size.height), Color { r, g, b, a }).map_err(|_| NC_E_INVALID_ARG)
            };
            let prepared = self.driver.prepare(packed()?, batch, None, None)?;
            drop(submission);
            // A synchronous call owns its private output from registration
            // through mandatory cleanup. Both destinations use the same
            // deferred compiler and native completion ledger as a batch.
            let mut passes = batch::ChargedList::new(&account, if window { 2 } else { 1 })?;
            let source = D::prepared_images(&prepared).colors[0].clone();
            passes.items.push(prepared);
            let handle = if let Some(install) = export {
                Some(install(Rc::new(TextureRecord::output(source.ok_or(RENDER_E_BACKEND)?))))
            } else {
                drop(export);
                #[cfg(any(feature = "vulkan", feature = "wgpu"))]
                if let Some(image) = source {
                    passes.items.push(self.prepare_presentation(info.size, &image)?);
                }
                if !D::VALIDATES_WINDOW_SIZE {
                    check_window_extent(info.size, self.driver.window_size(&self.extent)?, "drawable changed before synchronous issue")?;
                }
                None
            };
            match self.driver.issue_batch(
                #[cfg(feature = "vulkan")]
                crate::gpu::backends::vulkan::Delivery::Synchronous,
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
        let result = self.cleanup(result);
        if !window && result.is_err() {
            self.resources.textures.drain();
        }
        result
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
        pass: GpuPassInfo,
        stream: ComRef<'_, IRenderStreamAbi>,
        capture: ComOption<Rect>,
    ) -> ComResult<u32, NcStatus> {
        self.batch_add_window_pass(batch, pass, stream, capture).into()
    }
    fn submit_batch_result(&mut self, batch: ComMut<'_, IRenderBatchAbi>) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.submit_batch(batch).into()
    }
    fn extent(&self) -> ComResult<ComArc<IRenderExtentAbi>, NcStatus> {
        ComResult::Ok(self.extent.clone())
    }
    fn synchronize_size(&mut self) -> ComResult<Size, NcStatus> {
        self.synchronize().map_err(|e| e.status).into()
    }
    fn blit_window_result(&mut self, src: ComRef<'_, IRenderSurfaceAbi>, blit: GpuBlit) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.submit_window(completion::Window::Blit(src, blit), neocogi_com_sdk::ComOption::None).into()
    }
    fn submit_window_result(
        &mut self,
        pass: GpuPassInfo,
        stream: ComRef<'_, IRenderStreamAbi>,
        capture: neocogi_com_sdk::ComOption<Rect>,
    ) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.submit_window(completion::Window::Draw(pass, stream), capture).into()
    }
    fn render_window_result(&mut self, info: RenderInfo, stream: ComRef<'_, IRenderStreamAbi>) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        let result = self.submit(SubmissionTarget::Framebuffer, self.account.clone(), info, stream).map(|_| ());
        ComResult::Ok(self.complete(result, "render window"))
    }
    fn create_image_result(&mut self, size: Size, pixels: InitialGpuData<'_>) -> ComResult<ComBox<ITextureCreationResultAbi>, NcStatus> {
        self.render.discard_dropped_frame();
        let result = (|| -> Result<_, RenderError> {
            let len = rgba_bytes(size)?;
            self.check_texture_size(size)?;
            // Release dead exports before allocating another physical image.
            self.resources.textures.drain();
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
            self.driver.upload_image(&self.account, size, bytes.as_deref())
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
    fn feedback_buffer(&mut self, work: ComRef<'_, IGpuSubmissionAbi>, index: GpuResultIndex, slot: u32) -> ComResult<ComBox<IGpuBufferAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let data = self.work.feedback(work, index, slot)?.data.clone();
            if data.bytes.is_empty() {
                return Err(NC_E_NOT_FOUND);
            }
            self.allocate_buffer(
                &self.account.clone(),
                GpuBufferDesc {
                    usage: GpuBufferUsage::VERTEX | GpuBufferUsage::COPY_SRC,
                    memory: GpuMemory::Device,
                    byte_len: data.bytes.len() as u64,
                },
                Some(crate::gpu::resource::BufferSource::Feedback(&data.bytes)),
            )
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
        let result = self.resources.surfaces.get(surface).and_then(|record| match record.image_size {
            Some(size) => Ok(size),
            None => self.extent.size().into_result(),
        });
        self.finish_local(result).into()
    }
    fn resize(&mut self, surface: ComRef<'_, IRenderSurfaceAbi>, size: Size) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.render.require_idle()?;
            self.check_health()?;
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
        let result = self
            .resources
            .surfaces
            .get(surface)
            .and_then(|record| record.completed.clone().ok_or(NC_E_NOT_FOUND));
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
            let record = self.resources.surfaces.get(surface)?;
            if record.target.kind() != RenderSurfaceKind::Image || record.image_size != Some(info.size) || info.clear.to_le_bytes()[3] != 255 {
                return Err(NC_E_INVALID_ARG.into());
            }
            let target = record.target.clone();
            let image = self
                .submit(SubmissionTarget::Exact(&target), self.account.clone(), info, stream)?
                .ok_or(RENDER_E_BACKEND)?;
            self.resources.surfaces.get_mut(surface)?.completed = Some(image);
            Ok(())
        })();
        ComResult::Ok(self.complete(result, "render image"))
    }
    fn render_budget(&self) -> ComResult<RenderBudget, NcStatus> {
        ComResult::Ok(self.account.limits)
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
            Ok(self
                .resources
                .import_texture(self.identity.clone(), self.driver.core_ref(), &self.account, &record)?)
        })();
        ComResult::Ok(texture_import_result(result.map_err(|e| e.context("import texture"))))
    }
    fn prepare_texture_result(&mut self, texture: ComRef<'_, IGpuTextureAbi>) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        let result = (|| -> Result<_, RenderError> {
            self.render.discard_dropped_frame();
            let buffer = self.resources.gpu_textures.get(texture)?;
            let version = buffer.texture()?.clone();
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
            self.check_health()?;
            let (handle, frame) = self.resources.create_frame_handle()?;
            self.render.begin_frame(frame)?;
            Ok(handle)
        })
    }
}

#[cfg(all(test, feature = "wgpu"))]
impl NativeDevice {
    /// Test-only interference with the private copy, independent of app receipts.
    pub(crate) fn creation_probe(&mut self) -> &mut crate::gpu::backends::wgpu::CreationProbe {
        self.driver.creation_probe()
    }
    /// Passive accounting can outlive destruction of the device.
    pub(crate) fn creation_account(&self) -> Rc<Account> {
        self.account.clone()
    }
    /// Inspect publication without a maintenance call masking delayed cleanup.
    pub(crate) fn buffer_registrations(&self) -> (usize, bool) {
        (self.resources.buffers.occupied(), self.resources.buffers.has_releases())
    }
    /// Adapter-dependent lowering of direct triangle ranges.
    pub(crate) fn first_provoking(&self) -> bool {
        execute::Backend::first_provoking(self.driver.core_ref())
    }
    /// Registration rejection must precede a queue call.
    pub(crate) fn fail_creation_registration(&mut self, geometry: bool) {
        if geometry {
            self.resources.geometries.fail_next_reservation();
        } else {
            self.resources.buffers.fail_next_reservation();
        }
    }
}

#[cfg(all(test, feature = "glow", target_os = "linux"))]
impl NativeDevice {
    /// Reject a single reservation without poisoning the device for retry.
    pub(crate) fn fail_next_reservation(&mut self) {
        self.next_reservation = Some(ReservationTest::Fail);
    }
    /// Reject the first table reservation after physical storage was created.
    pub(crate) fn fail_next_buffer_registration(&mut self) {
        self.resources.buffers.fail_next_reservation();
    }
    /// Fail transfer before publishing a committed block.
    pub(crate) fn fail_block_registration(&mut self) {
        self.resources.blocks.fail_next_reservation();
    }
    /// Inspect pending bytes and occupied image and block rows before any
    /// collecting call can mask a missing refund or provisional owner.
    pub(crate) fn audit_publications(&self) -> (u64, usize, usize) {
        (
            self.account.pending_bytes(),
            self.resources.textures.occupied(),
            self.resources.blocks.occupied(),
        )
    }
    /// Observe the account without retaining a public resource or running collection that
    /// would hide objects the failed operation should have drained.
    pub(crate) fn observe_charges(&self) -> impl Fn() -> (u32, u64) + use<> {
        let account = self.account.clone();
        move || (account.live_resources(), account.live_bytes())
    }
}

#[cfg(any(test, feature = "test-support"))]
impl NativeDevice {
    /// Fill the private reserve without allocating a huge native image.
    /// Keeping the charge alive lets the caller test retry after a failed cache miss.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn fill_blit_budget(&self) -> crate::gpu::budget::ByteCharge {
        self.blit_account.bytes(self.blit_account.remaining_bytes() as usize).unwrap()
    }
    /// Exhaust only public live bytes while compiling and executing a private pass.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn fill_application_budget(&self) -> crate::gpu::budget::ByteCharge {
        self.account.bytes(self.account.remaining_bytes() as usize).unwrap()
    }
    /// Weak observations cannot submit, select a context, or delay teardown.
    pub(crate) fn observe(&self) -> (Weak<()>, Weak<<execute::Backend as NativeResources>::Core>) {
        (Rc::downgrade(&self.alive), Rc::downgrade(self.driver.core_ref()))
    }
    /// Inspect quota after releasing objects whose public handles were dropped.
    pub(crate) fn live_bytes(&mut self) -> Result<u64, NcStatus> {
        self.collect();
        Ok(self.account.live_bytes())
    }
    /// Check the final resource slot after a WebGL publication failure.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn can_allocate(&self) -> bool {
        self.account.resource().is_ok()
    }
    /// Inspect a sealed block for a test-only native measurement.
    #[cfg(any(feature = "glow", all(test, any(feature = "vulkan", feature = "wgpu"))))]
    pub(crate) fn snapshot(&mut self, block: ComRef<'_, IRenderViewBlockAbi>) -> Result<Rc<Block<execute::Backend>>, NcStatus> {
        let value = self.resources.block_snapshot(block)?;
        value.seal_pages();
        Ok(value)
    }
    /// A callback can observe final release without borrowing the device.
    #[cfg(all(test, feature = "glow", target_os = "linux"))]
    pub(crate) fn page_expired(&self, page: ComRef<'_, IGpuBufferPageAbi>) -> impl Fn() -> bool + use<> {
        let observer = self.resources.pages.observe(page).unwrap();
        move || observer.strong_count() == 0
    }
    /// Observe pending commands without entering the device or triggering collection.
    #[cfg(all(test, feature = "glow", target_os = "linux"))]
    pub(crate) fn audit_pending(&self, mesh: ComRef<'_, IGpuGeometryAbi>) -> u64 {
        self.resources.geometries.get(mesh).unwrap();
        self.account.pending_bytes()
    }
    /// Read the installed stream after loss without reselecting the context.
    #[cfg(all(test, feature = "glow", target_os = "linux"))]
    pub(crate) fn audit_stream(&self, mesh: ComRef<'_, IGpuGeometryAbi>) -> GpuVertexStreamInfo {
        self.resources.geometries.get(mesh).unwrap().with(|mesh| mesh.stream(0)).unwrap()
    }
    /// Copy the committed index identity, contents and dirty bit.
    #[cfg(all(test, feature = "glow", target_os = "linux"))]
    pub(crate) fn audit_indices(&self, mesh: ComRef<'_, IGpuGeometryAbi>) -> (usize, Vec<u8>, bool) {
        self.resources.geometries.get(mesh).unwrap().with(|mesh| Ok(mesh.audit_indices())).unwrap()
    }
    /// Check draw accounting before abort discards the rejected frame.
    #[cfg(all(test, feature = "glow", target_os = "linux"))]
    pub(crate) fn audit_attempts(&self) -> (u32, u64) {
        self.render.audit_attempts()
    }
    /// Compare bytes and charges across a failed operation.
    #[cfg(all(test, feature = "glow", target_os = "linux"))]
    pub(crate) fn audit_buffer(&self, buffer: ComRef<'_, IGpuBufferAbi>) -> (u64, Vec<u8>) {
        let storage = self.resources.buffer(buffer).unwrap();
        let account = &self.account;
        (account.live_bytes(), storage.linear().unwrap().bytes.as_slice().to_vec())
    }
    /// Inspect the completed physical image for a native pixel comparison.
    #[cfg(all(test, feature = "glow"))]
    pub(crate) fn image(&self, handle: ComRef<'_, ITextureAbi>) -> Result<Rc<<execute::Backend as NativeResources>::Image>, NcStatus> {
        self.resources.texture_record(handle)?.native()
    }
    /// Check whether this image registration is still live.
    pub(crate) fn contains_image(&self, key: usize) -> bool {
        self.resources.textures.contains(key)
    }
    /// A surface owner may drop while its target and previous image remain valid.
    pub(crate) fn contains_surface(&self, key: usize) -> bool {
        self.resources.surfaces.contains(key)
    }
    /// Inspect CPU ownership after submission returns.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn prepared_is_empty(&self) -> bool {
        let storage = self.account.inspection.take();
        let empty = storage.is_empty();
        self.account.inspection.set(storage);
        empty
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
    /// Fail one of the two recoverable image-registration boundaries.
    pub(crate) fn fail_image_registration(&mut self, table: bool) {
        if table {
            self.resources.textures.fail_next_reservation();
        } else {
            self.resources.fail_export_handle = true;
        }
    }
}
