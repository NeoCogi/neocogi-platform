//! Exact copies between public buffers and single-level RGBA8 images.
//! Save actual application state, including WebGL objects unknown to glow.
use super::*;
use super::super::{CompletionFence, FramebufferAllocation, GLRenderer, bindings};
use crate::gpu::endpoint::{CopyStorage, DirectCopy, ImageArea};
use bindings::TransferBuffer;

/// Prepare both resources before saving GL state. Texture allocation can
/// reselect the context through its provider.
enum Destination {
    /// Complete public buffer and any private std140 tail.
    Buffer(Rc<Buffer>, usize, usize),
    /// Private same-size RGBA8 texture.
    Image(Rc<Image>),
}

impl GLRenderer {
    /// Browser-only CPU conversions must complete in this JavaScript turn.
    /// The source has already been issued, so no upload or retry is possible.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn extract_buffer(&self, source: &BufferVersion, offset: usize, dst: &mut [u8]) -> Result<(), String> {
        let core = &self.generic.core;
        core.current()?;
        let (Some(native), false) = source.plan_native()? else { return Err("buffer is not resident".into()) };
        let restore = TransferBuffer::CopyRead.save(core)?;
        let gl = core.dispatch();
        // SAFETY: the validated interval fits this exact non-index store.
        unsafe {
            gl.bind_buffer(glow::COPY_READ_BUFFER, Some(native.raw));
            let result = core.check_error("bind conversion source").map(|()| {
                gl.get_buffer_sub_data(glow::COPY_READ_BUFFER, offset as i32, dst);
            });
            restore();
            result?;
        }
        core.check_error("extract conversion source")
    }

    /// Count a lazy source upload and its ordered snapshot as one issue attempt.
    pub(crate) fn read_linear(&mut self, source: &BufferVersion, offset: usize, len: usize) -> Result<CompletionFence, String> {
        self.generic.standalone_upload(|executor| {
            let source = source.native(&mut Preparation { executor })?;
            CompletionFence::read_linear(executor.core.clone(), source.raw, offset, len, &mut executor.upload_state)
        })
    }

    /// The submission pins both native slots. GL retains command references
    /// to the temporary read framebuffer after its name is released.
    pub(crate) fn direct_copy(&mut self, copy: DirectCopy<'_, Backend>) -> Result<CompletionFence, String> {
        self.generic.standalone_upload(|executor| executor.copy(copy))?;
        CompletionFence::insert(self.generic.core.clone(), &mut self.generic.upload_state)
    }
}

impl Executor {
    /// Copy between distinct non-index stores. No call can observe a
    /// temporary binding. A private uniform tail contains explicit zeros.
    pub(super) fn copy_span(&mut self, src: &Buffer, dst: &Buffer, offset: usize, target: usize, len: usize, padding: usize) -> Result<(), String> {
        let core = self.core.clone();
        core.current()?;
        let gl = core.dispatch();
        let read = TransferBuffer::CopyRead.save(&core)?;
        let write = TransferBuffer::CopyWrite.save(&core)?;
        // SAFETY: both spans fit pre-validated signed GL allocation sizes.
        // Padding is at most 15 bytes and belongs to the destination.
        unsafe {
            gl.bind_buffer(glow::COPY_READ_BUFFER, Some(src.raw));
            gl.bind_buffer(glow::COPY_WRITE_BUFFER, Some(dst.raw));
            let result = core.check_error("bind buffer copy").map(|()| {
                self.upload_state.begin();
                for (from, to, count) in crate::gpu::backends::copy_spans(offset, target, len) {
                    gl.copy_buffer_sub_data(glow::COPY_READ_BUFFER, glow::COPY_WRITE_BUFFER, from as i32, to as i32, count as i32);
                }
                if padding != 0 {
                    gl.buffer_sub_data_u8_slice(glow::COPY_WRITE_BUFFER, (target + len) as i32, &[0; 15][..padding]);
                }
            });
            write();
            read();
            result?;
        }
        core.check_error("copy and restore buffer bindings")
    }

