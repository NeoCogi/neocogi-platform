//! Fence ownership stays tied to the originating context generation.
use crate::gpu::native::IssueState;
use super::{Core, Image, FramebufferAllocation};
use crate::gpu::readback::PixelRead;

use super::bindings;

/// Each private pack store holds one exact interval or one pixel rectangle.
#[derive(Clone, Copy)]
enum Payload {
    /// Raw, unpadded bytes.
    Linear(usize),
    /// A potentially wider native color encoding.
    Pixels(PixelRead),
}
impl Payload {
    /// Bytes actually written by the GPU, excluding user pitch gaps.
    fn gl_len(self) -> usize {
        match self {
            Self::Linear(len) => len,
            Self::Pixels(read) => read.gl_len(),
        }
    }

    /// Publish only a complete snapshot after the corresponding fence.
    fn pack_gl(self, src: &[u8], dst: &mut [u8]) -> Result<(), String> {
        match self {
            Self::Pixels(read) => read.pack_gl(src, dst),
            Self::Linear(len) if len == src.len() && len == dst.len() => {
                dst.copy_from_slice(src);
                Ok(())
            }
            Self::Linear(_) => Err("invalid GL buffer staging".into()),
        }
    }
}

/// ReadPixels or CopyBufferSubData fills this private store before the fence signals.
struct Readback {
    /// The pack buffer belongs to this context generation.
    core: Rc<Core>,
    /// Only active bytes are written, with pixel rows tightly packed.
    pack: glow::Buffer,
    /// Checked native dimensions and result layout.
    read: Payload,
}
impl Drop for Readback {
    fn drop(&mut self) {
        if self.core.for_drop() {
            // SAFETY: this generation owns the name. GL retains outstanding references.
            unsafe { self.core.dispatch().delete_buffer(self.pack) };
        }
    }
}
impl PixelRead {
    /// ES guarantees RGBA for normalized storage and RGBA_INTEGER for
    /// integer storage, even if the actual image has only one channel.
    fn gl_encoding(self) -> (u32, u32, usize) {
        use crate::gpu::abi::GpuTextureClass;
        match self.format.info().expect("checked color encoding").class {
            GpuTextureClass::Sint => (glow::RGBA_INTEGER, glow::INT, 16),
            GpuTextureClass::Uint => (glow::RGBA_INTEGER, glow::UNSIGNED_INT, 16),
            _ => (glow::RGBA, glow::UNSIGNED_BYTE, 4),
        }
    }

    /// PixelRead checked the expanded pixel pack buffer size.
    fn gl_len(self) -> usize {
        self.rect.width as usize * self.rect.height as usize * self.gl_encoding().2
    }

    /// A browser copies the PBO into a second allocation before packing.
    /// The two allocations overlap while converting the active rows.
    pub(crate) fn staging_bytes(self) -> Result<usize, neocogi_com_sdk::NcStatus> {
        self.gl_len()
            .checked_mul(if cfg!(target_arch = "wasm32") { 2 } else { 1 })
            .ok_or(neocogi_com_sdk::NC_E_OUT_OF_RANGE)
    }

