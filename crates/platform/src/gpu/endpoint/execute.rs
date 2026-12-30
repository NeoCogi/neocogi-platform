//! Native GPU execution remains local to this plugin; only construction differs between selected backends.
use super::*;
use neocogi_platform::render::{FrameError, RendererBackend};
#[cfg(not(any(feature = "wgpu", feature = "vulkan")))]
use neocogi_platform::render::RendererFrame;

#[cfg(feature = "glow")]
pub(crate) use neocogi_platform::gpu::backends::glow::{Backend, Core, GLRenderer as Renderer, Output, PreparedBlock};
#[cfg(feature = "glow")]
pub(crate) use neocogi_platform::gpu::backends::glow::{CompletionFence, QueryPool};
#[cfg(feature = "vulkan")]
pub(crate) use neocogi_platform::gpu::backends::vulkan::{Backend, VulkanRenderer as Renderer, Output, PreparedBlock};
#[cfg(feature = "vulkan")]
pub(crate) use neocogi_platform::gpu::backends::vulkan::{CompletionFence, QueryPool};
#[cfg(feature = "vulkan")]
pub(crate) use neocogi_platform::gpu::backends::vulkan::SurfaceObserver as Drawable;
#[cfg(feature = "wgpu")]
pub(crate) use neocogi_platform::gpu::backends::wgpu::{Backend, WgpuRenderer as Renderer, Output, PreparedBlock};
#[cfg(feature = "wgpu")]
pub(crate) use neocogi_platform::gpu::backends::wgpu::{CompletionFence, QueryPool};
#[cfg(feature = "webgl")]
pub(crate) use neocogi_platform::gpu::backends::glow::{Backend, Core, GLRenderer as Renderer, Output, PreparedBlock};
#[cfg(feature = "webgl")]
pub(crate) use neocogi_platform::gpu::backends::glow::{CompletionFence, QueryPool};

use crate::gpu::attachment::OpenError;

/// The selected family is monomorphized directly into the exclusive COM object.
pub(crate) type NativeDevice = Device<Backend, Renderer>;

#[com_object(persist = false, interfaces(IRenderExtent))]
/// The public observer can outlive a device without extending execution.
struct Extent {
    /// Same immutable identity as the original device.
    identity: DriverIdentity,
    /// Expired explicitly at the start of device teardown.
    source: Weak<ExtentSource>,
}

/// Only the device owns a strong link. Clone the provider for a single query
/// so a reentrant close cannot keep this observation source alive.
#[derive(Clone)]
pub(super) enum ExtentSource {
    /// Native host dimensions.
    #[cfg(any(feature = "glow", feature = "wgpu"))]
    Native(ComArc<IDrawableAbi>),
    /// Actual Vulkan surface extent.
    #[cfg(feature = "vulkan")]
    Native(Rc<Drawable>),
    /// The exact WebGL context generation.
    #[cfg(feature = "webgl")]
    Canvas(Rc<Core>),
    /// Deterministic dimensions for the CPU test driver.
    #[cfg(any(test, feature = "test-support"))]
    Fixed(Size),
}
impl ExtentSource {
    /// Create a new, separate COM identity for a read-only device observation.
    pub(super) fn observer(self: &Rc<Self>, identity: DriverIdentity) -> Result<ComArc<IRenderExtentAbi>, NcStatus> {
        ComArc::try_new(Extent { identity, source: Rc::downgrade(self) })
    }
    /// Read only the provider selected for this device.
    fn size(&self) -> Result<Size, NcStatus> {
        match self {
            #[cfg(any(feature = "glow", feature = "wgpu"))]
            Self::Native(drawable) => drawable.pixel_size().into_result(),
            #[cfg(feature = "vulkan")]
            Self::Native(drawable) => drawable.size().map_err(|_| RENDER_E_BACKEND),
            #[cfg(feature = "webgl")]
            Self::Canvas(core) => core.drawable_size().map_err(|_| RENDER_E_BACKEND),
            #[cfg(any(test, feature = "test-support"))]
            Self::Fixed(size) => Ok(*size),
        }
    }
}
impl IRenderDriverBound for Extent {
    fn driver_identity(&self) -> ComResult<DriverIdentity, NcStatus> {
        ComResult::Ok(self.identity.clone())
    }
}
impl IRenderExtent for Extent {
    fn size(&self) -> ComResult<Size, NcStatus> {
        ComResult::from_fn(|| {
            let live = self.source.upgrade().ok_or(neocogi_com_sdk::NC_E_DROPPED)?;
            let provider = (*live).clone();
            drop(live);
            let result = provider.size();
            drop(provider);
            if self.source.strong_count() == 0 {
                return Err(neocogi_com_sdk::NC_E_DROPPED);
            }
            let size = result?;
            if size.width < 0 || size.height < 0 {
                return Err(NC_E_INVALID_ARG);
            }
            Ok(size)
        })
    }
}

