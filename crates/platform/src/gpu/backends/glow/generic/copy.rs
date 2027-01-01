//! Exact copies between public buffers and single-level RGBA8 images.
//! Save actual application state, including WebGL objects unknown to glow.
use super::*;
use super::super::{CompletionFence, FramebufferAllocation, GLRenderer, bindings};
use crate::gpu::endpoint::{CopyStorage, DirectCopy};
use bindings::TransferBuffer;

/// Prepare both resources before saving GL state. Texture allocation can
/// reselect the context through its provider.
enum Destination {
    /// Complete public buffer, no private uniform tail.
    Buffer(Rc<Buffer>),
    /// Private same-size RGBA8 texture.
    Image(Rc<Image>),
}

impl GLRenderer {
    /// Count a lazy source upload and its ordered snapshot as one issue attempt.
    pub(crate) fn read_linear(&mut self, source: &BufferVersion, offset: usize, len: usize) -> Result<CompletionFence, String> {
        self.generic.standalone_upload(|executor| {
            let source = source.native(&mut Preparation { executor })?;
            CompletionFence::read_linear(executor.core.clone(), source.raw, offset, len, &mut executor.upload_state)
        })
    }

    /// The submission pins both native slots. GL retains command references
    /// to the temporary read framebuffer after its name is released.
    pub(crate) fn direct_copy(&mut self, copy: DirectCopy<'_, Backend>) -> Result<Option<CompletionFence>, String> {
        if let CopyStorage::Buffer(buffer) = &copy.dst
            && buffer_layout(buffer)?.2 as usize != copy.len
        {
            // A native uniform tail must be zeroed, independently of nearby bytes.
            return Ok(None);
        }
        self.generic.standalone_upload(|executor| executor.copy(copy))?;
        CompletionFence::insert(self.generic.core.clone(), &mut self.generic.upload_state).map(Some)
    }
}

impl Executor {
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
        let len = i32::try_from(copy.len).map_err(|_| "GL copy size overflow")?;
        match (copy.src, copy.dst) {
            (Buffer(input), Buffer(output)) => {
                let src = input.native(&mut Preparation { executor: self })?;
                let dst = self.copy_buffer(output)?;
                let read = TransferBuffer::CopyRead.save(&core)?;
                let write = TransferBuffer::CopyWrite.save(&core)?;
                // SAFETY: distinct public non-index stores with checked byte intervals.
                unsafe {
                    gl.bind_buffer(glow::COPY_READ_BUFFER, Some(src.raw));
                    gl.bind_buffer(glow::COPY_WRITE_BUFFER, Some(dst.raw));
                    let result = core.check_error("bind buffer copy").map(|()| {
                        self.upload_state.begin();
                        gl.copy_buffer_sub_data(glow::COPY_READ_BUFFER, glow::COPY_WRITE_BUFFER, offset, 0, len);
                    });
                    write();
                    read();
                    result?;
                }
            }
            (Buffer(input), Image(output)) => {
                let src = input.native(&mut Preparation { executor: self })?;
                let dst = output.native.realize(|| self.color_image(output.desc.size(), output.desc.format))?;
                let texture = bindings::save_texture(&core, glow::TEXTURE_2D)?;
                let unpack = bindings::save_unpack(&core)?;
                // SAFETY: one tightly packed level fits the frozen PBO span.
                // Disable browser conversion and all caller pixel addressing.
                unsafe {
                    GLRenderer::prepare_upload(gl);
                    gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, Some(src.raw));
                    gl.bind_texture(glow::TEXTURE_2D, Some(dst.raw));
                    let result = core.check_error("bind unpack copy").map(|()| {
                        self.upload_state.begin();
                        gl.tex_sub_image_2d(
                            glow::TEXTURE_2D,
                            0,
                            0,
                            0,
                            dst.size.width,
                            dst.size.height,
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
                    Buffer(buffer) => Destination::Buffer(self.copy_buffer(buffer)?),
                    Image(image) => Destination::Image(image.native.realize(|| self.color_image(src.size, image.desc.format))?),
                };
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
                    self.copy_pixels(output, src.size)?;
                    core.check_error("copy framebuffer pixels")
                })();
                read();
                result?;
            }
        }
        core.check_error("copy and restore transfer bindings")
    }

    /// Copy the current private read framebuffer without changing orientation.
    fn copy_pixels(&mut self, output: Destination, size: Size) -> Result<(), String> {
        let core = self.core.clone();
        let gl = core.dispatch();
        match output {
            Destination::Buffer(dst) => {
                let pack = TransferBuffer::Pack.save(&core)?;
                let names = [glow::PACK_ALIGNMENT, glow::PACK_ROW_LENGTH, glow::PACK_SKIP_ROWS, glow::PACK_SKIP_PIXELS];
                // SAFETY: restoring these fields on the same generation is
                // mandatory even when the candidate binding was rejected.
                unsafe {
                    let saved = names.map(|name| gl.get_parameter_i32(name));
                    core.check_error("save pixel pack state")?;
                    gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(dst.raw));
                    for (name, value) in names.into_iter().zip([1, 0, 0, 0]) {
                        gl.pixel_store_i32(name, value);
                    }
                    let result = core.check_error("bind pack copy").map(|()| {
                        self.upload_state.begin();
                        gl.read_pixels(
                            0,
                            0,
                            size.width,
                            size.height,
                            glow::RGBA,
                            glow::UNSIGNED_BYTE,
                            glow::PixelPackData::BufferOffset(0),
                        );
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
                        gl.copy_tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, 0, 0, size.width, size.height);
                    });
                    restore();
                    result
                }
            }
        }
    }
}
