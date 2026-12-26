//! Import and presentation failures on a real, retained GLES generation.
use super::*;
use crate::{
    gpu::attachment::OpenError,
    platform::{binding, tests::native_session},
};
use neocogi_com_sdk::NC_E_DROPPED;
use std::cell::Cell;

/// A deliberately failed callback, including a terminal nested selection.
#[derive(Clone, Copy, PartialEq, Default)]
enum Fault {
    /// Let all calls enter the real GLES binding.
    #[default]
    None,
    /// Fail transport before dispatch.
    Select,
    /// Fail address lookup.
    Resolve,
    /// The provider succeeded but exposes no function for this entry.
    Missing(&'static str),
    /// The swap cannot confirm presentation.
    Swap,
    /// A nested call loses the generation even though swap reports success.
    Nested,
}

/// Controlled behavior shared with the assertions. The weak edge allows
/// callback reentry without extending the context lifetime.
#[derive(Default)]
struct Hooks {
    /// Selected by the test before each call.
    fault: Cell<Fault>,
    /// Counts attempts, including ambiguous failures.
    swaps: Cell<usize>,
    /// Detect redundant selection inside renderer or executor construction.
    selections: Cell<usize>,
    /// Set only after successful context admission.
    core: Cell<std::rc::Weak<Core>>,
}
/// Transparent forwarding retains a real current generation during the test.
#[com_object(persist = false, interfaces(IDrawable, IGlesContext))]
struct Probe {
    /// Same physical context and window throughout.
    context: ComArc<IGlesContextAbi>,
    /// Enabled once per scenario.
    hooks: Rc<Hooks>,
}
impl IDrawable for Probe {
    fn pixel_size(&self) -> ComResult<Size, NcStatus> {
        self.context.query::<IDrawableAbi>().unwrap().pixel_size()
    }
}
impl IGlesContext for Probe {
    fn make_current_result(&self) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        self.hooks.selections.set(self.hooks.selections.get() + 1);
        if self.hooks.fault.get() == Fault::Select {
            return ComResult::Err(NC_E_DROPPED);
        }
        self.context.make_current_result()
    }
    fn resolve(&self, name: NcCopyFromBufferOffset<'_, u8>) -> ComResult<GlProcAddress, NcStatus> {
        if self.hooks.fault.get() == Fault::Resolve {
            return ComResult::Err(NC_E_DROPPED);
        }
        if let Fault::Missing(symbol) = self.hooks.fault.get()
            && name.as_slice() == symbol.as_bytes()
        {
            return ComResult::Ok(GlProcAddress { address: 0 });
        }
        self.context.resolve(name)
    }
    fn swap_result(&self) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        self.hooks.swaps.set(self.hooks.swaps.get() + 1);
        match self.hooks.fault.get() {
            Fault::Swap => ComResult::Err(NC_E_DROPPED),
            Fault::Nested => {
                self.hooks.fault.set(Fault::Select);
                assert!(self.hooks.core.take().upgrade().unwrap().current().is_err());
                ComResult::Ok(operation_result(Ok(())))
            }
            _ => panic!("unexpected presentation"),
        }
    }
}