impl NativeDevice {
    /// Create execution state from a trusted presentation generation.
    ///
    /// # Safety
    /// The owner must supply matching live handles or dedicated GLES
    /// dispatch and keep them valid through its last release on this thread.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) unsafe fn open(
        drawable: ComArc<IDrawableAbi>,
        actual: Size,
        profile: BackendProfile,
        compiler: ComArc<ShaderCompilerAbi>,
        budget: RenderBudget,
    ) -> Result<ComBox<IRenderDeviceAbi>, OpenError> {
        let request = profile.drawable;
        if actual.width <= 0 || actual.height <= 0 {
            return Err("initial drawable extent must be positive".into());
        }
        #[cfg(feature = "glow")]
        let (driver, max_side) = {
            let DrawableRequest::Gles3 { depth_bits } = request else {
                return Err("incompatible GLES profile".into());
            };
            // SAFETY: the trusted adapter owns this dedicated context and all
            // dispatch entries for the lifetime of the returned projection.
            let (core, max_side) = unsafe { Core::acquire(&drawable, depth_bits) }?;

            (Renderer::from_current(core, actual.width as u32, actual.height as u32), max_side)
        };
        #[cfg(not(feature = "glow"))]
        let driver = {
            #[cfg(feature = "vulkan")]
            if request != DrawableRequest::VulkanWindow {
                return Err("Vulkan window required".into());
            }
            #[cfg(feature = "wgpu")]
            if !matches!(request, DrawableRequest::NativeWindow { .. }) {
                return Err("native window required".into());
            }
            // SAFETY: the caller guarantees the exact pair is live for
            // the whole generation. The renderer retains this owner.
            let window = unsafe { crate::gpu::native_window::NativeWindow::acquire(drawable.clone()) }?;

            Renderer::from_window(window, actual.width as u32, actual.height as u32)?
        };
        #[cfg(not(feature = "glow"))]
        let max_side = driver.core_ref().max_texture_side();
        #[cfg(feature = "vulkan")]
        let drawable = driver.surface_observer();
        let identity = new_driver_identity();
        let source = Rc::new(ExtentSource::Native(drawable));
        let extent = source.observer(identity.clone())?;
        let device = Self {
            account: Account::new(budget).map_err(|s| OpenError::Rejected(s.into()))?,
            blit_account: Account::blits(),
            sampled_formats: capabilities::SampledFormats::probe::<Backend>(driver.core_ref()),
            #[cfg(feature = "wgpu")]
            limits: GpuLimits {
                streams: driver.core_ref().max_streams(),
                ..capabilities::limits(max_side)
            },
            #[cfg(not(feature = "wgpu"))]
            limits: capabilities::limits(max_side),
            work: completion::Queue::new(),
            staging: None,
            export: None,
            #[cfg(any(test, feature = "test-support"))]
            alive: Rc::new(()),
            #[cfg(all(test, feature = "glow", target_os = "linux"))]
            next_reservation: None,
            render: RenderState::new(),
            resources: ResourceManager::new(),
            driver,
            identity,
            compiler,
            extent,
            extent_source: Some(source),
            success: operation_result(Ok(())),
            #[cfg(all(feature = "glow", any(test, feature = "test-support")))]
            last_pixels: Vec::new(),
        };
        device.export(profile)
    }
    /// Authorize one verified canvas generation supplied by the static host.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn open_canvas(
        window: web_sys::HtmlCanvasElement,
        drawable: ComArc<IDrawableAbi>,
        profile: BackendProfile,
        compiler: ComArc<ShaderCompilerAbi>,
        budget: RenderBudget,
    ) -> Result<ComBox<IRenderDeviceAbi>, OpenError> {
        if !matches!(profile.drawable, DrawableRequest::WebGl2) {
            return Err("incompatible canvas profile".into());
        }
        use wasm_bindgen::JsCast;
        let webgl = window
            .get_context("webgl2")
            .map_err(|error| format!("{error:?}"))?
            .ok_or("WebGL 2 is unavailable")?
            .dyn_into::<web_sys::WebGl2RenderingContext>()
            .map_err(|_| "canvas context is not WebGL 2")?;
        let core = Core::from_drawable(window.clone(), webgl, drawable)?;
        let actual = core.drawable_size()?;
        // SAFETY: from_drawable selected and verified this WebGL generation.
        let max_side = unsafe { Core::current_max_texture_side(core.dispatch()) }?;

        let driver = Renderer::new(core.clone(), actual.width as u32, actual.height as u32)?;
        driver.synchronize(&window)?;
        let identity = new_driver_identity();
        let source = Rc::new(ExtentSource::Canvas(core));
        let extent = source.observer(identity.clone())?;
        let device = Self {
            account: Account::new(budget).map_err(|s| OpenError::Rejected(s.into()))?,
            blit_account: Account::blits(),
            sampled_formats: capabilities::SampledFormats::probe::<Backend>(driver.core_ref()),
            limits: capabilities::limits(max_side),
            work: completion::Queue::new(),
            staging: None,
            export: None,
            #[cfg(any(test, feature = "test-support"))]
            alive: Rc::new(()),
            render: RenderState::new(),
            resources: ResourceManager::new(),
            driver,
            identity,
            compiler,
            extent,
            extent_source: Some(source),
            success: operation_result(Ok(())),
            canvas: Some(window),
        };
        device.export(profile)
    }
    /// Verify the native target against the fixed writer before transferring the owner.
    fn export(mut self, profile: BackendProfile) -> Result<ComBox<IRenderDeviceAbi>, OpenError> {
        let core = self.driver.core_ref();
        let target = Backend::shader_target(core);
        validate_target(target, profile)?;
        {
            self.limits.max_color_targets = Backend::color_targets(core).min(4);
            self.limits.max_samples = self.sampled_formats.max_samples();
            self.limits.max_color_attachment_bytes_per_sample = Backend::color_byte_limit(core);
            [self.limits.max_render_width, self.limits.max_render_height] = Backend::render_extent(core).map(|n| n.min(self.limits.max_2d));
            [self.limits.min_line_width, self.limits.max_line_width] = Backend::line_widths(core);
            [self.limits.min_point_size, self.limits.max_point_size] = Backend::point_sizes(core);
            [self.limits.max_cube, self.limits.max_3d, self.limits.max_layers] = Backend::texture_limits(core);
        }
        if Backend::transform_feedback(core) {
            self.limits.feedback_buffers = 4;
            self.limits.feedback_components = 64;
            self.limits.feedback_separate_components = 4;
        }
        let bindings = Backend::binding_limits(core);
        self.limits.textures_per_stage = bindings.textures;
        self.limits.uniform_blocks_per_stage = bindings.uniforms;
        self.limits.total_bindings = 2 * bindings.total();
        (self.limits.vertex_output_components, self.limits.fragment_input_components) =
            crate::render::compiler::variant::component_limits(target, Backend::interstage_components(core));
        Ok(ComBox::try_new(self)?)
    }
}

