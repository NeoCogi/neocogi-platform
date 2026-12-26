//! Fence ownership stays tied to the originating context generation.
use super::{Core, Image, FramebufferAllocation};
use crate::gpu::readback::PixelRead;

/// Preserve actual bindings, including the default framebuffer. Only the
/// issue step changes the read framebuffer. Mapping affects the PBO alone.
#[cfg(not(target_arch = "wasm32"))]
fn save_bindings(core: &Core, read_framebuffer: bool) -> Result<impl FnOnce() + '_, String> {
    let gl = core.dispatch();
    // SAFETY: both callers hold this context current through restoration.
    let (buffer, framebuffer) = unsafe {
        (
            gl.get_parameter_buffer(glow::PIXEL_PACK_BUFFER_BINDING),
            read_framebuffer.then(|| gl.get_parameter_framebuffer(glow::READ_FRAMEBUFFER_BINDING)),
        )
    };
    core.check_error("save pixel readback bindings")?;
    Ok(move || {
        // SAFETY: the original objects remain live on this same generation.
        unsafe {
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, buffer);
            if let Some(binding) = framebuffer {
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, binding);
            }
        }
    })
}

/// glow's WebGL name lookup requires an entry in its object table, which
/// neither null bindings nor objects created by the page have.
#[cfg(target_arch = "wasm32")]
fn save_bindings(core: &Core, read_framebuffer: bool) -> Result<impl FnOnce(), String> {
    use wasm_bindgen::JsCast;
    use web_sys::{WebGl2RenderingContext as Gl, WebGlBuffer, WebGlFramebuffer};
    fn binding<T: JsCast>(gl: &Gl, name: u32) -> Result<Option<T>, String> {
        let value = gl.get_parameter(name).map_err(|_| "cannot read WebGL binding")?;
        if value.is_null() {
            Ok(None)
        } else {
            value.dyn_into::<T>().map(Some).map_err(|_| "unexpected WebGL binding type".into())
        }
    }
    let gl = core.webgl()?;
    let buffer = binding::<WebGlBuffer>(&gl, Gl::PIXEL_PACK_BUFFER_BINDING)?;
    let framebuffer = read_framebuffer
        .then(|| binding::<WebGlFramebuffer>(&gl, Gl::READ_FRAMEBUFFER_BINDING))
        .transpose()?;
    core.check_error("save pixel readback bindings")?;
    Ok(move || {
        gl.bind_buffer(Gl::PIXEL_PACK_BUFFER, buffer.as_ref());
        if let Some(binding) = framebuffer {
            gl.bind_framebuffer(Gl::READ_FRAMEBUFFER, binding.as_ref());
        }
    })
}

/// ReadPixels writes to this private buffer before the fence signals.
struct Readback {
    /// The pack buffer belongs to this context generation.
    core: Rc<Core>,
    /// Only active bytes are written, in tight RGBA8 rows.
    pack: glow::Buffer,
    /// Checked native dimensions and result layout.
    read: PixelRead,
}
impl Drop for Readback {
    fn drop(&mut self) {
        if self.core.for_drop() {
            // SAFETY: this generation owns the name. GL retains outstanding references.
            unsafe { self.core.dispatch().delete_buffer(self.pack) };
        }
    }
}
impl Readback {
    /// GLES needs a read-only mapping. A corrupt unmap invalidates even bytes
    /// that were already copied, so the caller must reject the entire result.
    #[cfg(not(target_arch = "wasm32"))]
    fn copy(&self, bytes: &mut [u8]) -> Result<(), String> {
        // SAFETY: the owning context and this pack buffer are bound. The
        // signalled fence covers all initialized bytes in the mapped range.
        unsafe {
            let ptr = self
                .core
                .dispatch()
                .map_buffer_range(glow::PIXEL_PACK_BUFFER, 0, self.read.packed_len() as i32, glow::MAP_READ_BIT);
            if ptr.is_null() {
                return Err("could not map pixel buffer".into());
            }
            let src = std::slice::from_raw_parts(ptr, self.read.packed_len());
            let result = self.read.pack(src, self.read.row, bytes);
            if (self.core.unmap_buffer)(glow::PIXEL_PACK_BUFFER) == 0 {
                return Err("GL pixel buffer contents invalidated".into());
            }
            result
        }
    }
    /// Browser contexts expose a checked copy instead of mapped pointers.
    #[cfg(target_arch = "wasm32")]
    fn copy(&self, bytes: &mut [u8]) -> Result<(), String> {
        let mut src = crate::gpu::resource::zeroed(self.read.packed_len()).map_err(|_| "pixel readback allocation failed")?;
        // SAFETY: the bound pack buffer contains exactly this many copied bytes.
        unsafe { self.core.dispatch().get_buffer_sub_data(glow::PIXEL_PACK_BUFFER, 0, &mut src) };
        self.read.pack(&src, self.read.row, bytes)
    }
}
use crate::gpu::native::Fence;
use glow::HasContext;
use std::rc::Rc;

