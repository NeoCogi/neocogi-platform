//! Private multisample raster storage and per-location color resolve.
use super::*;

/// Probed once while the context is selected during acquisition.
/// Later capability snapshots never call back into the context owner.
pub(super) struct Limits([u32; crate::gpu::abi::GpuTextureFormat::Stencil8.0 as usize + 1]);

impl Limits {
    /// The global maximum cannot guarantee a sample count for a
    /// particular renderbuffer format. Test the actual storage encoding.
    pub(super) fn probe(gl: &glow::Context, #[cfg(target_arch = "wasm32")] context: &web_sys::WebGl2RenderingContext) -> Self {
        // SAFETY: read-only limits from the currently selected ES context.
        let side = unsafe { gl.get_parameter_i32(glow::MAX_RENDERBUFFER_SIZE) }.max(0) as u32;
        Self(std::array::from_fn(|i| {
            use crate::gpu::abi::{GpuTextureFormat, GpuTextureClass};
            let format = GpuTextureFormat(i as u8);
            let Some(info) = format.info().ok() else { return 0 };
            match info.class {
                GpuTextureClass::Depth | GpuTextureClass::DepthStencil | GpuTextureClass::Stencil => {}
                GpuTextureClass::Float if info.color_renderable => {}
                _ => return 0,
            }
            let Some(internal) = renderer::renderbuffer_format(format) else { return 0 };
            #[cfg(not(target_arch = "wasm32"))]
            let supported = unsafe {
                // SAFETY: a current ES3 context writes at most the supplied
                // number of elements into this initialized slice.
                let mut counts = [0; 32];
                gl.get_internal_format_i32_slice(glow::RENDERBUFFER, internal, glow::SAMPLES, &mut counts);
                counts.contains(&4)
            };
            #[cfg(target_arch = "wasm32")]
            let supported = {
                use wasm_bindgen::JsCast;
                context
                    .get_internalformat_parameter(glow::RENDERBUFFER, internal, glow::SAMPLES)
                    .ok()
                    .and_then(|v| v.dyn_into::<js_sys::Int32Array>().ok())
                    .is_some_and(|counts| (0..counts.length()).any(|i| counts.get_index(i) == 4))
            };
            if supported { side } else { 0 }
        }))
    }

    /// Zero indicates a format without a supported four-sample allocation.
    pub(super) fn side(&self, format: crate::gpu::abi::GpuTextureFormat) -> u32 {
        self.0.get(format.0 as usize).copied().unwrap_or(0)
    }
}

/// A complete renderbuffer set lives and retires with its resolve FBO.
pub(super) struct Raster {
    /// The same context owns the framebuffer and all its renderbuffers.
    core: Rc<Core>,
    /// Private framebuffer bound for clears and draws.
    pub(super) raw: Framebuffer,
    /// Occupied colors followed by optional depth/stencil.
    planes: [Option<Renderbuffer>; 5],
}
impl Drop for Raster {
    fn drop(&mut self) {
        if self.core.for_drop() {
            let gl = self.core.dispatch();
            // SAFETY: all names were installed once, immediately after creation.
            unsafe {
                gl.delete_framebuffer(self.raw);
                for name in self.planes.iter().flatten() {
                    if self.core.ensure_live().is_err() {
                        break;
                    }
                    gl.delete_renderbuffer(*name);
                }
            }
        }
    }
}

impl Raster {
    /// Reserve all names before the first draw. Any failure restores both
    /// host bindings and discards the private candidate.
    pub(super) fn new(core: &Rc<Core>, set: &crate::gpu::blit::AttachmentSet<Image>, size: Size) -> Result<Option<Box<Self>>, String> {
        if set.samples == 1 {
            return Ok(None);
        }
        let gl = core.dispatch();
        let restore_draw = bindings::Framebuffer::Draw.save(core)?;
        let restore_rb = bindings::save_renderbuffer(core)?;
        let mut raster = Box::new(Self {
            core: core.clone(),
            // SAFETY: an owning guard takes the name before any fallible step.
            raw: unsafe { gl.create_framebuffer()? },
            planes: [None; 5],
        });
        let result = (|| {
            // SAFETY: the executor selected this context, all sizes and
            // formats were checked against the same sample-count table.
            unsafe {
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(raster.raw));
                for (i, plane) in raster.planes.iter_mut().enumerate() {
                    let (point, format) = if i < 4 {
                        let Some(init) = &set.init[i] else { continue };
                        (glow::COLOR_ATTACHMENT0 + i as u32, init.format)
                    } else {
                        let Some(d) = &set.depth else { continue };
                        (attachment_point(&d.image), d.init.format)
                    };
                    let internal = renderer::renderbuffer_format(format).ok_or("unsupported renderbuffer format")?;
                    *plane = Some(gl.create_renderbuffer()?);
                    gl.bind_renderbuffer(glow::RENDERBUFFER, *plane);
                    gl.renderbuffer_storage_multisample(glow::RENDERBUFFER, set.samples as i32, internal, size.width, size.height);
                    gl.framebuffer_renderbuffer(glow::DRAW_FRAMEBUFFER, point, glow::RENDERBUFFER, *plane);
                }
                gl.draw_buffers(&draw_buffers(set.mask()));
                if gl.check_framebuffer_status(glow::DRAW_FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                    return Err("incomplete multisampled framebuffer".to_string());
                }
            }
            Ok(())
        })();
        restore_rb();
        restore_draw();
        let status = core.check_error("create multisampled framebuffer");
        result.and(status)?;
        Ok(Some(raster))
    }
}

/// A GLES blit broadcasts to all enabled draw buffers. Select one source
/// and its corresponding destination at a time, including sparse locations.
pub(super) fn resolve(output: &OutputState) -> Result<(), String> {
    let allocation = &output.allocation;
    let Some(raster) = &allocation.multisample else { return Ok(()) };
    let core = &allocation.core;
    core.current()?;
    let gl = core.dispatch();
    let size = output.image.size;
    let read = bindings::Framebuffer::Read.save(core)?;
    let draw = bindings::Framebuffer::Draw.save(core)?;
    // SAFETY: both private FBOs share a context, extent and physical color
    // formats. A full resolve cannot inherit a previous command's scissor.
    unsafe {
        gl.disable(glow::SCISSOR_TEST);
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(raster.raw));
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(allocation.raw));
        for (i, plane) in raster.planes[..4].iter().enumerate() {
            if plane.is_none() {
                continue;
            }
            gl.read_buffer(glow::COLOR_ATTACHMENT0 + i as u32);
            gl.draw_buffers(&draw_buffers(1 << i));
            gl.blit_framebuffer(
                0,
                0,
                size.width,
                size.height,
                0,
                0,
                size.width,
                size.height,
                glow::COLOR_BUFFER_BIT,
                glow::NEAREST,
            );
        }
    }
    draw();
    read();
    core.check_error("resolve multisample colors")
}
