//! Transfer binding snapshots. Preserve both default and external objects.
//! The caller keeps this generation current through the returned restoration.
use super::Core;
#[cfg(not(target_arch = "wasm32"))]
use glow::HasContext;

/// Restoring a name from an old generation after loss would modify the
/// wrong context. The caller already selects after any foreign callbacks.
fn only_live<'a>(core: &'a Core, restore: impl FnOnce() + 'a) -> impl FnOnce() + 'a {
    move || {
        if core.ensure_live().is_ok() {
            restore();
        }
    }
}

/// The selected binding point and its distinct query token.
#[derive(Clone, Copy)]
pub(super) enum Framebuffer {
    /// Source of a read or blit.
    Read,
    /// Attachment under construction or receiving a blit.
    Draw,
}
impl Framebuffer {
    /// Keep the target paired with its own binding query.
    fn names(self) -> (u32, u32) {
        match self {
            Self::Read => (glow::READ_FRAMEBUFFER, glow::READ_FRAMEBUFFER_BINDING),
            Self::Draw => (glow::DRAW_FRAMEBUFFER, glow::DRAW_FRAMEBUFFER_BINDING),
        }
    }

    /// Draw and read buffer selectors are state of the original FBO.
    /// Binding the same object restores them without changing selectors.
    pub(super) fn save(self, core: &Core) -> Result<impl FnOnce() + '_, String> {
        let (target, name) = self.names();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let gl = core.dispatch();
            // SAFETY: the same generation stays current and owns this name.
            let value = unsafe { gl.get_parameter_framebuffer(name) };
            core.check_error("save framebuffer binding")?;
            Ok(only_live(core, move || unsafe { gl.bind_framebuffer(target, value) }))
        }
        #[cfg(target_arch = "wasm32")]
        {
            let gl = core.webgl()?;
            let value = binding::<web_sys::WebGlFramebuffer>(&gl, name)?;
            core.check_error("save framebuffer binding")?;
            Ok(only_live(core, move || gl.bind_framebuffer(target, value.as_ref())))
        }
    }
}

/// A transfer must leave both application and null bindings intact.
#[derive(Clone, Copy)]
pub(super) enum TransferBuffer {
    /// Pixel readback and mapping.
    Pack,
    /// Read completed feedback bytes.
    CopyRead,
    /// Allocate feedback buffers without indexing or vertex binding.
    CopyWrite,
    /// The generic binding is distinct from the object's indexed slots.
    Feedback,
}
impl TransferBuffer {
    /// Query the actual context so objects created externally also survive.
    pub(super) fn save(self, core: &Core) -> Result<impl FnOnce() + '_, String> {
        let (target, name) = match self {
            Self::Pack => (glow::PIXEL_PACK_BUFFER, glow::PIXEL_PACK_BUFFER_BINDING),
            Self::CopyRead => (glow::COPY_READ_BUFFER, glow::COPY_READ_BUFFER_BINDING),
            Self::CopyWrite => (glow::COPY_WRITE_BUFFER, glow::COPY_WRITE_BUFFER_BINDING),
            Self::Feedback => (glow::TRANSFORM_FEEDBACK_BUFFER, glow::TRANSFORM_FEEDBACK_BUFFER_BINDING),
        };
        #[cfg(not(target_arch = "wasm32"))]
        {
            let gl = core.dispatch();
            // SAFETY: the caller keeps this generation current through restoration.
            let value = unsafe { gl.get_parameter_buffer(name) };
            core.check_error("save transfer buffer binding")?;
            Ok(only_live(core, move || unsafe { gl.bind_buffer(target, value) }))
        }
        #[cfg(target_arch = "wasm32")]
        {
            let gl = core.webgl()?;
            let value = binding::<web_sys::WebGlBuffer>(&gl, name)?;
            core.check_error("save transfer buffer binding")?;
            Ok(only_live(core, move || gl.bind_buffer(target, value.as_ref())))
        }
    }
}

/// An inactive application feedback object owns its own indexed bindings.
pub(super) fn save_feedback(core: &Core) -> Result<impl FnOnce() + '_, String> {
    let buffer = TransferBuffer::Feedback.save(core)?;
    #[cfg(not(target_arch = "wasm32"))]
    {
        let gl = core.dispatch();
        // SAFETY: the same generation stays current through restoration.
        let object = unsafe { gl.get_parameter_transform_feedback(glow::TRANSFORM_FEEDBACK_BINDING) };
        core.check_error("save transform feedback object")?;
        Ok(only_live(core, move || {
            // SAFETY: the original object belongs to the current context.
            unsafe {
                gl.bind_transform_feedback(glow::TRANSFORM_FEEDBACK, object);
            }
            buffer();
        }))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let gl = core.webgl()?;
        let object = binding::<web_sys::WebGlTransformFeedback>(&gl, glow::TRANSFORM_FEEDBACK_BINDING)?;
        core.check_error("save transform feedback object")?;
        Ok(only_live(core, move || {
            gl.bind_transform_feedback(glow::TRANSFORM_FEEDBACK, object.as_ref());
            buffer();
        }))
    }
}

/// glow's WebGL name lookup requires an entry in its object table, which
/// neither null bindings nor objects created by the page have.
#[cfg(target_arch = "wasm32")]
fn binding<T: wasm_bindgen::JsCast>(gl: &web_sys::WebGl2RenderingContext, name: u32) -> Result<Option<T>, String> {
    use wasm_bindgen::JsCast;
    let value = gl.get_parameter(name).map_err(|_| "cannot read WebGL binding")?;
    if value.is_null() {
        Ok(None)
    } else {
        value.dyn_into::<T>().map(Some).map_err(|_| "unexpected WebGL binding type".into())
    }
}

/// Private multisample renderbuffers never replace a host-owned binding.
pub(super) fn save_renderbuffer(core: &Core) -> Result<impl FnOnce() + '_, String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let gl = core.dispatch();
        // SAFETY: The same context stays current throughout allocation.
        let value = unsafe { gl.get_parameter_renderbuffer(glow::RENDERBUFFER_BINDING) };
        core.check_error("save renderbuffer binding")?;
        Ok(only_live(core, move || unsafe { gl.bind_renderbuffer(glow::RENDERBUFFER, value) }))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let gl = core.webgl()?;
        let value = binding::<web_sys::WebGlRenderbuffer>(&gl, glow::RENDERBUFFER_BINDING)?;
        core.check_error("save renderbuffer binding")?;
        Ok(only_live(core, move || gl.bind_renderbuffer(glow::RENDERBUFFER, value.as_ref())))
    }
}