    /// Extract the requested components in little-endian host storage.
    /// Additional GL lanes and application pitch padding never overlap.
    fn pack_gl(self, src: &[u8], dst: &mut [u8]) -> Result<(), String> {
        use crate::gpu::abi::{GpuTextureFormat as F, PixelSlice, encode_pixels};
        if matches!(self.format, F::Rgba8Unorm | F::Rgba8Srgb) {
            return self.pack(src, self.row, dst);
        }
        if src.len() != self.gl_len() || dst.len() != self.len {
            return Err("invalid GL pixel staging".into());
        }
        let (_, element, stride) = self.gl_encoding();
        let info = self.format.info().map_err(|_| "invalid color encoding")?;
        let n = info.components as usize;
        for (row, data) in src.chunks_exact(stride * self.rect.width as usize).enumerate() {
            let out = self.active_row(dst, row);
            for (raw, pixel) in data.chunks_exact(stride).zip(out.chunks_exact_mut(info.bytes as usize)) {
                let converted = if element == glow::UNSIGNED_BYTE {
                    encode_pixels(PixelSlice::U8(&raw[..n]), self.format, pixel)
                } else {
                    let words: [u32; 4] = std::array::from_fn(|i| u32::from_ne_bytes(raw[i * 4..i * 4 + 4].try_into().expect("complete word")));
                    if element == glow::UNSIGNED_INT {
                        encode_pixels(PixelSlice::U32(&words[..n]), self.format, pixel)
                    } else {
                        encode_pixels(PixelSlice::I32(&words.map(|v| v as i32)[..n]), self.format, pixel)
                    }
                };
                converted.map_err(|_| "invalid GL pixel result")?;
            }
        }
        Ok(())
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
                .map_buffer_range(glow::PIXEL_PACK_BUFFER, 0, self.read.gl_len() as i32, glow::MAP_READ_BIT);
            if ptr.is_null() {
                return Err("could not map pixel buffer".into());
            }
            let src = std::slice::from_raw_parts(ptr, self.read.gl_len());
            let result = self.read.pack_gl(src, bytes);
            if (self.core.unmap_buffer)(glow::PIXEL_PACK_BUFFER) == 0 {
                return Err("GL pixel buffer contents invalidated".into());
            }
            result
        }
    }
    /// Browser contexts expose a checked copy instead of mapped pointers.
    #[cfg(target_arch = "wasm32")]
    fn copy(&self, bytes: &mut [u8]) -> Result<(), String> {
        if let Payload::Linear(len) = self.read {
            if len != bytes.len() {
                return Err("invalid GL buffer staging".into());
            }
            // SAFETY: the signalled buffer covers this exact result. The
            // enclosing binding guard checks GL errors before publication.
            unsafe { self.core.dispatch().get_buffer_sub_data(glow::PIXEL_PACK_BUFFER, 0, bytes) };
            return Ok(());
        }
        let mut src = crate::gpu::resource::zeroed(self.read.gl_len()).map_err(|_| "pixel readback allocation failed")?;
        // SAFETY: the bound pack buffer contains exactly this many copied bytes.
        unsafe { self.core.dispatch().get_buffer_sub_data(glow::PIXEL_PACK_BUFFER, 0, &mut src) };
        self.read.pack_gl(&src, bytes)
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
    /// Copy a checked span into an independent staging store. Restore foreign
    /// buffer bindings before inserting the marker, even on a failed bind.
    pub(super) fn read_linear(core: Rc<Core>, source: glow::Buffer, offset: usize, len: usize, state: &mut IssueState) -> Result<Self, String> {
        if offset.checked_add(len).is_none_or(|end| end > i32::MAX as usize) {
            return Err("GL read extent overflow".into());
        }
        let staging = Self::allocate(&core, Payload::Linear(len))?;
        let read = bindings::TransferBuffer::CopyRead.save(&core)?;
        let write = bindings::TransferBuffer::CopyWrite.save(&core)?;
        let gl = core.dispatch();
        // SAFETY: the checked source and private destination are distinct
        // non-index stores. Allocation validated the signed byte count.
        unsafe {
            gl.bind_buffer(glow::COPY_READ_BUFFER, Some(source));
            gl.bind_buffer(glow::COPY_WRITE_BUFFER, Some(staging.pack));
            let result = core.check_error("bind linear readback").map(|()| {
                state.begin();
                for (from, to, count) in crate::gpu::backends::copy_spans(offset, 0, len) {
                    gl.copy_buffer_sub_data(glow::COPY_READ_BUFFER, glow::COPY_WRITE_BUFFER, from as i32, to as i32, count as i32);
                }
            });
            write();
            read();
            result?;
        }
        core.check_error("stage linear readback")?;
        let mut fence = Self::insert(core, state)?;
        fence.pixels = Some(staging);
        Ok(fence)
    }

    /// The offscreen texture's row zero is the logical top. Attach it to
    /// a temporary read FBO and preserve the caller's complete pack state.
    pub(crate) fn read_pixels(core: Rc<Core>, image: &Image, read: PixelRead, state: &mut IssueState) -> Result<Self, String> {
        let pixels = Self::allocate(&core, Payload::Pixels(read))?;
        Self::copy_pixels(core, Some(image), pixels, state)
    }

    /// Reserve the PBO and check the default read framebuffer before drawing.
    /// The returned operation only issues the copy and its completion proof.
    pub(crate) fn prepare_window(core: Rc<Core>, read: PixelRead) -> Result<impl FnOnce() -> Result<Self, String>, String> {
        let pixels = Self::allocate(&core, Payload::Pixels(read))?;
        let restore = bindings::Framebuffer::Read.save(&core)?;
        // SAFETY: this context owns the default read framebuffer. Preserve
        // the previous binding even when its completeness check fails.
        let status = unsafe {
            let gl = core.dispatch();
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
            let status = gl.check_framebuffer_status(glow::READ_FRAMEBUFFER);
            restore();
            status
        };
        core.check_error("check default read framebuffer")?;
        if status != glow::FRAMEBUFFER_COMPLETE {
            return Err("incomplete window framebuffer".into());
        }
        Ok(move || Self::copy_pixels(core, None, pixels, &mut IssueState::default()))
    }

    /// Reserve all pack storage, restoring client state even after GL errors.
    fn allocate(core: &Rc<Core>, read: Payload) -> Result<Readback, String> {
        core.current()?;
        let gl = core.dispatch();
        let len = i32::try_from(read.gl_len()).map_err(|_| "GL staging size overflow")?;
        let restore = bindings::TransferBuffer::Pack.save(core)?;
        // SAFETY: tightly packed bytes are bounded by the host result limit.
        // Ownership begins before any fallible storage operation.
        let pixels = unsafe {
            let pixels = Readback {
                core: core.clone(),
                pack: gl.create_buffer()?,
                read,
            };
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(pixels.pack));
            let result = core.check_error("bind capture storage").map(|()| {
                gl.buffer_data_size(glow::PIXEL_PACK_BUFFER, len, glow::STREAM_READ);
            });
            restore();
            result?;
            pixels
        };
        core.check_error("reserve capture storage")?;
        Ok(pixels)
    }

    /// Select either a private FBO or the back buffer for one asynchronous copy.
    fn copy_pixels(core: Rc<Core>, image: Option<&Image>, pixels: Readback, state: &mut IssueState) -> Result<Self, String> {
        core.current()?;
        let gl = core.dispatch();
        let Payload::Pixels(read) = pixels.read else { unreachable!("image recording requires pixels") };
        let rect = read.rect;
        let names = [glow::PACK_ALIGNMENT, glow::PACK_ROW_LENGTH, glow::PACK_SKIP_ROWS, glow::PACK_SKIP_PIXELS];
        // SAFETY: the source belongs to this current context. RAII owns all
        // names before mutation. Restore bindings before propagating errors.
        unsafe {
            let fbo = match image {
                Some(image) => Some((
                    image,
                    FramebufferAllocation {
                        core: core.clone(),
                        raw: gl.create_framebuffer()?,
                        multisample: None,
                    },
                )),
                None => None,
            };
            let restore_read = bindings::Framebuffer::Read.save(&core)?;
            let restore = bindings::TransferBuffer::Pack.save(&core)?;
            let saved = names.map(|name| gl.get_parameter_i32(name));
            let previous = if let Some((image, fbo)) = &fbo {
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(fbo.raw));
                gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(image.raw), 0);
                gl.read_buffer(glow::COLOR_ATTACHMENT0);
                None
            } else {
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
                let previous = gl.get_parameter_i32(glow::READ_BUFFER) as u32;
                gl.read_buffer(glow::BACK);
                Some(previous)
            };
            let complete = image.is_none() || gl.check_framebuffer_status(glow::READ_FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE;
            if complete {
                gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(pixels.pack));
                for (name, value) in names.into_iter().zip([1, 0, 0, 0]) {
                    gl.pixel_store_i32(name, value);
                }
                let (channels, element, _) = read.gl_encoding();
                state.begin();
                gl.read_pixels(rect.x, rect.y, rect.width, rect.height, channels, element, glow::PixelPackData::BufferOffset(0));
                for (name, value) in names.into_iter().zip(saved) {
                    gl.pixel_store_i32(name, value);
                }
            }
            restore();
            if let Some(previous) = previous {
                gl.read_buffer(previous);
            }
            restore_read();
            core.check_error("copy pixels to pack buffer")?;
            if !complete {
                return Err("incomplete pixel read framebuffer".into());
            }
        }
        let mut fence = Self::insert(core, state)?;
        fence.pixels = Some(pixels);
        Ok(fence)
    }
    /// Flush even if the application will issue no more draws before polling.
    pub(crate) fn insert(core: Rc<Core>, state: &mut IssueState) -> Result<Self, String> {
        core.current()?;
        // SAFETY: commands target the selected, live owner. A successful sync
        // immediately has a destructor even if flush reports an error.
        unsafe {
            state.begin();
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
            let restore = bindings::TransferBuffer::Pack.save(&self.core)?;
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(pixels.pack));
            let result = self.core.check_error("bind readback").and_then(|()| pixels.copy(bytes));
            let cleanup = self.core.ensure_live().and_then(|()| {
                restore();
                self.core.check_error("read pixel pack buffer")
            });
            result.and(cleanup)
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
