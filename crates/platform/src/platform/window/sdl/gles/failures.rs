//! Import and presentation failures on a real, retained GLES generation.
use super::*;
use crate::{
    gpu::{attachment::OpenError, backends::glow::WaitOverride},
    render::source::DriverIdentity,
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
    /// Fail the first finalizer after any real completion observation.
    AfterWait,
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
    /// Number of completed sync observations at the first failed finalizer.
    before_release: Cell<usize>,
    /// An inert metadata projection may be released from the callback.
    metadata: Cell<Option<DriverIdentity>>,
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
        if self.hooks.fault.get() == Fault::AfterWait && WaitOverride::active_calls() > 0 {
            self.hooks.before_release.set(WaitOverride::active_calls());
            drop(self.hooks.metadata.take());
            return ComResult::Err(NC_E_DROPPED);
        }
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
            "glFinish",
            "glDepthRangef",
            "glStencilMask",
            "glClearStencil",
            "glStencilFuncSeparate",
            "glStencilOpSeparate",
            "glStencilMaskSeparate",
            "glDepthMask",
            "glDepthFunc",
            "glClearDepthf",
            "glClear",
            "glVertexAttribDivisor",
            "glVertexAttribPointer",
            "glVertexAttribIPointer",
            "glVertexAttrib4f",
            "glVertexAttribI4i",
            "glVertexAttribI4ui",
            "glGetFloatv",
            "glSamplerParameterf",
            "glGetInternalformativ",
            "glGenRenderbuffers",
            "glBindRenderbuffer",
            "glRenderbufferStorageMultisample",
            "glFramebufferRenderbuffer",
            "glDeleteRenderbuffers",
            "glSampleCoverage",
            "glGenQueries",
            "glDeleteQueries",
            "glBeginQuery",
            "glEndQuery",
            "glGetQueryObjectuiv",
            "glGenTransformFeedbacks",
            "glBindTransformFeedback",
            "glDeleteTransformFeedbacks",
            "glBeginTransformFeedback",
            "glEndTransformFeedback",
            "glTransformFeedbackVaryings",
            "glGetTransformFeedbackVarying",
            "glGetProgramiv",
            "glBindBufferRange",
            "glBindBufferBase",
            "glDrawArraysInstanced",
            "glDrawBuffers",
            "glFramebufferTexture2D",
            "glTexStorage2D",
            "glTexSubImage2D",
            "glTexStorage3D",
            "glTexSubImage3D",
            "glCompressedTexSubImage3D",
            "glCompressedTexSubImage2D",
            "glUniform4ui",
            "glPolygonOffset",
            "glBlendColor",
            "glLineWidth",
            "glBlitFramebuffer",
            "glClearBufferfv",
            "glClearBufferiv",
            "glClearBufferuiv",
            "glReadBuffer",
            "glBindBuffer",
            "glBindVertexArray",
            "glBufferSubData",
            "glPixelStorei",
            "glGenFramebuffers",
            "glDeleteFramebuffers",
            "glCheckFramebufferStatus",
            "glGetFramebufferAttachmentParameteriv",
            "glReadPixels",
            "glBufferData",
            "glGenBuffers",
            "glDeleteBuffers",
            "glMapBufferRange",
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
                Default::default(),
            )
        }
        .unwrap();
        assert_eq!(hooks.selections.get(), 1);
        // SAFETY: the device above was constructed by NativeDevice::open here.
        let observer = unsafe { crate::platform::testing::NativeProbe::observe(&mut device) };
        let core = observer.local(device.as_com_mut()).unwrap().physical().clone();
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

/// Two batches have signalled. A selection failure during the first
/// owner's destruction must leave no further raw sync calls to perform.
#[test]
#[ignore = "requires SDL GLES"]
fn observe_all_syncs_before_destructor_selection() {
    use crate::gpu::backends::glow::{Backend, GLRenderer};
    use crate::render::RendererBackend;
    use glow::HasContext;
    let _session = native_session();
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    let window = create(&video, "GL release", Size { width: 16, height: 16 }, binding::profile().drawable).unwrap();
    let owner = drawable(&window).unwrap();
    let context = owner.query::<IGlesContextAbi>().unwrap();
    let hooks = Rc::new(Hooks::default());
    let probe: ComArc<IDrawableAbi> = ComArc::new(Probe { context, hooks: hooks.clone() });
    // SAFETY: this forwarding probe retains the original SDL context.
    let (core, _) = unsafe { Core::acquire(&probe, 24) }.unwrap();
    let metadata = crate::gpu::testing::TestDevice::<Backend>::new(core.clone())
        .unwrap()
        .driver_identity()
        .into_result()
        .unwrap();
    hooks.metadata.set(Some(metadata));
    let mut renderer = GLRenderer::new(core.clone(), 16, 16).unwrap();
    let held = WaitOverride::pending();
    let owners = [1, 2].map(|v| {
        let image = renderer.create_texture(Size { width: 1, height: 1 }, Some(&[v, 2, 3, 4])).unwrap();
        Rc::downgrade(&image)
    });
    renderer.maintain().unwrap();
    assert!(owners.iter().all(|image| image.upgrade().is_some()));
    drop(held);
    // SAFETY: both batches were issued by the selected SDL context.
    unsafe { core.dispatch().finish() };
    let observed = WaitOverride::first(glow::ALREADY_SIGNALED);
    hooks.fault.set(Fault::AfterWait);
    assert!(renderer.maintain().is_err());
    assert_eq!(hooks.before_release.get(), 2);
    assert_eq!(observed.calls(), 2);
    assert!(hooks.metadata.take().is_none());
    assert!(owners.iter().all(|image| image.upgrade().is_none()));
    let selections = hooks.selections.get();
    hooks.fault.set(Fault::None);
    assert!(renderer.maintain().is_err());
    drop(renderer);
    assert_eq!(hooks.selections.get(), selections);
}
