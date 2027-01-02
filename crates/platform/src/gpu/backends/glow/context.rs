//! Narrow physical GL lifetime shared by native allocations, never by submission queues.
use glow::HasContext;
#[cfg(not(target_arch = "wasm32"))]
use crate::render::{
    abi::check_outcome,
    backend::abi::{IGlesContextAbi, IDrawableAbi},
};
#[cfg(not(target_arch = "wasm32"))]
use neocogi_com_sdk::{ComArc, NcCopyFromBufferOffset};
#[cfg(not(target_arch = "wasm32"))]
use crate::gpu::open_error::OpenError;
use std::{cell::RefCell, rc::Rc};
#[cfg(target_arch = "wasm32")]
use std::cell::Cell;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::{JsCast, closure::Closure};
#[cfg(target_arch = "wasm32")]
use web_sys::{Event, HtmlCanvasElement, WebGl2RenderingContext};

#[cfg(target_arch = "wasm32")]
const CONTEXT_LOST: u32 = WebGl2RenderingContext::CONTEXT_LOST_WEBGL;
#[cfg(not(target_arch = "wasm32"))]
const CONTEXT_LOST: u32 = glow::CONTEXT_LOST;
#[cfg(target_arch = "wasm32")]
const WEBGL_LOSS_REASON: &str = "WebGL context was lost; recreate the driver and its resources";

/// Actual context/device lifetime, independent of renderer state, input routing and cleanup transport.
/// Allocations may retain this core after every renderer facade has been released.
pub struct Core {
    /// glow discards the GLboolean which reports invalidated mapping contents.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) unmap_buffer: unsafe extern "system" fn(u32) -> u8,
    /// Public binding counts after checking stage and context limits.
    pub(super) bindings: crate::render::shader::BindingLimits,
    /// Enabled range of aliased line widths for this generation.
    pub(super) line_widths: [f32; 2],
    /// Actual range of aliased point sizes for this context generation.
    pub(super) point_sizes: [f32; 2],
    /// Maximum full-extent viewport before the texture size ceiling.
    pub(super) render_extent: [u32; 2],
    /// Per-format multisample renderbuffer support for this generation.
    pub(super) multisample: super::multisample::Limits,
    /// Cube, volume and layer limits for this generation only.
    pub(super) texture_limits: [u32; 3],
    /// WebGL requires explicit activation of the complete ETC2/EAC family.
    #[cfg(target_arch = "wasm32")]
    pub(super) etc2: bool,
    /// Separate shader interface limits from this selected context.
    pub(super) interstage: (u32, u32),
    /// True only if the generation can realize the portable capture layout.
    pub(super) feedback: bool,
    /// Dispatch is kept beside its real physical lifetime; it is not itself the lifetime guard.
    gl: Rc<glow::Context>,
    /// Shared allocations can encounter terminal native failure from Drop through &self.
    /// Interior mutability covers that authoritative lifetime transition only; no borrow crosses COM.
    state: RefCell<State>,
    /// COM attachments pin the exact drawable until the final GL allocation
    /// drops, even after loss. Test-only renderers acquire the same reservation.
    #[cfg(target_arch = "wasm32")]
    _drawable: neocogi_com_sdk::ComArc<crate::render::backend::abi::IDrawableAbi>,
}

/// Physical context availability has a terminal transition; restoration needs a new core/identity.
enum State {
    /// Owns the physical context and the window/canvas it uses.
    Live(Rc<Physical>),
    /// Native context is unavailable; old handles must never be used against another context.
    Failed(String),
}

/// This physical projection pins one generation independently of event routing.
struct Physical {
    /// Calls on the native generation select and present this exact binding.
    #[cfg(not(target_arch = "wasm32"))]
    context: ComArc<IGlesContextAbi>,
    /// The browser owns context loss/restoration; the core treats first loss as terminal.
    #[cfg(target_arch = "wasm32")]
    context: WebGl2RenderingContext,
    /// Only the physical generation's loss registration survives the window's input teardown.
    #[cfg(target_arch = "wasm32")]
    loss: CanvasLoss,
}