    /// Allocate empty storage only on the new, private candidate.
    fn copy_buffer(&mut self, output: &BufferVersion) -> Result<Rc<Buffer>, String> {
        let (target, hint, size) = buffer_layout(output)?;
        output.native.realize(|| self.allocate_buffer(None, target, hint, size))
    }

    /// The source is frozen, so a lazy upload and the actual copy share
    /// one issue observation. Never retry a failure after either write.
    fn copy(&mut self, copy: DirectCopy<'_, Backend>) -> Result<(), String> {
        use CopyStorage::{Buffer, Image};
        let core = self.core.clone();
        let gl = core.dispatch();
        let offset = i32::try_from(copy.offset).map_err(|_| "GL copy offset overflow")?;

        match (copy.src, copy.dst) {
            (Buffer(input), Buffer(output)) => {
                let src = input.native(&mut Preparation { executor: self })?;
                let dst = self.copy_buffer(output)?;
                let end = copy.target + copy.len;
                let size = output.byte_len();
                let padding = buffer_layout(output)?.2 as usize - size;
                if let Some(old) = copy.previous {
                    let previous = old.native(&mut Preparation { executor: self })?;
                    if copy.target != 0 {
                        self.copy_span(&previous, &dst, 0, 0, copy.target, 0)?;
                    }
                    if end < size {
                        self.copy_span(&previous, &dst, end, end, size - end, padding)?;
                    }
                }
                self.copy_span(&src, &dst, copy.offset, copy.target, copy.len, if end == size { padding } else { 0 })?;
            }
            (Buffer(input), Image(output)) => {
                let src = input.native(&mut Preparation { executor: self })?;
                let dst = output.native.realize(|| self.color_image(output.desc.size(), output.desc.format))?;
                self.preserve_image(copy.previous_image, &dst)?;
                let area = copy.area.expect("validated image rectangle");
                let texture = bindings::save_texture(&core, glow::TEXTURE_2D)?;
                let unpack = bindings::save_unpack(&core)?;
                // SAFETY: the checked rectangle fits the frozen PBO span.
                // Disable browser conversion and all caller pixel addressing.
                unsafe {
                    GLRenderer::prepare_upload(gl);
                    gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, (area.pitch / 4) as i32);
                    gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, Some(src.raw));
                    gl.bind_texture(glow::TEXTURE_2D, Some(dst.raw));
                    let result = core.check_error("bind unpack copy").map(|()| {
                        self.upload_state.begin();
                        gl.tex_sub_image_2d(
                            glow::TEXTURE_2D,
                            0,
                            area.dst[0] as i32,
                            area.dst[1] as i32,
                            area.size.width,
                            area.size.height,
                            glow::RGBA,
                            glow::UNSIGNED_BYTE,
                            glow::PixelUnpackData::BufferOffset(offset as u32),
                        );
                    });
                    unpack();
                    texture();
                    result?;
                }
            }
            (Image(input), output) => {
                let src = input.native(&mut Preparation { executor: self })?;
                let output = match output {
                    Buffer(buffer) => {
                        let dst = self.copy_buffer(buffer)?;
                        let len = buffer.byte_len();
                        let padding = buffer_layout(buffer)?.2 as usize - len;
                        if let Some(old) = copy.previous {
                            let old = old.native(&mut Preparation { executor: self })?;
                            self.copy_span(&old, &dst, 0, 0, len, padding)?;
                        }
                        Destination::Buffer(dst, len, padding)
                    }
                    Image(image) => {
                        let dst = image.native.realize(|| self.color_image(image.desc.size(), image.desc.format))?;
                        self.preserve_image(copy.previous_image, &dst)?;
                        Destination::Image(dst)
                    }
                };
                self.copy_from(&src, output, copy.area.expect("validated image rectangle"), copy.target as u32)?;
            }
        }
        core.check_error("copy and restore transfer bindings")
    }

    /// Copy the old level only when the patch leaves some texels untouched.
    fn preserve_image(&mut self, old: Option<&TextureVersion>, dst: &Rc<Image>) -> Result<(), String> {
        if let Some(old) = old {
            let src = old.native(&mut Preparation { executor: self })?;
            let area = ImageArea { src: [0, 0], dst: [0, 0], size: src.size, pitch: old.desc.width * 4 };
            self.copy_from(&src, Destination::Image(dst.clone()), area, 0)?;
        }
        Ok(())
    }

    /// Select only the private read FBO for this one rectangle.
    fn copy_from(&mut self, src: &Image, output: Destination, area: ImageArea, target: u32) -> Result<(), String> {
        let core = self.core.clone();
        let gl = core.dispatch();
        // SAFETY: the selected context owns the framebuffer and the
        // immutable, renderable color level. Only the private FBO's
        // read buffer changes. Restore the caller on every return.
        let fbo = FramebufferAllocation {
            core: core.clone(),
            raw: unsafe { gl.create_framebuffer()? },
            multisample: None,
        };
        let read = bindings::Framebuffer::Read.save(&core)?;
        let result = (|| {
            unsafe {
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(fbo.raw));
                core.check_error("bind image copy framebuffer")?;
                gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(src.raw), 0);
                gl.read_buffer(glow::COLOR_ATTACHMENT0);
                core.check_error("attach copy source")?;
                if gl.check_framebuffer_status(glow::READ_FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                    return Err("incomplete image copy framebuffer".into());
                }
            }
            self.copy_pixels(output, area, target)?;
            core.check_error("copy framebuffer pixels")
        })();
        read();
        drop(fbo);
        result?;
        core.ensure_live()?;
        core.check_error("restore transfer framebuffer")
    }

    /// Copy the current private read framebuffer without changing orientation.
    fn copy_pixels(&mut self, output: Destination, area: ImageArea, target: u32) -> Result<(), String> {
        let size = area.size;
        let [x, y] = area.src.map(|v| v as i32);
        let core = self.core.clone();
        let gl = core.dispatch();
        match output {
            Destination::Buffer(dst, len, padding) => {
                let pack = TransferBuffer::Pack.save(&core)?;
                let names = [glow::PACK_ALIGNMENT, glow::PACK_ROW_LENGTH, glow::PACK_SKIP_ROWS, glow::PACK_SKIP_PIXELS];
                // SAFETY: restoring these fields on the same generation is
                // mandatory even when the candidate binding was rejected.
                unsafe {
                    let saved = names.map(|name| gl.get_parameter_i32(name));
                    core.check_error("save pixel pack state")?;
                    gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(dst.raw));
                    for (name, value) in names.into_iter().zip([1, (area.pitch / 4) as i32, 0, 0]) {
                        gl.pixel_store_i32(name, value);
                    }
                    let result = core.check_error("bind pack copy").map(|()| {
                        self.upload_state.begin();
                        gl.read_pixels(
                            x,
                            y,
                            size.width,
                            size.height,
                            glow::RGBA,
                            glow::UNSIGNED_BYTE,
                            glow::PixelPackData::BufferOffset(target),
                        );
                        if padding != 0 {
                            gl.buffer_sub_data_u8_slice(glow::PIXEL_PACK_BUFFER, len as i32, &[0; 15][..padding]);
                        }
                    });
                    if core.ensure_live().is_ok() {
                        for (name, value) in names.into_iter().zip(saved) {
                            gl.pixel_store_i32(name, value);
                        }
                    }
                    pack();
                    result
                }
            }
            Destination::Image(dst) => {
                let restore = bindings::save_texture(&core, glow::TEXTURE_2D)?;
                // SAFETY: distinct same-format color levels of identical extent.
                unsafe {
                    gl.bind_texture(glow::TEXTURE_2D, Some(dst.raw));
                    let result = core.check_error("bind image copy destination").map(|()| {
                        self.upload_state.begin();
                        gl.copy_tex_sub_image_2d(glow::TEXTURE_2D, 0, area.dst[0] as i32, area.dst[1] as i32, x, y, size.width, size.height);
                    });
                    restore();
                    result
                }
            }
        }
    }
}
