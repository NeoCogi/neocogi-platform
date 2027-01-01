//! Transfer binding snapshots. Preserve both default and external objects.
//! The caller keeps this generation current through the returned restoration.
use super::Core;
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
    /// CPU image upload, independent of the reader's pack buffer.
    Unpack,
    /// Generic vertex store, independent of any vertex attribute.
    Array,
    /// The element binding of the current vertex array.
    Element,
    /// Generic uniform binding, independent of indexed slots.
    Uniform,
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
            Self::Unpack => (glow::PIXEL_UNPACK_BUFFER, glow::PIXEL_UNPACK_BUFFER_BINDING),
            Self::Array => (glow::ARRAY_BUFFER, glow::ARRAY_BUFFER_BINDING),
            Self::Element => (glow::ELEMENT_ARRAY_BUFFER, glow::ELEMENT_ARRAY_BUFFER_BINDING),
            Self::Uniform => (glow::UNIFORM_BUFFER, glow::UNIFORM_BUFFER_BINDING),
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

/// Upload in the current unit and restore its binding. No active texture
/// switch is required, even for a browser texture created by the page.
pub(super) fn save_texture(core: &Core, target: u32) -> Result<impl FnOnce() + '_, String> {
    let name = match target {
        glow::TEXTURE_2D => glow::TEXTURE_BINDING_2D,
        glow::TEXTURE_CUBE_MAP => glow::TEXTURE_BINDING_CUBE_MAP,
        glow::TEXTURE_3D => glow::TEXTURE_BINDING_3D,
        glow::TEXTURE_2D_ARRAY => glow::TEXTURE_BINDING_2D_ARRAY,
        _ => return Err("invalid texture storage target".into()),
    };
    #[cfg(not(target_arch = "wasm32"))]
    {
        let gl = core.dispatch();
        // SAFETY: the same selected generation and active unit span the operation.
        let value = unsafe { gl.get_parameter_texture(name) };
        core.check_error("save texture binding")?;
        Ok(only_live(core, move || unsafe { gl.bind_texture(target, value) }))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let gl = core.webgl()?;
        // Chromium can still report a deleted array texture after a completed
        // submission releases it. Rebinding that object is INVALID_OPERATION.
        let value = binding::<web_sys::WebGlTexture>(&gl, name)?.filter(|texture| gl.is_texture(Some(texture)));
        core.check_error("save texture binding")?;
        Ok(only_live(core, move || gl.bind_texture(target, value.as_ref())))
    }
}

/// Preserve host state when a newly linked sampler table precedes a rejection.
pub(super) fn save_program(core: &Core) -> Result<impl FnOnce() + '_, String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let gl = core.dispatch();
        // SAFETY: the same selected generation spans setup and restoration.
        let value = unsafe { gl.get_parameter_program(glow::CURRENT_PROGRAM) };
        core.check_error("save current program")?;
        Ok(only_live(core, move || unsafe { gl.use_program(value) }))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let gl = core.webgl()?;
        let value = binding::<web_sys::WebGlProgram>(&gl, glow::CURRENT_PROGRAM)?;
        core.check_error("save current program")?;
        Ok(only_live(core, move || gl.use_program(value.as_ref())))
    }
}

/// Capture all unpack parameters modified by prepare_upload. WebGL boolean
/// parameters have their own getter and must survive even a failed write.
pub(super) fn save_unpack(core: &Core) -> Result<impl FnOnce() + '_, String> {
    let buffer = TransferBuffer::Unpack.save(core)?;
    let gl = core.dispatch();
    let parameters = [
        glow::UNPACK_ALIGNMENT,
        glow::UNPACK_ROW_LENGTH,
        glow::UNPACK_IMAGE_HEIGHT,
        glow::UNPACK_SKIP_PIXELS,
        glow::UNPACK_SKIP_ROWS,
        glow::UNPACK_SKIP_IMAGES,
        #[cfg(target_arch = "wasm32")]
        0x9243, // UNPACK_COLORSPACE_CONVERSION_WEBGL
    ];
    // SAFETY: pixel store names above belong to this API and current context.
    let values = parameters.map(|name| unsafe { gl.get_parameter_i32(name) });
    #[cfg(target_arch = "wasm32")]
    let flags = [0x9240, 0x9241].map(|name| (name, unsafe { gl.get_parameter_bool(name) }));
    core.check_error("save pixel unpack state")?;
    Ok(only_live(core, move || {
        // SAFETY: restore values from this same selected generation.
        unsafe {
            for (name, value) in parameters.into_iter().zip(values) {
                gl.pixel_store_i32(name, value);
            }
            #[cfg(target_arch = "wasm32")]
            for (name, value) in flags {
                gl.pixel_store_i32(name, i32::from(value));
            }
        }
        buffer();
    }))
}