/// Reject a writer incompatible with the actual driver before the device escapes.
pub(crate) fn validate_target(actual: crate::render::shader::ShaderTarget, profile: BackendProfile) -> Result<(), NcStatus> {
    if actual == profile.writer.target { Ok(()) } else { Err(NC_E_INVALID_ARG) }
}
/// Compiled native inputs. Dropping these before issue cannot clear or present a target.
pub(crate) struct Prepared {
    /// Validated clear and render dimensions.
    pub(crate) frame_info: FrameInfo,
    /// Owned native draws and the versions they reference.
    pub(crate) blocks: Vec<PreparedBlock>,
    /// Both standalone and ordered calls compile these snapshots after
    /// output reservations and all stream callbacks have finished.
    pending: Vec<Rc<Block<Backend>>>,
    /// Pre-allocated query slots, attached after lowering the native commands.
    bindings: Vec<query::Binding<QueryPool>>,
    /// Offscreen destination, absent for the window.
    pub(crate) target: Option<Output>,
}

impl Prepared {
    /// Reserve the complete native command list before queue initialization.
    #[cfg(feature = "wgpu")]
    pub(crate) fn block_count(&self) -> usize {
        self.pending.len()
    }
    /// Realize retained snapshots exactly once, with all dependencies resolved
    /// against this invocation. The ABI stream is already out of scope.
    pub(crate) fn compile(&mut self, driver: &mut Renderer, outputs: &[PassImages<<Backend as NativeResources>::Image>]) -> Result<(), RenderError> {
        for block in self.pending.drain(..) {
            self.blocks
                .push(driver.prepare_pass_block(&block, self.target.as_ref(), outputs).map_err(FrameError::new)?);
        }
        for binding in self.bindings.drain(..) {
            self.blocks[binding.block].bind_queries(binding)?;
        }
        Ok(())
    }
}
impl Renderer {
    /// A native resource can fail during creation or after a real write.
    /// Keep one observation through all nested preparation calls. No other
    /// transfer can enter the same renderer while this borrow is active.
    fn track_upload<T>(&mut self, state: &mut IssueState, operation: impl FnOnce(&mut Self) -> T) -> T {
        *self.upload_state() = IssueState::default();
        let result = operation(self);
        if std::mem::take(self.upload_state()).attempted() {
            state.begin();
        }
        result
    }
}
impl Driver<Backend> for Renderer {
    type Prepared = Prepared;
    type Fence = CompletionFence;
    fn fence(&mut self, state: &mut IssueState) -> Result<Self::Fence, String> {
        #[cfg(feature = "vulkan")]
        return self.insert_fence(state);
        #[cfg(feature = "wgpu")]
        return self.issue_fence(state);
        #[cfg(any(feature = "glow", feature = "webgl"))]
        CompletionFence::insert(self.core_ref().clone(), state)
    }
    #[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu"))]
    fn readback_bytes(read: crate::gpu::readback::PixelRead) -> Result<usize, NcStatus> {
        read.staging_bytes()
    }
    fn read_pixels(
        &mut self,
        state: &mut IssueState,
        image: &Rc<<Backend as NativeResources>::Image>,
        read: crate::gpu::readback::PixelRead,
    ) -> Result<Self::Fence, String> {
        #[cfg(any(feature = "vulkan", feature = "wgpu"))]
        return self.issue_read_pixels(state, image, read);
        #[cfg(any(feature = "glow", feature = "webgl"))]
        CompletionFence::read_pixels(self.core_ref().clone(), image, read, state)
    }
    fn core_ref(&self) -> &Rc<<Backend as NativeResources>::Core> {
        Renderer::core_ref(self)
    }
    fn select(&self) -> Result<(), String> {
        #[cfg(any(feature = "glow", feature = "webgl"))]
        self.make_current()?;
        Ok(())
    }
    #[cfg(target_arch = "wasm32")]
    fn synchronize(&self, canvas: &web_sys::HtmlCanvasElement) -> Result<(), String> {
        self.select()?;
        crate::platform::browser::resize(canvas)
    }
    #[cfg(feature = "vulkan")]
    const VALIDATES_WINDOW_SIZE: bool = true;
    #[cfg(any(feature = "vulkan", feature = "webgl"))]
    fn window_size(&self, _: &IRenderExtentWrapper) -> Result<Size, RenderError> {
        #[cfg(feature = "vulkan")]
        let size = self.drawable_size();
        #[cfg(feature = "webgl")]
        let size = self.core_ref().drawable_size();
        size.map_err(|e| failure(e.to_string()))
    }
    fn window_info(&self, size: Size) -> Result<GpuTargetInfo, NcStatus> {
        self.presentation_info(size)
    }
    fn reserve_buffer(&mut self, buffer: &crate::gpu::resource::BufferVersion<Backend>) -> Result<(), String> {
        self.reserve_linear(buffer)
    }
    #[cfg(feature = "wgpu")]
    const IMMEDIATE_CREATION: bool = true;
    #[cfg(feature = "wgpu")]
    fn admit_creation(&mut self, account: &Rc<Account>, logical: usize, physical: usize, issue: bool) -> Result<(), NcStatus> {
        self.admit_linear(account, logical, physical, issue)
    }
    #[cfg(feature = "wgpu")]
    fn initialize_immutable(&mut self, buffer: &crate::gpu::resource::BufferVersion<Backend>) -> Result<(), String> {
        self.initialize_linear(buffer)
    }
    fn shutdown(&mut self) {
        Renderer::shutdown(self);
    }
    fn retire(&mut self) -> Result<(), String> {
        self.select()?;
        self.maintain().map_err(|error| error.to_string())
    }
    fn upload_image(&mut self, size: Size, pixels: Option<&[u8]>) -> Result<Rc<<Backend as NativeResources>::Image>, String> {
        self.select()?;
        self.create_texture(size, pixels).map_err(|e| e.to_string())
    }
    #[cfg(feature = "wgpu")]
    fn read_linear(
        &mut self,
        state: &mut IssueState,
        source: &crate::gpu::resource::BufferVersion<Backend>,
        offset: usize,
    ) -> Result<Option<Self::Fence>, RenderError> {
        self.track_upload(state, |renderer| renderer.read_linear_page(source, offset))
            .map_err(failure)?
            .map(Some)
            .ok_or_else(|| RENDER_E_BUSY.into())
    }
    fn prepare_buffer(&mut self, state: &mut IssueState, source: &crate::gpu::resource::BufferVersion<Backend>) -> Result<(), String> {
        self.track_upload(state, |renderer| renderer.prepare_transfer_buffer(source))
    }
    fn prepare_image(&mut self, state: &mut IssueState, texture: Rc<TextureVersion<Backend>>) -> Result<(), String> {
        // The caller already authenticated the texture and selected its context.
        self.track_upload(state, |renderer| renderer.prepare_texture(texture))
    }
    fn prepare(
        &mut self,
        frame_info: FrameInfo,
        batch: ValidatedBlocks<'_, Backend>,
        init: Option<PassInit<<Backend as NativeResources>::Image>>,
        queries: Option<&mut query::Results>,
    ) -> Result<Prepared, RenderError> {
        let dimensions = frame_info.dimensions();
        let size = Size {
            width: dimensions.width,
            height: dimensions.height,
        };
        let (prepared, destination, account) = batch.into_parts();
        let bindings = query::Results::prepare(queries, prepared, size, &account, |count, storage, batch| {
            QueryPool::new(self.core_ref().clone(), count, storage, batch)
        })?;
        let offscreen = destination == prepared::Destination::Offscreen;
        self.select().map_err(FrameError::new)?;
        #[cfg(feature = "vulkan")]
        if !offscreen {
            self.prepare_window(size)?;
        }
        // The surface generation has been selected, but no image has
        // been acquired. Choose the same attachment as target_info.
        #[cfg(any(feature = "wgpu", feature = "vulkan"))]
        let intermediate = if destination == prepared::Destination::Window {
            let info = self.presentation_info(size)?;
            if info.window_capture == GpuSupport::Emulated {
                let neocogi_com_sdk::ComOption::Some(GpuTargetFormat::Texture(format)) = info.colors[0] else {
                    return Err(RENDER_E_UNSUPPORTED.into());
                };
                Some(self.create_window_target(frame_info, format).map_err(failure)?)
            } else {
                None
            }
        } else {
            None
        };
        #[cfg(not(any(feature = "wgpu", feature = "vulkan")))]
        let intermediate = None;
        let target = if offscreen {
            match init {
                Some(attachments) => Some(self.create_attachments(size, attachments).map_err(FrameError::new)?),
                None => Some(self.create_render_texture(size).map_err(|e| FrameError::new(e.to_string()))?),
            }
        } else {
            intermediate
        };
        // Resource compilation/upload finishes before any target acquire or attachment clear.
        let mut blocks = Vec::new();
        blocks.try_reserve_exact(prepared.len()).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        let mut pending = Vec::new();
        pending.try_reserve_exact(prepared.len()).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        pending.extend_from_slice(prepared);
        Ok(Prepared {
            frame_info,
            blocks,
            target,
            pending,
            bindings,
        })
    }
    fn prepared_images(prepared: &Prepared) -> PassImages<<Backend as NativeResources>::Image> {
        prepared.target.as_ref().map(Output::images).unwrap_or_default()
    }
    fn issue_batch(
        &mut self,
        passes: batch::ChargedList<Self::Prepared>,
        outputs: &[PassImages<<Backend as NativeResources>::Image>],
        mut capture: Option<&mut WindowCapture<Self::Fence>>,
        #[cfg(all(feature = "glow", any(test, feature = "test-support")))] pixels: &mut Vec<u8>,
    ) -> batch::Issue<Self::Fence> {
        #[cfg(feature = "vulkan")]
        return self.render_batch(passes, outputs, capture.take());
        #[cfg(feature = "wgpu")]
        return self.render_batch(passes.items, outputs, capture.take());
        #[cfg(any(feature = "glow", feature = "webgl"))]
        {
            use batch::Issue;
            let mut passes = passes.items;
            let Some(last) = passes.last() else {
                return Issue::Rejected(NC_E_INVALID_ARG.into());
            };
            let window = last.target.is_none();
            let copy = match capture.as_deref_mut().map(|out| self.prepare_copy(out, last.frame_info)).transpose() {
                Ok(copy) => copy,
                Err(e) => return Issue::Rejected(e.into()),
            };
            if let Err(e) = self.begin_batch(window) {
                return Issue::Rejected(failure(e));
            }
            // Finish every pass's admission before initializing any payload.
            // A definite rejection never manufactures an empty marker.
            let mut issue = IssueState::default();
            let result = (|| -> Result<(), RenderError> {
                self.prepare_plan(passes.len(), &mut issue, |renderer| {
                    for pass in &mut passes {
                        pass.compile(renderer, outputs)?;
                    }
                    Ok(())
                })?;
                let mut copy = copy;
                for pass in passes {
                    match pass.target {
                        Some(output) => {
                            self.render_offscreen(pass.frame_info, output, &pass.blocks)?;
                        }
                        None => self.draw_window(
                            pass.frame_info,
                            &pass.blocks,
                            copy.take(),
                            #[cfg(all(feature = "glow", any(test, feature = "test-support")))]
                            pixels,
                        )?,
                    }
                }
                Ok(())
            })();
            if let Err(e) = result.and(self.end_batch().map_err(failure)) {
                if !issue.attempted() && !self.upload_state().attempted() {
                    return Issue::Rejected(e);
                }
                return Issue::Failed(e, capture.and_then(|c| c.fence.take()).or_else(|| self.fence(&mut IssueState::default()).ok()));
            }
            match capture.and_then(|c| c.fence.take()).map_or_else(|| self.fence(&mut IssueState::default()), Ok) {
                Ok(fence) => Issue::Submitted(fence),
                Err(error) => Issue::Failed(failure(error), None),
            }
        }
    }
    fn execute(
        &mut self,
        prepared: Prepared,
        capture: Option<&mut WindowCapture<Self::Fence>>,
        #[cfg(all(feature = "glow", any(test, feature = "test-support")))] last_pixels: &mut Vec<u8>,
    ) -> Result<Option<Rc<<Backend as NativeResources>::Image>>, RenderError> {
        // Synchronous image registration must succeed before any native upload.
        let mut prepared = prepared;
        #[cfg(any(feature = "glow", feature = "webgl"))]
        self.prepare_plan(1, &mut IssueState::default(), |renderer| prepared.compile(renderer, &[]))?;
        #[cfg(any(feature = "wgpu", feature = "vulkan"))]
        prepared.compile(self, &[])?;
        let Prepared { frame_info, blocks, target, .. } = prepared;
        #[cfg(any(feature = "glow", feature = "webgl"))]
        if let Some(output) = target {
            return self.render_offscreen(frame_info, output, &blocks).map_err(Into::into);
        }
        #[cfg(any(feature = "glow", feature = "webgl"))]
        {
            let copy = capture.map(|out| self.prepare_copy(out, frame_info)).transpose()?;
            self.draw_window(
                frame_info,
                &blocks,
                copy,
                #[cfg(all(feature = "glow", any(test, feature = "test-support")))]
                last_pixels,
            )?;
            Ok(None)
        }
        #[cfg(any(feature = "wgpu", feature = "vulkan"))]
        {
            #[cfg(any(feature = "wgpu", feature = "vulkan"))]
            let capture = capture.map(|out| self.prepare_capture(out)).transpose().map_err(FrameError::new)?;
            let mut frame = match target {
                #[cfg(feature = "vulkan")]
                None => self.prepared_window_frame(frame_info),
                #[cfg(not(feature = "vulkan"))]
                None => self.frame(frame_info),
                Some(output) => self.texture_frame(frame_info, output),
            }?;
            for block in &blocks {
                frame.execute_block(block);
            }
            // Drop abandons; consuming finish alone submits. Vulkan/WGPU also present inside their finish.
            #[cfg(any(feature = "wgpu", feature = "vulkan"))]
            let completed = frame.finish_frame(capture)?;
            Ok(completed)
        }
    }
}
/// Staging closure and the only receipt slot allowed to observe it.
#[cfg(any(feature = "glow", feature = "webgl"))]
type WindowCopy<'a, C> = (&'a mut WindowCapture<CompletionFence>, C);