/// A user FBO must not mask the default framebuffer's capabilities.
/// Failed import propagates its original transport code and a failed
/// presentation is never replayed, even after selection recovers.
#[test]
#[ignore = "requires SDL GLES"]
fn import_binds_default_and_failed_swap_is_terminal() {
    use glow::HasContext;
    let _session = native_session();
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    for fault in [Fault::Swap, Fault::Nested] {
        let window = create(&video, "GLES provider", Size { width: 16, height: 16 }, binding::profile().drawable).unwrap();
        let owner = drawable(&window).unwrap();
        let context = owner.query::<IGlesContextAbi>().unwrap();
        check_outcome(&context.make_current_result().into_result().unwrap(), "select").unwrap();
        // SAFETY: SDL has selected this ES3 context for the current thread.
        let (gl, fbo) = unsafe {
            let gl = glow::Context::from_loader_function(|name| video.gl_get_proc_address(name) as *const _);
            let fbo = gl.create_framebuffer().unwrap();
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            (gl, fbo)
        };
        let hooks = Rc::new(Hooks::default());
        let probe: ComArc<IDrawableAbi> = ComArc::new(Probe { context, hooks: hooks.clone() });
        // SAFETY: this forwarding probe returns only the matched SDL dispatch.
        let acquire = || unsafe { Core::acquire(&probe, 24) };
        for failure in [Fault::Select, Fault::Resolve] {
            hooks.fault.set(failure);
            assert!(matches!(acquire(), Err(OpenError::Call(NC_E_DROPPED))));
        }
        for symbol in [
            "glDepthRangef",
            #[cfg(feature = "extended-rendering")]
            "glStencilMask",
            #[cfg(feature = "extended-rendering")]
            "glClearStencil",
            #[cfg(feature = "extended-rendering")]
            "glStencilFuncSeparate",
            #[cfg(feature = "extended-rendering")]
            "glStencilOpSeparate",
            #[cfg(feature = "extended-rendering")]
            "glStencilMaskSeparate",
            "glDepthMask",
            "glDepthFunc",
            "glClearDepthf",
            "glClear",
            "glVertexAttribDivisor",
            "glVertexAttribPointer",
            "glVertexAttribIPointer",
            #[cfg(feature = "extended-rendering")]
            "glVertexAttrib4f",
            #[cfg(feature = "extended-rendering")]
            "glVertexAttribI4i",
            #[cfg(feature = "extended-rendering")]
            "glVertexAttribI4ui",
            #[cfg(feature = "extended-rendering")]
            "glGetFloatv",
            #[cfg(feature = "extended-rendering")]
            "glSamplerParameterf",
            #[cfg(feature = "extended-rendering")]
            "glGetInternalformativ",
            #[cfg(feature = "extended-rendering")]
            "glGenRenderbuffers",
            #[cfg(feature = "extended-rendering")]
            "glBindRenderbuffer",
            #[cfg(feature = "extended-rendering")]
            "glRenderbufferStorageMultisample",
            #[cfg(feature = "extended-rendering")]
            "glFramebufferRenderbuffer",
            #[cfg(feature = "extended-rendering")]
            "glDeleteRenderbuffers",
            #[cfg(feature = "extended-rendering")]
            "glSampleCoverage",
            #[cfg(feature = "extended-rendering")]
            "glGenQueries",
            #[cfg(feature = "extended-rendering")]
            "glDeleteQueries",
            #[cfg(feature = "extended-rendering")]
            "glBeginQuery",
            #[cfg(feature = "extended-rendering")]
            "glEndQuery",
            #[cfg(feature = "extended-rendering")]
            "glGetQueryObjectuiv",
            #[cfg(feature = "extended-rendering")]
            "glGenTransformFeedbacks",
            #[cfg(feature = "extended-rendering")]
            "glBindTransformFeedback",
            #[cfg(feature = "extended-rendering")]
            "glDeleteTransformFeedbacks",
            #[cfg(feature = "extended-rendering")]
            "glBeginTransformFeedback",
            #[cfg(feature = "extended-rendering")]
            "glEndTransformFeedback",
            #[cfg(feature = "extended-rendering")]
            "glTransformFeedbackVaryings",
            #[cfg(feature = "extended-rendering")]
            "glGetTransformFeedbackVarying",
            #[cfg(feature = "extended-rendering")]
            "glGetProgramiv",
            #[cfg(feature = "extended-rendering")]
            "glBindBufferRange",
            #[cfg(feature = "extended-rendering")]
            "glBindBufferBase",
            #[cfg(feature = "extended-rendering")]
            "glDrawArraysInstanced",
            "glDrawBuffers",
            "glFramebufferTexture2D",
            "glTexStorage2D",
            "glTexSubImage2D",
            #[cfg(feature = "extended-rendering")]
            "glTexStorage3D",
            #[cfg(feature = "extended-rendering")]
            "glTexSubImage3D",
            #[cfg(feature = "extended-rendering")]
            "glCompressedTexSubImage3D",
            #[cfg(feature = "extended-rendering")]
            "glCompressedTexSubImage2D",
            #[cfg(feature = "extended-rendering")]
            "glUniform4ui",
            #[cfg(feature = "extended-rendering")]
            "glPolygonOffset",
            #[cfg(feature = "extended-rendering")]
            "glBlendColor",
            #[cfg(feature = "extended-rendering")]
            "glLineWidth",
            #[cfg(feature = "extended-rendering")]
            "glBlitFramebuffer",
            #[cfg(feature = "extended-rendering")]
            "glClearBufferfv",
            #[cfg(feature = "extended-rendering")]
            "glClearBufferiv",
            #[cfg(feature = "extended-rendering")]
            "glClearBufferuiv",
            #[cfg(any(feature = "extended-rendering", test, feature = "test-support"))]
            "glReadBuffer",
            #[cfg(any(feature = "extended-rendering", test, feature = "test-support"))]
            "glBindBuffer",
            #[cfg(any(feature = "extended-rendering", test, feature = "test-support"))]
            "glPixelStorei",
            "glGenFramebuffers",
            "glDeleteFramebuffers",
            "glCheckFramebufferStatus",
            #[cfg(feature = "extended-rendering")]
            "glGetFramebufferAttachmentParameteriv",
            #[cfg(any(feature = "extended-rendering", test, feature = "test-support"))]
            "glReadPixels",
            #[cfg(feature = "extended-rendering")]
            "glBufferData",
            #[cfg(feature = "extended-rendering")]
            "glGenBuffers",
            #[cfg(feature = "extended-rendering")]
            "glDeleteBuffers",
            #[cfg(feature = "extended-rendering")]
            "glMapBufferRange",
            #[cfg(feature = "extended-rendering")]
            "glUnmapBuffer",
        ] {
            hooks.fault.set(Fault::Missing(symbol));
            assert!(matches!(acquire(), Err(OpenError::Rejected(error)) if error.message.contains(symbol)));
        }
        hooks.fault.set(Fault::None);
        hooks.selections.set(0);
        // SAFETY: same selected SDL dispatch as the acquisition probes.
        let mut device = unsafe {
            crate::gpu::endpoint::NativeDevice::open(
                probe.clone(),
                probe.pixel_size().into_result().unwrap(),
                binding::profile(),
                binding::Selection::Direct.compiler().unwrap(),
            )
        }
        .unwrap();
        assert_eq!(hooks.selections.get(), 1);
        // SAFETY: the device above was constructed by NativeDevice::open here.
        let observer = unsafe { crate::platform::testing::NativeProbe::observe(&mut device) };
        let core = observer.local(&mut device).unwrap().physical().clone();
        // SAFETY: successful import leaves the same generation current.
        unsafe {
            assert_eq!(gl.get_parameter_i32(glow::FRAMEBUFFER_BINDING), 0);
            gl.delete_framebuffer(fbo);
        }
        hooks.core.set(Rc::downgrade(&core));
        hooks.fault.set(fault);
        let failed = core.present().unwrap_err();
        hooks.fault.set(Fault::None);
        assert_eq!(core.present().unwrap_err(), failed);
        assert_eq!(hooks.swaps.get(), 1);
    }
}