/// An independent GL sync object covering all earlier commands on this context.
pub(crate) struct CompletionFence {
    /// Retains the exact dispatch table and context.
    core: Rc<Core>,
    /// Never exposed to clients or shared with frame retirement.
    sync: glow::Fence,
    /// Optional staging retained until host observation.
    pixels: Option<Readback>,
}
impl CompletionFence {
    /// The offscreen texture's row zero is the logical top. Attach it to
    /// a temporary read FBO and preserve the caller's complete pack state.
    pub(crate) fn read_pixels(core: Rc<Core>, image: &Image, read: PixelRead) -> Result<Self, String> {
        core.current()?;
        let gl = core.dispatch();
        let rect = read.rect;
        let names = [glow::PACK_ALIGNMENT, glow::PACK_ROW_LENGTH, glow::PACK_SKIP_ROWS, glow::PACK_SKIP_PIXELS];
        // SAFETY: the source belongs to this current context. RAII owns all
        // names before mutation. Restore bindings before propagating errors.
        let pixels = unsafe {
            let fbo = FramebufferAllocation {
                core: core.clone(),
                raw: gl.create_framebuffer()?,
                _image: image.allocation.clone(),
            };
            let pixels = Readback {
                core: core.clone(),
                pack: gl.create_buffer()?,
                read,
            };
            let restore = save_bindings(&core, true)?;
            let saved = names.map(|name| gl.get_parameter_i32(name));
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(fbo.raw));
            gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(image.raw), 0);
            gl.read_buffer(glow::COLOR_ATTACHMENT0);
            let complete = gl.check_framebuffer_status(glow::READ_FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE;
            if complete {
                gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(pixels.pack));
                gl.buffer_data_size(glow::PIXEL_PACK_BUFFER, read.packed_len() as i32, glow::STREAM_READ);
                for (name, value) in names.into_iter().zip([1, 0, 0, 0]) {
                    gl.pixel_store_i32(name, value);
                }
                gl.read_pixels(
                    rect.x,
                    rect.y,
                    rect.width,
                    rect.height,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelPackData::BufferOffset(0),
                );
                for (name, value) in names.into_iter().zip(saved) {
                    gl.pixel_store_i32(name, value);
                }
            }
            restore();
            core.check_error("copy pixels to pack buffer")?;
            if !complete {
                return Err("incomplete pixel read framebuffer".into());
            }
            pixels
        };
        let mut fence = Self::insert(core)?;
        fence.pixels = Some(pixels);
        Ok(fence)
    }
    /// Flush even if the application will issue no more draws before polling.
    pub(crate) fn insert(core: Rc<Core>) -> Result<Self, String> {
        core.current()?;
        // SAFETY: commands target the selected, live owner. A successful sync
        // immediately has a destructor even if flush reports an error.
        unsafe {
            let sync = core.dispatch().fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0)?;
            let fence = Self { core, sync, pixels: None };
            fence.core.dispatch().flush();
            fence.core.check_error("insert completion fence")?;
            Ok(fence)
        }
    }
}
impl Fence for CompletionFence {
    fn resolve_pixels(&mut self, bytes: &mut [u8]) -> Result<(), String> {
        let pixels = self.pixels.as_ref().ok_or("missing GL pixel transfer")?;
        self.core.current()?;
        let gl = self.core.dispatch();
        // SAFETY: temporarily select the now-signalled private buffer on
        // the owning context. Restore even after map or unmap failure.
        unsafe {
            let restore = save_bindings(&self.core, false)?;
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(pixels.pack));
            let result = pixels.copy(bytes);
            restore();
            self.core.check_error("read pixel pack buffer")?;
            result
        }
    }
    fn wait(&mut self, mut timeout_ns: u64) -> Result<bool, String> {
        self.core.current()?;
        loop {
            // glow exposes a signed 32-bit timeout. Split large waits, never truncate or wrap.
            let chunk = timeout_ns.min(i32::MAX as u64) as i32;
            // SAFETY: the selected context owns this live sync. WebGL reaches here only with zero.
            let status = unsafe { self.core.dispatch().client_wait_sync(self.sync, 0, chunk) };
            self.core.check_error("wait for completion fence")?;
            match status {
                glow::ALREADY_SIGNALED | glow::CONDITION_SATISFIED => return Ok(true),
                glow::TIMEOUT_EXPIRED if timeout_ns > chunk as u64 => timeout_ns -= chunk as u64,
                glow::TIMEOUT_EXPIRED => return Ok(false),
                _ => return Err("GL completion wait failed".into()),
            }
        }
    }
    fn wait_gpu(&self) -> Result<(), String> {
        self.core.current()?;
        // SAFETY: same live context and the only timeout permitted for a server wait.
        unsafe { self.core.dispatch().wait_sync(self.sync, 0, glow::TIMEOUT_IGNORED) };
        self.core.check_error("server wait for completion fence")
    }
}
impl Drop for CompletionFence {
    fn drop(&mut self) {
        if self.core.for_drop() {
            // SAFETY: the owning context is current. GL retains outstanding server references.
            unsafe { self.core.dispatch().delete_sync(self.sync) };
        }
    }
}