#[cfg(any(feature = "glow", feature = "webgl"))]
impl Renderer {
    /// Reserve capture storage before the first offscreen command.
    fn prepare_copy<'a>(
        &mut self,
        out: &'a mut WindowCapture<CompletionFence>,
        frame_info: FrameInfo,
    ) -> Result<WindowCopy<'a, impl FnOnce() -> Result<CompletionFence, String> + use<>>, FrameError> {
        let read = out.read.bottom_left(frame_info.dimensions().height);
        let copy = CompletionFence::prepare_window(self.core_ref().clone(), read).map_err(FrameError::new)?;
        #[cfg(all(test, feature = "glow"))]
        if std::mem::take(&mut self.reject_capture) {
            return Err(FrameError::new("injected window staging failure"));
        }
        Ok((out, copy))
    }
    /// Replay the final window commands, optionally read and present once.
    fn draw_window(
        &mut self,
        frame_info: FrameInfo,
        blocks: &[PreparedBlock],
        capture: Option<WindowCopy<'_, impl FnOnce() -> Result<CompletionFence, String>>>,
        #[cfg(all(feature = "glow", any(test, feature = "test-support")))] last_pixels: &mut Vec<u8>,
    ) -> Result<(), RenderError> {
        let mut frame = self.frame(frame_info)?;
        for block in blocks {
            frame.execute_block(block);
        }
        frame.finish()?;
        {
            if let Some((out, copy)) = capture {
                out.fence = Some(copy().map_err(FrameError::new)?);
            }
            #[cfg(all(any(test, feature = "test-support"), feature = "glow"))]
            {
                use glow::HasContext;
                last_pixels.resize(frame_info.dimensions().width as usize * frame_info.dimensions().height as usize * 4, 0);
                self.make_current().map_err(FrameError::new)?;
                let gl = self.core_ref().dispatch();
                let pack = [glow::PACK_ALIGNMENT, glow::PACK_ROW_LENGTH, glow::PACK_SKIP_ROWS, glow::PACK_SKIP_PIXELS];
                // SAFETY: the test owns this current native context. Isolate
                // the probe from client pack buffers, pitches and read FBOs.
                unsafe {
                    let previous = gl.get_parameter_framebuffer(glow::READ_FRAMEBUFFER_BINDING);
                    let buffer = gl.get_parameter_buffer(glow::PIXEL_PACK_BUFFER_BINDING);
                    let saved = pack.map(|key| gl.get_parameter_i32(key));
                    gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
                    let selector = gl.get_parameter_i32(glow::READ_BUFFER);
                    gl.read_buffer(glow::BACK);
                    gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
                    for (key, value) in pack.into_iter().zip([1, 0, 0, 0]) {
                        gl.pixel_store_i32(key, value);
                    }
                    gl.read_pixels(
                        0,
                        0,
                        frame_info.dimensions().width,
                        frame_info.dimensions().height,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelPackData::Slice(Some(last_pixels)),
                    );
                    for (key, value) in pack.into_iter().zip(saved) {
                        gl.pixel_store_i32(key, value);
                    }
                    gl.bind_buffer(glow::PIXEL_PACK_BUFFER, buffer);
                    gl.read_buffer(selector as u32);
                    gl.bind_framebuffer(glow::READ_FRAMEBUFFER, previous);
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.core_ref().present().map_err(FrameError::new)?;
            }
        }
        Ok(())
    }
}