/// An inactive drawable of the same SDL GL context. Keep dispatch and
/// every shared allocation on the core across native window selections.
#[cfg(feature = "glow")]
pub(crate) struct WindowTarget(Rc<Physical>);

/// Removable registration on the context's actual canvas. The callback owns only its latch.
#[cfg(target_arch = "wasm32")]
struct CanvasLoss {
    /// Retains the actual canvas for the physical generation and unregistration.
    canvas: HtmlCanvasElement,
    /// Shared with the DOM callback so a loss remains visible after the browser clears its flag.
    observed: Rc<Cell<bool>>,
    /// Browser callback retained for exactly the lifetime of the registration.
    callback: Closure<dyn FnMut(Event)>,
}

#[cfg(target_arch = "wasm32")]
impl CanvasLoss {
    const EVENT: &str = "webglcontextlost";

    /// Latches real loss without changing the page's restoration policy or borrowing Core.
    fn register(canvas: HtmlCanvasElement) -> Result<Self, String> {
        let observed = Rc::new(Cell::new(false));
        let signal = observed.clone();
        // The callback only sets a boolean, so no partial state can escape unwinding.
        let callback = Closure::<dyn FnMut(Event)>::own_assert_unwind_safe(move |event: Event| {
            if event.is_trusted() {
                signal.set(true);
            }
        });
        // Establish Drop rollback before any DOM call that can fail.
        let guard = Self { canvas, observed, callback };
        guard
            .canvas
            .add_event_listener_with_callback_and_bool(Self::EVENT, guard.callback.as_ref().unchecked_ref(), true)
            .map_err(|error| format!("register WebGL context loss: {error:?}"))?;
        Ok(guard)
    }
}

#[cfg(target_arch = "wasm32")]
impl Drop for CanvasLoss {
    /// Unregister before freeing the callback, including on terminal failure and partial assembly.
    fn drop(&mut self) {
        let _ = self
            .canvas
            .remove_event_listener_with_callback_and_bool(Self::EVENT, self.callback.as_ref().unchecked_ref(), true);
    }
}

/// Restore the physical binding, preserving the owner's diagnostic.
#[cfg(not(target_arch = "wasm32"))]
fn select(context: &ComArc<IGlesContextAbi>) -> Result<(), OpenError> {
    let report = context.make_current_result().into_result()?;
    OpenError::check(&report, "select GLES context")
}

/// Missing optional symbols return null. A failed call or a truncated
/// pointer rejects construction even when glow could use a fallback.
#[cfg(not(target_arch = "wasm32"))]
fn resolve(context: &ComArc<IGlesContextAbi>, name: &str) -> Result<*const std::ffi::c_void, OpenError> {
    let address = context.resolve(NcCopyFromBufferOffset::new(0, name.as_bytes())).into_result()?.address;
    Ok(std::ptr::with_exposed_provenance(
        usize::try_from(address).map_err(|_| "GLES address exceeds pointer width")?,
    ))
}

