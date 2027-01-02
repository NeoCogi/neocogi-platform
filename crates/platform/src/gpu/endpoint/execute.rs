//! Native GPU execution remains local to this plugin; only construction differs between selected backends.
use super::*;
use neocogi_platform::render::{FrameError, RendererBackend};
#[cfg(not(any(feature = "wgpu", feature = "vulkan")))]
use neocogi_platform::render::RendererFrame;

#[cfg(feature = "glow")]
pub(crate) use neocogi_platform::gpu::backends::glow::{WindowTarget, Backend, Core, GLRenderer as Renderer, Output, PreparedBlock};
#[cfg(feature = "glow")]
pub(crate) use neocogi_platform::gpu::backends::glow::{CompletionFence, QueryPool};
#[cfg(feature = "vulkan")]
pub(crate) use neocogi_platform::gpu::backends::vulkan::{WindowTarget, Backend, VulkanRenderer as Renderer, Output, PreparedBlock};
#[cfg(feature = "vulkan")]
pub(crate) use neocogi_platform::gpu::backends::vulkan::{CompletionFence, QueryPool};
#[cfg(feature = "vulkan")]
pub(crate) use neocogi_platform::gpu::backends::vulkan::SurfaceObserver as Drawable;
#[cfg(feature = "wgpu")]
pub(crate) use neocogi_platform::gpu::backends::wgpu::{WindowTarget, Backend, WgpuRenderer as Renderer, Output, PreparedBlock};
#[cfg(feature = "wgpu")]
pub(crate) use neocogi_platform::gpu::backends::wgpu::{CompletionFence, QueryPool};
#[cfg(feature = "webgl")]
pub(crate) use neocogi_platform::gpu::backends::glow::{Backend, Core, GLRenderer as Renderer, Output, PreparedBlock};
#[cfg(feature = "webgl")]
pub(crate) use neocogi_platform::gpu::backends::glow::{CompletionFence, QueryPool};

use crate::gpu::attachment::OpenError;

/// A WebGL device can present only to the canvas it was created with.
#[cfg(feature = "webgl")]
pub(crate) enum WindowTarget {}

/// Presentation lifetime owned by a single window or graphics attachment.
/// The device keeps only a weak selection. When a window is selected the
/// backend holds its native state directly, otherwise it is parked here.
pub(crate) struct WindowState {
    /// Sole authorization for live pixel observations.
    _source: Rc<ExtentSource>,
    /// Independently retainable projection for input and rendering callbacks.
    pub(crate) extent: ComArc<IRenderExtentAbi>,
    /// Selection transfers the complete native state between this slot
    /// and the exclusive driver. No borrow spans a native call.
    pub(super) parked: std::cell::Cell<Option<WindowTarget>>,
}

impl WindowState {
    /// Publish the observer only after the provider and native setup succeed.
    pub(super) fn new(source: Rc<ExtentSource>, identity: DriverIdentity, parked: Option<WindowTarget>) -> Result<Rc<Self>, NcStatus> {
        let extent = source.observer(identity)?;
        Ok(Rc::new(Self { _source: source, extent, parked: parked.into() }))
    }
}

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