#[cfg(all(feature = "glow", any(test, feature = "test-support")))]
impl NativeDevice {
    /// Test-only cost sample separates native preparation from completed execution;
    /// it bypasses acceptance readback and presentation and adds no deployed telemetry.
    #[cfg(all(any(test, feature = "test-support"), feature = "glow", not(target_arch = "wasm32")))]
    pub(crate) fn measure(
        &mut self,
        blocks: &[std::rc::Rc<neocogi_platform::gpu::record::Block<Backend>>],
        sample: crate::platform::testing::Sample,
    ) -> Result<(), NcStatus> {
        use glow::HasContext;
        use std::time::Instant;
        let crate::platform::testing::Sample {
            setup_ns,
            record_ns,
            mixed,
            commands,
            draws,
            buffers,
            textures,
            pipelines,
        } = sample;
        self.render.require_idle()?;
        let batch = ValidatedBlocks::new(blocks, self.driver.core_ref(), SubmissionTarget::Framebuffer, &self.account).map_err(|error| error.status)?;
        let (blocks, _, _) = batch.into_parts();
        self.driver.select().map_err(|_| RENDER_E_BACKEND)?;
        // SAFETY: The live owning GL context is selected throughout this measurement.
        let adapter = unsafe { self.driver.core_ref().dispatch().get_parameter_string(glow::RENDERER) };
        let setup_calls = crate::platform::testing::calls::take();
        let mut cold = (0, 0);
        let mut cold_calls = crate::platform::testing::calls::Calls::default();
        let mut warm = (0, 0);
        for frame in 0..=100 {
            let start = Instant::now();
            let prepared = blocks.iter().map(|block| self.driver.prepare_block(block, false).unwrap()).collect::<Vec<_>>();
            let preparation = start.elapsed().as_nanos();
            let start = Instant::now();
            let mut target = self
                .driver
                .frame(FrameInfo::try_new(Dimensioni::new(64, 64), Color { r: 0, g: 0, b: 0, a: 255 }).unwrap())
                .unwrap();
            for block in &prepared {
                target.execute_block(block);
            }
            target.finish().unwrap();
            self.driver.select().map_err(|_| RENDER_E_BACKEND)?;
            // SAFETY: Finish completes commands from this test's current context.
            unsafe {
                self.driver.core_ref().dispatch().finish();
            }
            let execution = start.elapsed().as_nanos();
            if frame == 0 {
                cold = (preparation, execution);
                cold_calls = crate::platform::testing::calls::take();
            } else {
                warm.0 += preparation;
                warm.1 += execution;
            }
        }
        let warm_calls = crate::platform::testing::calls::take();
        println!("native_calls setup={setup_calls:?} cold={cold_calls:?} warm_total={warm_calls:?}");
        println!(
            "native_cost workload={} adapter={adapter:?} size=64x64 setup_ns={setup_ns} ui_record_ns={record_ns} commands={commands} draws={draws} buffer_versions={buffers} texture_versions={textures} pipeline_versions={pipelines} cold_prepare_ns={} cold_completed_execute_ns={} warm_frames=100 warm_prepare_ns={} warm_completed_execute_ns={} reused_immutable_versions=true",
            if mixed { "ui+application" } else { "ui" },
            cold.0,
            cold.1,
            warm.0 / 100,
            warm.1 / 100
        );
        Ok(())
    }
}

#[cfg(all(test, feature = "wgpu"))]
impl NativeDevice {
    /// Exercise a real render-only wgpu surface.
    pub(crate) fn force_render_only(&mut self) {
        self.driver.force_render_only();
    }
}

/// Simulate the last failure of native staging before entering a frame.
#[cfg(all(test, feature = "glow"))]
impl NativeDevice {
    /// Fail maintenance once so tests can observe its order relative to imports.
    pub(crate) fn reject_next_retirement(&mut self) {
        self.driver.reject_retirement = true;
    }

    /// A rejected first blit must leave the private account unallocated.
    pub(crate) fn has_window_blit_resources(&self) -> bool {
        self.resources.blits.iter().any(|r| r.output.is_none())
    }

    /// Exercise cleanup of already allocated staging without issuing work.
    pub(crate) fn reject_next_capture(&mut self) {
        self.driver.reject_capture = true;
    }
}
