//! Transfer binding snapshots. Preserve both default and external objects.
//! The caller keeps this generation current through the returned restoration.
use super::Core;
#[cfg(not(target_arch = "wasm32"))]
use glow::HasContext;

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
            Ok(move || unsafe { gl.bind_framebuffer(target, value) })
        }
        #[cfg(target_arch = "wasm32")]
        {
            let gl = core.webgl()?;
            let value = binding::<web_sys::WebGlFramebuffer>(&gl, name)?;
            core.check_error("save framebuffer binding")?;
            Ok(move || gl.bind_framebuffer(target, value.as_ref()))
        }
    }
}

/// A private pack buffer is bound both at issue and at result resolution.
pub(super) fn save_pack(core: &Core) -> Result<impl FnOnce() + '_, String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let gl = core.dispatch();
        // SAFETY: the same generation stays current and owns this name.
        let value = unsafe { gl.get_parameter_buffer(glow::PIXEL_PACK_BUFFER_BINDING) };
        core.check_error("save pack binding")?;
        Ok(move || unsafe { gl.bind_buffer(glow::PIXEL_PACK_BUFFER, value) })
    }
    #[cfg(target_arch = "wasm32")]
    {
        let gl = core.webgl()?;
        let value = binding::<web_sys::WebGlBuffer>(&gl, glow::PIXEL_PACK_BUFFER_BINDING)?;
        core.check_error("save pack binding")?;
        Ok(move || gl.bind_buffer(glow::PIXEL_PACK_BUFFER, value.as_ref()))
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
        Ok(move || unsafe { gl.bind_renderbuffer(glow::RENDERBUFFER, value) })
    }
    #[cfg(target_arch = "wasm32")]
    {
        let gl = core.webgl()?;
        let value = binding::<web_sys::WebGlRenderbuffer>(&gl, glow::RENDERBUFFER_BINDING)?;
        core.check_error("save renderbuffer binding")?;
        Ok(move || gl.bind_renderbuffer(glow::RENDERBUFFER, value.as_ref()))
    }
}