impl Core {
    /// Require the complete attribute table, including slots disabled on
    /// replay. ES 3 and WebGL 2 provide all direct fetch encodings in core.
    fn check_input_limits(gl: &glow::Context) -> Result<(), &'static str> {
        // SAFETY: the selected ES3 or WebGL2 context exposes this scalar query.
        if unsafe { gl.get_parameter_i32(glow::MAX_VERTEX_ATTRIBS) } < 16 {
            return Err("insufficient vertex attribute locations");
        }
        // SAFETY: the owning ES3 or WebGL2 context is current, the limit is scalar.
        let alignment = unsafe { gl.get_parameter_i32(glow::UNIFORM_BUFFER_OFFSET_ALIGNMENT) };
        if alignment <= 0 || !crate::gpu::UNIFORM_ALIGNMENT.is_multiple_of(alignment as u32) {
            return Err("incompatible uniform buffer offset alignment");
        }
        Ok(())
    }

    /// GLSL private values use ordinary uniforms. Public uniform blocks
    /// and texture units therefore each have their own full stage range.
    fn binding_limits(gl: &glow::Context) -> crate::render::shader::BindingLimits {
        let profile = crate::render::shader::BindingLimits::MAX;
        // SAFETY: the new context is current. Every queried limit is a
        // scalar integer of the ES 3.0 and WebGL 2 core APIs.
        let get = |name| unsafe { gl.get_parameter_i32(name).max(0) as u32 };
        let textures = profile
            .textures
            // Count one vector per native sampler conservatively. Leave
            // eight texture state vectors, depth range and target height.
            .min(get(glow::MAX_VERTEX_UNIFORM_VECTORS).saturating_sub(10))
            .min(get(glow::MAX_FRAGMENT_UNIFORM_VECTORS).saturating_sub(10))
            .min(get(glow::MAX_VERTEX_TEXTURE_IMAGE_UNITS))
            .min(get(glow::MAX_TEXTURE_IMAGE_UNITS))
            .min(get(glow::MAX_COMBINED_TEXTURE_IMAGE_UNITS).saturating_sub(profile.textures));
        let uniforms = profile
            .uniforms
            .min(get(glow::MAX_VERTEX_UNIFORM_BLOCKS))
            .min(get(glow::MAX_FRAGMENT_UNIFORM_BLOCKS))
            .min(get(glow::MAX_COMBINED_UNIFORM_BLOCKS) / 2)
            .min(get(glow::MAX_UNIFORM_BUFFER_BINDINGS).saturating_sub(profile.uniforms));
        crate::render::shader::BindingLimits { textures, uniforms }
    }

    /// GL exposes the aliased point and line intervals as pairs of floats.
    fn raster_range(gl: &glow::Context, parameter: u32) -> [f32; 2] {
        let mut sizes = [1.0; 2];
        // SAFETY: this ES3 context is current. The query returns exactly two floats.
        unsafe { gl.get_parameter_f32_slice(parameter, &mut sizes) };
        sizes
    }

    /// Called only as the dedicated, current generation is adopted. Query
    /// once so later link preparation never touches a disowned context.
    fn interstage_limits(gl: &glow::Context) -> (u32, u32) {
        // SAFETY: both parameters are integer limits of this current ES 3
        // or WebGL 2 context. Nonpositive values grant no components.
        unsafe {
            (
                gl.get_parameter_i32(glow::MAX_VERTEX_OUTPUT_COMPONENTS).max(0) as u32,
                gl.get_parameter_i32(glow::MAX_FRAGMENT_INPUT_COMPONENTS).max(0) as u32,
            )
        }
    }
    /// Read the independent X and Y viewport bounds at context adoption.
    fn render_extent(gl: &glow::Context) -> [u32; 2] {
        let mut size = [0; 2];
        // SAFETY: a current ES3 context returns exactly two integer dimensions.
        unsafe { gl.get_parameter_i32_slice(glow::MAX_VIEWPORT_DIMS, &mut size) };
        size.map(|n| n.max(0) as u32)
    }
    /// Read target-specific limits while adopting a current context.
    fn texture_limits(gl: &glow::Context) -> [u32; 3] {
        [glow::MAX_CUBE_MAP_TEXTURE_SIZE, glow::MAX_3D_TEXTURE_SIZE, glow::MAX_ARRAY_TEXTURE_LAYERS].map(|name| {
            // SAFETY: each query returns one integer on GLES 3 and WebGL 2.
            unsafe { gl.get_parameter_i32(name).max(0) as u32 }
        })
    }
    /// Query once during acquisition without a second foreign context selection.
    ///
    /// # Safety
    /// The ES3 or WebGL 2 context belonging to this dispatch must be current.
    pub(crate) unsafe fn current_max_texture_side(gl: &glow::Context) -> Result<u32, String> {
        // SAFETY: the caller has selected this context and both APIs support the query.
        let side = unsafe { gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE) };
        if side <= 0 {
            return Err("invalid GL maximum texture size".into());
        }
        Ok(side as u32)
    }

    /// Transfer a trusted context and the dispatch loaded for it.
    ///
    /// # Safety
    /// Dispatch must target this exact context. The provider must retain
    /// the context and its surfaces on this thread until final release.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) unsafe fn from_context(gl: Rc<glow::Context>, context: ComArc<IGlesContextAbi>) -> Result<Rc<Self>, String> {
        select(&context).map_err(|e| crate::render::abi::RenderError::from(e).message)?;
        Self::from_current(gl, context).map_err(|e| crate::render::abi::RenderError::from(e).message)
    }

    /// Resolution must preserve the verified selection until this dispatch
    /// is adopted. A repeated selection could fail independently.
    #[cfg(not(target_arch = "wasm32"))]
    fn from_current(gl: Rc<glow::Context>, context: ComArc<IGlesContextAbi>) -> Result<Rc<Self>, OpenError> {
        // External dispatches also use the upload and readback map paths.
        if resolve(&context, "glMapBufferRange")?.is_null() {
            return Err("missing GLES function glMapBufferRange".into());
        }
        let unmap_buffer = {
            let ptr = resolve(&context, "glUnmapBuffer")?;
            if ptr.is_null() {
                return Err("missing GLES function glUnmapBuffer".into());
            }
            // SAFETY: both construction paths require a trusted current ES3
            // dispatch. GLenum is u32 and GLboolean is an unsigned byte.
            unsafe { std::mem::transmute::<*const std::ffi::c_void, unsafe extern "system" fn(u32) -> u8>(ptr) }
        };
        Self::check_input_limits(&gl)?;
        Ok(Rc::new(Self {
            unmap_buffer,
            interstage: Self::interstage_limits(&gl),
            // SAFETY: these are scalar limits in the selected ES3 or WebGL2 context.
            feedback: unsafe {
                gl.get_parameter_i32(glow::MAX_TRANSFORM_FEEDBACK_INTERLEAVED_COMPONENTS) >= 64
                    && gl.get_parameter_i32(glow::MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS) >= 4
                    && gl.get_parameter_i32(glow::MAX_TRANSFORM_FEEDBACK_SEPARATE_COMPONENTS) >= 4
            },
            bindings: Self::binding_limits(&gl),
            point_sizes: Self::raster_range(&gl, glow::ALIASED_POINT_SIZE_RANGE),
            line_widths: Self::raster_range(&gl, glow::ALIASED_LINE_WIDTH_RANGE),
            render_extent: Self::render_extent(&gl),
            multisample: super::multisample::Limits::probe(&gl),
            texture_limits: Self::texture_limits(&gl),
            gl,
            state: RefCell::new(State::Live(Rc::new(Physical { context }))),
        }))
    }

    /// Import the dispatch of a dedicated current ES3 generation.
    ///
    /// # Safety
    /// The trusted owner supplies valid functions with the native GLES ABI,
    /// a live context and a complete default framebuffer. Resolution must
    /// leave that context selected. Only the owning thread can call it.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) unsafe fn acquire(drawable: &ComArc<IDrawableAbi>, depth_bits: u8) -> Result<(Rc<Self>, u32), OpenError> {
        let context = drawable.query::<IGlesContextAbi>()?;
        if context.as_raw().object != drawable.as_raw().object {
            return Err("unrelated GLES context".into());
        }
        select(&context)?;
        // Pin initialization, synchronization and vertex input dispatch before
        // accepting the provider. A successful null result is still unavailable.
        let mut required = [
            ("glBindFramebuffer", std::ptr::null()),
            ("glDepthRangef", std::ptr::null()),
            ("glStencilMask", std::ptr::null()),
            ("glClearStencil", std::ptr::null()),
            ("glStencilFuncSeparate", std::ptr::null()),
            ("glStencilOpSeparate", std::ptr::null()),
            ("glStencilMaskSeparate", std::ptr::null()),
            ("glDepthMask", std::ptr::null()),
            ("glDepthFunc", std::ptr::null()),
            ("glClearDepthf", std::ptr::null()),
            ("glClear", std::ptr::null()),
            ("glVertexAttribDivisor", std::ptr::null()),
            ("glVertexAttribPointer", std::ptr::null()),
            ("glVertexAttribIPointer", std::ptr::null()),
            ("glEnableVertexAttribArray", std::ptr::null()),
            ("glDisableVertexAttribArray", std::ptr::null()),
            ("glFenceSync", std::ptr::null()),
            ("glClientWaitSync", std::ptr::null()),
            ("glWaitSync", std::ptr::null()),
            ("glDeleteSync", std::ptr::null()),
            ("glFlush", std::ptr::null()),
            ("glFinish", std::ptr::null()),
            ("glGetError", std::ptr::null()),
            ("glGetString", std::ptr::null()),
            ("glGetStringi", std::ptr::null()),
            ("glGetIntegerv", std::ptr::null()),
            ("glGetFloatv", std::ptr::null()),
            ("glSamplerParameterf", std::ptr::null()),
            ("glGetInternalformativ", std::ptr::null()),
            ("glGenRenderbuffers", std::ptr::null()),
            ("glBindRenderbuffer", std::ptr::null()),
            ("glRenderbufferStorageMultisample", std::ptr::null()),
            ("glFramebufferRenderbuffer", std::ptr::null()),
            ("glDeleteRenderbuffers", std::ptr::null()),
            ("glSampleCoverage", std::ptr::null()),
            ("glGenQueries", std::ptr::null()),
            ("glDeleteQueries", std::ptr::null()),
            ("glBeginQuery", std::ptr::null()),
            ("glEndQuery", std::ptr::null()),
            ("glGetQueryObjectuiv", std::ptr::null()),
            ("glGenTransformFeedbacks", std::ptr::null()),
            ("glBindTransformFeedback", std::ptr::null()),
            ("glDeleteTransformFeedbacks", std::ptr::null()),
            ("glBeginTransformFeedback", std::ptr::null()),
            ("glEndTransformFeedback", std::ptr::null()),
            ("glTransformFeedbackVaryings", std::ptr::null()),
            ("glGetTransformFeedbackVarying", std::ptr::null()),
            ("glGetProgramiv", std::ptr::null()),
            ("glBindBufferRange", std::ptr::null()),
            ("glBindBufferBase", std::ptr::null()),
            ("glDrawArraysInstanced", std::ptr::null()),
            ("glDrawBuffers", std::ptr::null()),
            ("glFramebufferTexture2D", std::ptr::null()),
            ("glTexStorage2D", std::ptr::null()),
            ("glTexSubImage2D", std::ptr::null()),
            ("glTexStorage3D", std::ptr::null()),
            ("glTexSubImage3D", std::ptr::null()),
            ("glCompressedTexSubImage3D", std::ptr::null()),
            ("glCompressedTexSubImage2D", std::ptr::null()),
            ("glUniform4ui", std::ptr::null()),
            ("glPolygonOffset", std::ptr::null()),
            ("glBlendColor", std::ptr::null()),
            ("glLineWidth", std::ptr::null()),
            ("glBlitFramebuffer", std::ptr::null()),
            ("glClearBufferfv", std::ptr::null()),
            ("glClearBufferiv", std::ptr::null()),
            ("glClearBufferuiv", std::ptr::null()),
            ("glReadBuffer", std::ptr::null()),
            ("glBindBuffer", std::ptr::null()),
            ("glBindVertexArray", std::ptr::null()),
            ("glBufferSubData", std::ptr::null()),
            ("glPixelStorei", std::ptr::null()),
            ("glGenFramebuffers", std::ptr::null()),
            ("glDeleteFramebuffers", std::ptr::null()),
            ("glCheckFramebufferStatus", std::ptr::null()),
            ("glGetFramebufferAttachmentParameteriv", std::ptr::null()),
            ("glReadPixels", std::ptr::null()),
            ("glBufferData", std::ptr::null()),
            ("glGenBuffers", std::ptr::null()),
            ("glDeleteBuffers", std::ptr::null()),
            ("glMapBufferRange", std::ptr::null()),
        ];
        for (name, p) in &mut required {
            *p = resolve(&context, name)?;
            if p.is_null() {
                return Err(format!("missing GLES function {name}").into());
            }
        }
        let mut failure = None;
        // SAFETY: the owner guarantees a current ES3 dispatch with the
        // correct ABI. The mandatory initialization calls are pinned above.
        let gl = unsafe {
            glow::Context::from_loader_function(|name| {
                if let Some((_, p)) = required.iter().find(|(n, _)| *n == name) {
                    return *p;
                }
                match resolve(&context, name) {
                    Ok(p) => p,
                    Err(e) => {
                        failure.get_or_insert(e);
                        std::ptr::null()
                    }
                }
            })
        };
        if let Some(e) = failure {
            return Err(e);
        }
        if !gl.version().is_embedded || gl.version().major < 3 {
            return Err("expected an OpenGL ES 3 context".into());
        }
        // A supplied context may have a user FBO bound. Validate depth on
        // the actual presentation target and leave it selected for setup.
        // SAFETY: this dedicated ES3 context is current with verified dispatch.
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
        // SAFETY: the selected context owns this default framebuffer.
        if unsafe { gl.get_parameter_i32(glow::DEPTH_BITS) } < i32::from(depth_bits) {
            return Err("insufficient GLES depth buffer".into());
        }
        // Keep identification in the verified acquisition path. Adopting an existing
        // dispatch must remain free of GL calls, including in a diagnostic build.
        #[cfg(any(test, feature = "test-support"))]
        if std::env::var_os("NEOCOGI_REPORT_GPU").is_some() {
            // SAFETY: the selected ES3 context provides glGetString for all three names.
            unsafe {
                eprintln!(
                    "GLES vendor={} renderer={} version={}",
                    gl.get_parameter_string(glow::VENDOR),
                    gl.get_parameter_string(glow::RENDERER),
                    gl.get_parameter_string(glow::VERSION)
                );
            }
        }
        // SAFETY: dispatch and default framebuffer were just verified on this thread.
        let max_side = unsafe { Self::current_max_texture_side(&gl) }?;
        Ok((Self::from_current(Rc::new(gl), context)?, max_side))
    }

    /// Only clone an Rc while borrowing state. COM AddRef, final release
    /// and browser calls must all run outside this borrow.
    fn physical(&self) -> Result<Rc<Physical>, String> {
        match &*self.state.borrow() {
            State::Live(physical) => Ok(physical.clone()),
            State::Failed(reason) => Err(reason.clone()),
        }
    }

    /// Check the peer binding before publishing it and restore the
    /// original drawable, including after a failed compatibility test.
    ///
    /// # Safety
    /// The trusted SDL host must supply a binding for this exact GL context.
    #[cfg(feature = "glow")]
    pub(crate) unsafe fn open_window(&self, drawable: &ComArc<IDrawableAbi>) -> Result<WindowTarget, OpenError> {
        self.ensure_live()?;
        let context = drawable.query::<IGlesContextAbi>()?;
        let selection = select(&context).and_then(|()| {
            // SAFETY: the peer uses exactly the context and dispatch of this
            // core. Check the default framebuffer, independent of the last FBO.
            unsafe {
                self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                if self.gl.get_parameter_i32(glow::DEPTH_BITS) < i32::from(super::WINDOW_DEPTH_BITS) {
                    return Err("insufficient GLES window depth".into());
                }
            }
            Ok(())
        });
        self.current()?;
        selection?;
        Ok(WindowTarget(Rc::new(Physical { context })))
    }

    /// Switch the binding used for future selection, drawing and swap.
    /// Selection itself runs outside the state borrow in current().
    ///
    /// # Safety
    /// Both targets must have been opened by this same core.
    #[cfg(feature = "glow")]
    pub(crate) unsafe fn replace_window(&self, next: WindowTarget) -> Result<WindowTarget, String> {
        match &mut *self.state.borrow_mut() {
            State::Live(physical) => Ok(WindowTarget(std::mem::replace(physical, next.0))),
            State::Failed(reason) => Err(reason.clone()),
        }
    }

    /// Called once after successful default-framebuffer execution. Never
    /// retry an ambiguous presentation or present an offscreen image.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn present(&self) -> Result<(), String> {
        self.current()?;
        let physical = self.physical()?;
        let result = physical
            .context
            .swap_result()
            .into_result()
            .map_err(|e| e.to_string())
            .and_then(|report| check_outcome(&report, "present GLES frame").map_err(|e| e.to_string()));
        // A nested callback may have latched terminal failure. A failed
        // swap has ambiguous acceptance and must never be retried.
        if let State::Failed(reason) = &*self.state.borrow() {
            return Err(reason.clone());
        }
        result.map_err(|reason| self.lose(reason))
    }

    /// Constructs dispatch and observes terminal loss on the exact canvas owned by the context.
    #[cfg(all(target_arch = "wasm32", any(test, feature = "test-support")))]
    pub(crate) fn from_canvas(canvas: HtmlCanvasElement, context: WebGl2RenderingContext) -> Result<Rc<Self>, String> {
        let target = crate::platform::window::target(&canvas).map_err(|s| format!("reserve WebGL canvas: {s}"))?;
        Self::from_drawable(canvas, context, target)
    }

    /// Keep the authenticated COM owner alongside the browser binding.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn from_drawable(
        canvas: HtmlCanvasElement,
        context: WebGl2RenderingContext,
        drawable: neocogi_com_sdk::ComArc<crate::render::backend::abi::IDrawableAbi>,
    ) -> Result<Rc<Self>, String> {
        if !context.canvas().is_some_and(|owner| js_sys::Object::is(owner.as_ref(), canvas.as_ref())) {
            return Err("WebGL context does not belong to the selected canvas".into());
        }
        if context.is_context_lost() {
            return Err(WEBGL_LOSS_REASON.into());
        }
        // Query the actual default framebuffer attributes. A bound user
        // FBO must never mask a depthless default framebuffer.
        if context.get_context_attributes().and_then(|attrs| attrs.get_depth()) != Some(true) {
            return Err("WebGL2 requires a default depth buffer".into());
        }
        let loss = CanvasLoss::register(canvas)?;
        let gl = Rc::new(glow::Context::from_webgl2_context(context.clone()));
        Self::check_input_limits(&gl)?;
        let core = Rc::new(Self {
            interstage: Self::interstage_limits(&gl),
            // SAFETY: these are scalar limits in the selected ES3 or WebGL2 context.
            feedback: unsafe {
                gl.get_parameter_i32(glow::MAX_TRANSFORM_FEEDBACK_INTERLEAVED_COMPONENTS) >= 64
                    && gl.get_parameter_i32(glow::MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS) >= 4
                    && gl.get_parameter_i32(glow::MAX_TRANSFORM_FEEDBACK_SEPARATE_COMPONENTS) >= 4
            },
            bindings: Self::binding_limits(&gl),
            point_sizes: Self::raster_range(&gl, glow::ALIASED_POINT_SIZE_RANGE),
            line_widths: Self::raster_range(&gl, glow::ALIASED_LINE_WIDTH_RANGE),
            render_extent: Self::render_extent(&gl),
            multisample: super::multisample::Limits::probe(&gl, &context),
            texture_limits: Self::texture_limits(&gl),
            gl,
            etc2: context.get_extension("WEBGL_compressed_texture_etc").ok().flatten().is_some(),
            state: RefCell::new(State::Live(Rc::new(Physical { context, loss }))),
            _drawable: drawable,
        });
        core.current()?;
        Ok(core)
    }

    /// Read-only dispatch for trusted native execution; allocation lifetime stays with this Core.
    pub(crate) fn dispatch(&self) -> &Rc<glow::Context> {
        &self.gl
    }

    /// Snapshot the actual browser dispatch without retaining a state borrow
    /// across JS calls. Bindings may have been created outside glow.
    #[cfg(target_arch = "wasm32")]
    pub(super) fn webgl(&self) -> Result<WebGl2RenderingContext, String> {
        self.ensure_live()?;
        Ok(self.physical()?.context.clone())
    }

    /// Direct frames recheck the original drawable before issuing window
    /// work. Query and release the projection outside the state borrow.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn drawable_size(&self) -> Result<neocogi_platform::render::abi::Size, String> {
        let physical = self.physical()?;
        let drawable = physical.context.query::<IDrawableAbi>().map_err(|e| e.to_string())?;
        if drawable.as_raw().object != physical.context.as_raw().object {
            return Err("unrelated GLES drawable".into());
        }
        self.ensure_live()?;
        let result = drawable.pixel_size().into_result().map_err(|e| e.to_string());
        drop(drawable);
        let size = result?;
        self.current()?;
        Ok(size)
    }

    /// Observes the actual WebGL drawing buffer without depending on the renderer's
    /// submission state or changing requested canvas attributes.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn drawable_size(&self) -> Result<neocogi_platform::render::abi::Size, String> {
        self.current()?;
        let physical = self.physical()?;
        let width = physical.context.drawing_buffer_width();
        self.ensure_live()?;
        let height = physical.context.drawing_buffer_height();
        self.current()?;
        Ok(neocogi_platform::render::abi::Size { width, height })
    }

    /// Select the exact generation. A nested call can fail it even if
    /// this outer selection (including outcome release) succeeds.
    pub(crate) fn current(&self) -> Result<(), String> {
        let physical = self.physical()?;
        #[cfg(not(target_arch = "wasm32"))]
        select(&physical.context).map_err(|e| self.lose(crate::render::abi::RenderError::from(e).message))?;
        #[cfg(target_arch = "wasm32")]
        if physical.loss.observed.get() || physical.context.is_context_lost() {
            return Err(self.lose(WEBGL_LOSS_REASON.into()));
        }
        self.ensure_live()
    }

    /// Report terminal loss without calling the context provider. A
    /// browser can restore its own context while this core remains failed.
    pub(super) fn ensure_live(&self) -> Result<(), String> {
        let state = self.state.borrow();
        match &*state {
            State::Failed(reason) => Err(reason.clone()),
            #[cfg(target_arch = "wasm32")]
            State::Live(physical) if physical.loss.observed.get() => {
                drop(state);
                Err(self.lose(WEBGL_LOSS_REASON.into()))
            }
            State::Live(_) => Ok(()),
        }
    }

    /// Reads a native diagnostic after operations on this selected context and latches actual loss.
    pub(crate) fn check_error(&self, operation: &str) -> Result<(), String> {
        self.ensure_live()?;
        // SAFETY: Only the owner of this context's active execution phase calls this method.
        let error = unsafe { self.gl.get_error() };
        match error {
            glow::NO_ERROR => self.ensure_live(),
            CONTEXT_LOST => Err(self.lose(format!("{operation} failed with context loss (0x{error:04x})"))),
            _ => Err(format!("{operation} failed with error 0x{error:04x}")),
        }
    }

    /// Preserves the first terminal cause and releases the old physical owner outside the state borrow.
    fn lose(&self, reason: String) -> String {
        if let State::Failed(first) = &*self.state.borrow() {
            return first.clone();
        }
        let previous = self.state.replace(State::Failed(reason.clone()));
        drop(previous);
        reason
    }

    /// Final release can synchronously enter the provider, even during another
    /// selection. Recheck terminal loss on return. Drop cannot report failure,
    /// so leave it latched and skip deletion on any unverified context.
    pub(in crate::gpu::backends::glow) fn for_drop(&self) -> bool {
        self.current().is_ok()
    }
}