/// Only the window owns a strong link. Clone the provider for a single query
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
    /// Create only the presentation resources for a peer on this device.
    /// A failure leaves its current window, queue and recordings intact.
    ///
    /// # Safety
    /// The application host must supply a fresh, reserved SDL drawable from
    /// the original video subsystem. GLES must use the very same GL context.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) unsafe fn open_window(&mut self, drawable: ComArc<IDrawableAbi>) -> Result<WindowBinding, OpenError> {
        self.render.require_idle()?;
        if self.attached.is_some() {
            return Err(RENDER_E_STATE.into());
        }
        let size = drawable.pixel_size().into_result()?;
        if size.width <= 0 || size.height <= 0 {
            return Err(NC_E_INVALID_ARG.into());
        }
        #[cfg(feature = "glow")]
        // SAFETY: this host reuses the original context and GL dispatch.
        let parked = unsafe { self.driver.core_ref().open_window(&drawable) }?;
        #[cfg(any(feature = "wgpu", feature = "vulkan"))]
        // SAFETY: the host owns the matched display and window pair through
        // final release of the retained presentation generation.
        let window = unsafe { crate::gpu::native_window::NativeWindow::acquire(drawable.clone()) }?;
        #[cfg(feature = "vulkan")]
        let (parked, drawable) = self.driver.open_window(window, size)?;
        #[cfg(feature = "wgpu")]
        let parked = self.driver.open_window(window, size)?;
        let source = Rc::new(ExtentSource::Native(drawable));
        let state = WindowState::new(source, self.resources.images.identity.clone(), Some(parked))?;
        let target = SurfaceTarget::framebuffer(self.driver.core_ref().clone(), &state);
        let surface = self.resources.register_surface(target, None)?;
        Ok(WindowBinding { state, surface })
    }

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
        let window_state = WindowState::new(source, identity.clone(), None)?;
        let device = Self {
            sampled_formats: capabilities::SampledFormats::probe::<Backend>(driver.core_ref()),
            limits: capabilities::limits(max_side),
            work: completion::Queue::new(),
            #[cfg(any(test, feature = "test-support"))]
            alive: Rc::new(()),
            render: RenderState::new(),
            resources: ResourceManager::new(driver.core_ref(), identity, &window_state)?,
            driver,
            compiler,
            active: Rc::downgrade(&window_state),
            attached: Some(window_state),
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
        let window_state = WindowState::new(source, identity.clone(), None)?;
        let device = Self {
            sampled_formats: capabilities::SampledFormats::probe::<Backend>(driver.core_ref()),
            limits: capabilities::limits(max_side),
            work: completion::Queue::new(),
            #[cfg(any(test, feature = "test-support"))]
            alive: Rc::new(()),
            render: RenderState::new(),
            resources: ResourceManager::new(driver.core_ref(), identity, &window_state)?,
            driver,
            compiler,
            active: Rc::downgrade(&window_state),
            attached: Some(window_state),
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
            self.limits.max_color_targets = Backend::color_targets(core).min(MAX_COLOR_TARGETS);
            self.limits.max_samples = self.sampled_formats.max_samples();
            self.limits.max_color_attachment_bytes_per_sample = Backend::color_byte_limit(core);
            [self.limits.max_render_width, self.limits.max_render_height] = Backend::render_extent(core).map(|n| n.min(self.limits.max_2d));
            [self.limits.min_line_width, self.limits.max_line_width] = Backend::line_widths(core);
            [self.limits.min_point_size, self.limits.max_point_size] = Backend::point_sizes(core);
            [self.limits.max_cube, self.limits.max_3d, self.limits.max_layers] = Backend::texture_limits(core);
        }
        self.limits.max_buffer_bytes = Backend::max_buffer_bytes(core);
        if Backend::max_feedback_buffer_bytes(core).is_some() {
            self.limits.feedback_buffers = 4;
            self.limits.feedback_components = 64;
            self.limits.feedback_separate_components = 4;
        }
        let bindings = Backend::binding_limits(core);
        self.limits.textures_per_stage = bindings.textures;
        self.limits.uniform_blocks_per_stage = bindings.uniforms;
        self.limits.total_bindings = 2 * bindings.total();
        (self.limits.vertex_output_components, self.limits.fragment_input_components) =
            crate::gpu::compiler::variant::component_limits(target, Backend::interstage_components(core));
        // The device cannot escape with a partial set of physical stores.
        // Device drop unwinds earlier reservations on any failure.
        // GL import already selected the context. Only local construction
        // and capability reads separate that selection from this reservation.
        #[cfg(any(feature = "glow", feature = "webgl"))]
        self.driver.reserve_appends(&self.resources.appends)?;
        #[cfg(any(feature = "vulkan", feature = "wgpu"))]
        for slot in &self.resources.appends {
            self.driver.reserve_buffer(slot)?;
        }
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
    /// Unissued native boundary for one direct frame. No foreign stream or
    /// query registration is involved. Test fixtures can supply stale inputs.
    #[cfg(feature = "vulkan")]
    pub(crate) fn direct(frame_info: FrameInfo, target: Option<Output>, #[cfg(test)] blocks: Vec<PreparedBlock>) -> Self {
        Self {
            frame_info,
            target,
            #[cfg(test)]
            blocks,
            #[cfg(not(test))]
            blocks: Vec::new(),
            pending: Vec::new(),

            bindings: Vec::new(),
        }
    }
    /// Reserve the complete native command list before queue initialization.
    #[cfg(feature = "wgpu")]
    pub(crate) fn block_count(&self) -> usize {
        self.pending.len()
    }
    /// Realize retained snapshots exactly once, with all dependencies resolved
    /// against this invocation. The ABI stream is already out of scope.
    pub(crate) fn compile(&mut self, driver: &mut Renderer, outputs: &[PassImages<<Backend as NativeResources>::Image>]) -> Result<(), RenderError> {
        let pending = std::mem::take(&mut self.pending);
        for block in pending {
            let prepared = driver.prepare_pass_block(&block, self.target.as_ref(), outputs);
            #[cfg(not(feature = "vulkan"))]
            let prepared = prepared.map_err(FrameError::new);
            self.blocks.push(prepared?);
        }
        // Only the bound native queries need to survive in the graphics slot.
        for binding in std::mem::take(&mut self.bindings) {
            self.blocks[binding.block].bind_queries(binding)?;
        }
        Ok(())
    }
}
impl Renderer {
    /// A native resource can fail during creation or after a real write.
    /// Keep one observation through all nested preparation calls. No other
    /// transfer can enter the same renderer while this borrow is active.
    fn track_upload<T>(&mut self, state: &mut IssueState, operation: impl FnOnce(&mut Self) -> Result<T, String>) -> Result<T, RenderError> {
        *self.upload_state() = IssueState::default();
        let result = operation(self);
        if std::mem::take(self.upload_state()).attempted() {
            state.begin();
        }
        result.map_err(|message| {
            #[cfg(feature = "wgpu")]
            if let Some(status) = self.take_upload_status() {
                return RenderError::new(status, message);
            }
            failure(message)
        })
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
    fn replace_window(&mut self, next: WindowTarget) -> Result<WindowTarget, String> {
        #[cfg(feature = "glow")]
        // SAFETY: select_window verifies the exact core before taking a
        // binding. The SDL host creates all peers on the same GL context.
        unsafe { self.core_ref().replace_window(next) }
        #[cfg(any(feature = "vulkan", feature = "wgpu"))]
        { Ok(Renderer::replace_window(self, next)) }
        #[cfg(feature = "webgl")]
        match next {}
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
    #[cfg(not(feature = "wgpu"))]
    fn feedback_storage(&self, output: &crate::gpu::feedback::Output) -> Result<Rc<<Backend as NativeResources>::Buffer>, NcStatus> {
        use crate::gpu::feedback::Storage;
        let buffer = match &output.storage {
            Storage::Empty => return Err(RENDER_E_BACKEND),
            #[cfg(any(feature = "glow", feature = "webgl"))]
            Storage::Gl(buffer) => buffer,
            #[cfg(feature = "vulkan")]
            Storage::Vulkan(buffer) => buffer,
        };
        // The completed capture pins its physical device. Compare before
        // publishing a writable copy or immutable vertex alias.
        if !std::ptr::eq(buffer.core(), self.core_ref().as_ref()) {
            return Err(RENDER_E_OWNER);
        }
        Ok(buffer.clone())
    }
    fn reserve_buffer(&mut self, buffer: &crate::gpu::resource::BufferVersion<Backend>) -> Result<(), String> {
        self.reserve_linear(buffer)
    }
    // GL already observes completion in end_batch.
    #[cfg(any(feature = "wgpu", feature = "vulkan"))]
    fn finish_batch(&mut self) {
        let _ = self.maintain();
    }
    fn shutdown(&mut self) {
        Renderer::shutdown(self);
    }
    fn retire(&mut self) -> Result<(), String> {
        self.select()?;
        self.maintain().map_err(|error| error.to_string())
    }
    fn upload_image(&mut self, size: Size, pixels: Option<&[u8]>) -> Result<Rc<<Backend as NativeResources>::Image>, RenderError> {
        self.select().map_err(failure)?;
        #[cfg(feature = "wgpu")]
        {
            self.track_upload(&mut IssueState::default(), |renderer| renderer.upload_rgba(size, pixels))
        }
        #[cfg(not(feature = "wgpu"))]
        self.create_texture(size, pixels).map_err(|e| failure(e.to_string()))
    }
    fn read_linear(
        &mut self,
        state: &mut IssueState,
        source: &crate::gpu::resource::BufferVersion<Backend>,
        offset: usize,
        len: usize,
    ) -> Result<Self::Fence, RenderError> {
        self.track_upload(state, |renderer| renderer.read_linear(source, offset, len))
    }
    #[cfg(feature = "wgpu")]
    const LINEAR_ALIGNMENT: usize = 4;
    fn direct_copy(&mut self, state: &mut IssueState, copy: DirectCopy<'_, Backend>) -> Result<Self::Fence, RenderError> {
        let proof = self.track_upload(state, |renderer| renderer.direct_copy(copy))?;
        #[cfg(test)]
        DIRECT_COPIES.update(|n| n + 1);
        Ok(proof)
    }
    fn prepare_image(&mut self, state: &mut IssueState, texture: Rc<TextureVersion<Backend>>) -> Result<(), RenderError> {
        // The caller already authenticated the texture and selected its context.
        self.track_upload(state, |renderer| renderer.prepare_texture(texture))
    }
    fn prepare(
        &mut self,
        frame_info: FrameInfo,
        batch: ValidatedBlocks<Backend>,
        init: Option<PassInit<<Backend as NativeResources>::Image>>,
        queries: Option<&mut query::Results>,
    ) -> Result<Prepared, RenderError> {
        let dimensions = frame_info.dimensions();
        let size = Size {
            width: dimensions.width,
            height: dimensions.height,
        };
        let (pending, destination) = batch.into_parts();
        let bindings = query::Results::prepare(queries, &pending, size, |count, batch| QueryPool::new(self.core_ref().clone(), count, batch))?;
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
        // Both owner lists coexist during lowering, then only the
        // prepared references travel with the submitted commands.
        let blocks = crate::gpu::resource::batch::reserve(pending.len())?;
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
        delivery: crate::gpu::backends::Delivery,
        passes: Vec<Self::Prepared>,
        outputs: &[PassImages<<Backend as NativeResources>::Image>],
        mut capture: Option<&mut WindowCapture<Self::Fence>>,
        #[cfg(all(feature = "glow", any(test, feature = "test-support")))] pixels: &mut Vec<u8>,
    ) -> batch::Issue<Self::Fence> {
        #[cfg(any(feature = "vulkan", feature = "wgpu"))]
        return self.render_batch(passes, outputs, capture.take(), delivery);
        #[cfg(any(feature = "glow", feature = "webgl"))]
        {
            use batch::Issue;

            let mut passes = passes;
            let Some(last) = passes.last() else {
                return Issue::Rejected(NC_E_INVALID_ARG.into());
            };
            let window = last.target.is_none();
            let copy = match capture.as_deref_mut().map(|out| self.prepare_copy(out, last.frame_info)).transpose() {
                Ok(copy) => copy,
                Err(e) => return Issue::Rejected(e.into()),
            };
            if let Err(e) = self.begin_batch(window, delivery) {
                return Issue::Rejected(e.into());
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
        let mut frame = self.begin_window(frame_info)?;
        for block in blocks {
            frame.apply_native(block);
        }
        frame.finish()?;
        {
            if let Some((out, copy)) = capture {
                out.fence = Some(copy().map_err(FrameError::new)?);
            }
            #[cfg(all(any(test, feature = "test-support"), feature = "glow"))]
            {
                let size = frame_info.dimensions();
                last_pixels.resize(
                    neocogi_platform::render::checked_rgba_len(size.width, size.height).map_err(|e| FrameError::new(e.to_string()))?,
                    0,
                );
                Renderer::read_fixture(self.core_ref(), None, 0, 0, size.width, size.height, last_pixels).map_err(FrameError::new)?;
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
        let batch = ValidatedBlocks::new(blocks, self.driver.core_ref(), &self.resources.framebuffer).map_err(|error| error.status)?;
        let (blocks, _) = batch.into_parts();
        let blocks = &blocks;
        self.driver.select().map_err(|_| RENDER_E_BACKEND)?;
        // SAFETY: The live owning GL context is selected throughout this measurement.
        let adapter = unsafe { self.driver.core_ref().dispatch().get_parameter_string(glow::RENDERER) };
        let setup_calls = crate::platform::testing::calls::take();
        let mut cold = (0, 0);
        let mut cold_calls = crate::platform::testing::calls::Calls::default();
        let mut warm = (0, 0);
        for frame in 0..=100 {
            let start = Instant::now();
            let prepared = self
                .driver
                .prepare_plan(1, &mut Default::default(), |driver| {
                    blocks
                        .iter()
                        .map(|block| driver.prepare_pass_block(block, None, &[]).map_err(|e| RenderError::from(FrameError::new(e))))
                        .collect::<Result<Vec<_>, _>>()
                })
                .map_err(|error| error.status)?;
            let preparation = start.elapsed().as_nanos();
            let start = Instant::now();
            let mut target = self
                .driver
                .begin_window(FrameInfo::try_new(Dimensioni::new(64, 64), Color { r: 0, g: 0, b: 0, a: 255 }).unwrap())
                .unwrap();
            for block in &prepared {
                target.apply_native(block);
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

    /// A rejected first blit must leave the private cache empty.
    pub(crate) fn has_window_blit_resources(&self) -> bool {
        self.resources.blits.iter().any(|r| r.output.is_none())
    }

    /// Exercise cleanup of already allocated staging without issuing work.
    pub(crate) fn reject_next_capture(&mut self) {
        self.driver.reject_capture = true;
    }
}
