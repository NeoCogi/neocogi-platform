//
// Copyright 2022-Present (c) Raja Lehtihet & Wael El Oraiby
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are met:
//
// 1. Redistributions of source code must retain the above copyright notice,
// this list of conditions and the following disclaimer.
//
// 2. Redistributions in binary form must reproduce the above copyright notice,
// this list of conditions and the following disclaimer in the documentation
// and/or other materials provided with the distribution.
//
// 3. Neither the name of the copyright holder nor the names of its contributors
// may be used to endorse or promote products derived from this software without
// specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
// AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
// IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
// ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE
// LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
// CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
// SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
// INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
// CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
// ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
// POSSIBILITY OF SUCH DAMAGE.
//
//! Current-thread execution of typed resource-owned GL/WebGL graphics objects.
mod context;
pub use context::Core;
/// Minimum default framebuffer depth for every native window on a GLES device.
#[cfg(feature = "glow")]
pub(crate) const WINDOW_DEPTH_BITS: u8 = 24;
#[cfg(feature = "glow")]
pub(crate) use context::WindowTarget;
mod bindings;
mod completion;
mod multisample;
pub(crate) use completion::CompletionFence;
mod feedback;
mod queries;
pub(crate) use queries::QueryPool;
mod renderer;
pub use renderer::Backend;
pub(crate) use renderer::PreparedBlock;
use crate::gpu::replay::{self, DirectPass};
use std::{io, rc::Rc};
use glow::*;
use neocogi_platform::render::{prelude::*, abi::Size};

use crate::gpu::construction_guard::ResourceGuard;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) use tests::{WaitOverride, read_image};

/// One bounded read-only chunk shared by allocation-only storage initialization.
static ZERO_BYTES: [u8; 64 * 1024] = [0; 64 * 1024];

/// Last native owner of initialized pixels. Completion records and targets
/// retain this same allocation independently of the renderer.
pub struct Image {
    /// Actual compatible physical context lifetime.
    core: Rc<Core>,
    /// Keep the host's canonical format with the immutable native storage.
    format: crate::gpu::abi::GpuTextureFormat,
    /// Bind the same target during allocation, refresh and drawing.
    target: u32,
    /// Exactly one native image name.
    raw: Texture,
    /// Immutable admitted extent of this same allocation.
    size: Size,
}
impl Drop for Image {
    fn drop(&mut self) {
        if self.core.for_drop() {
            // SAFETY: The actual owning physical context was selected before native destruction.
            unsafe { self.core.dispatch().delete_texture(self.raw) };
        }
    }
}
/// An output drops this attachment before its images. A temporary
/// readback FBO instead borrows the image throughout its local scope.
pub(in crate::gpu::backends::glow) struct FramebufferAllocation {
    /// Parent context selected for this framebuffer's destruction.
    core: Rc<Core>,
    /// One framebuffer name, no public target-selector API.
    raw: Framebuffer,
    /// Optional renderbuffers and their separate draw framebuffer.
    multisample: Option<Box<multisample::Raster>>,
}
impl Drop for FramebufferAllocation {
    fn drop(&mut self) {
        if self.core.for_drop() {
            // SAFETY: The matching physical context and image allocation remain live.
            unsafe { self.core.dispatch().delete_framebuffer(self.raw) };
        }
    }
}
/// Internal shared target lifetime retained by immediate/submitted work, including clear-only frames.
struct OutputState {
    /// The logical destination distinguishes sibling outputs of equal dimensions.
    #[cfg(any(test, feature = "test-support"))]
    target: Rc<crate::gpu::target::SurfaceTarget<Backend>>,
    /// Field order releases every framebuffer before its attached images.
    allocation: FramebufferAllocation,
    /// Sparse outputs and the individual read framebuffers for Load.
    colors: Option<MultiColor>,
    /// Immutable image can be published only by successful frame finish.
    image: Rc<Image>,
}
/// GLES blits to every enabled draw buffer. Per-slot preservation therefore
/// uses a separate source FBO and temporarily enables exactly one destination.
struct MultiColor {
    /// Only slots with Load allocate a read framebuffer.
    reads: crate::gpu::blit::Colors<FramebufferAllocation>,
    /// The depth source has no color read buffer.
    depth_read: Option<FramebufferAllocation>,
    /// Independent source for a regional transfer after preserving the destination.
    region_read: Option<FramebufferAllocation>,
    /// Old and new images outlive all read and draw framebuffer names.
    set: crate::gpu::blit::AttachmentSet<Image>,
}

/// GL draw-buffer index i must name COLOR_ATTACHMENTi or NONE.
fn draw_buffers(mask: u8) -> [u32; 4] {
    std::array::from_fn(|i| {
        if mask & (1 << i) == 0 {
            glow::NONE
        } else {
            glow::COLOR_ATTACHMENT0 + i as u32
        }
    })
}

impl OutputState {
    /// Draw into the multisample raster when one was requested.
    fn framebuffer(&self) -> Framebuffer {
        self.allocation.multisample.as_ref().map_or(self.allocation.raw, |raster| raster.raw)
    }
}
/// Single-use unpublished destination. Consuming it prevents rewriting an already returned image.
pub struct Output {
    /// Only native work can clone the attachment owner; callers receive no mutable pixels.
    state: Rc<OutputState>,
}
/// Packed depth/stencil storage must bind both aspects at the same time.
fn attachment_point(image: &Image) -> u32 {
    use crate::gpu::abi::GpuTextureClass;
    match image.format.info().expect("validated attachment").class {
        GpuTextureClass::Depth => glow::DEPTH_ATTACHMENT,
        GpuTextureClass::DepthStencil => glow::DEPTH_STENCIL_ATTACHMENT,
        _ => glow::COLOR_ATTACHMENT0,
    }
}
impl Output {
    /// Register this unpublished output for its own fixture recording.
    #[cfg(any(test, all(feature = "webgl", feature = "test-support")))]
    pub(crate) fn recording(&self, gpu: &mut crate::gpu::testing::TestDevice<Backend>) -> neocogi_com_sdk::ComArc<crate::gpu::abi::IRenderSurfaceAbi> {
        let size = <Backend as crate::gpu::native::NativeResources>::image_size(&self.state.image);
        gpu.output_surface(&self.state.target, size).unwrap()
    }

    /// Return all private candidates to the device without publishing them.
    pub(crate) fn images(&self) -> crate::gpu::blit::PassImages<Image> {
        crate::gpu::blit::AttachmentSet::snapshots(self.state.colors.as_ref().map(|c| &c.set), &self.state.image)
    }

    /// Validate completeness during preparation before touching the destination.
    fn read_framebuffer(previous: &Image) -> Result<FramebufferAllocation, FrameError> {
        let core = previous.core.clone();
        core.current().map_err(FrameError::new)?;
        let gl = core.dispatch();
        // SAFETY: the owning context is current. The source is a compatible
        // initialized attachment image and the new FBO is owned before any check.
        let read = unsafe {
            let read = FramebufferAllocation {
                core: core.clone(),
                raw: gl.create_framebuffer().map_err(FrameError::new)?,
                multisample: None,
            };
            let restore = bindings::Framebuffer::Read.save(&core).map_err(FrameError::new)?;
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(read.raw));
            let point = attachment_point(previous);
            let depth = point != glow::COLOR_ATTACHMENT0;
            gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, point, glow::TEXTURE_2D, Some(previous.raw), 0);
            gl.read_buffer(if depth { glow::NONE } else { glow::COLOR_ATTACHMENT0 });
            let status = gl.check_framebuffer_status(glow::READ_FRAMEBUFFER);
            restore();
            core.check_error("attach blit source").map_err(FrameError::new)?;
            if status != glow::FRAMEBUFFER_COMPLETE {
                return Err(FrameError::new("incomplete GL load framebuffer"));
            }
            read
        };
        Ok(read)
    }
}
/// Target authority belongs to the exclusively borrowed frame, not recorded commands.
enum DrawTarget {
    /// Actual physical default framebuffer.
    Window,
    /// Shared native owner exists before any clear/draw can reference its attachments.
    Texture(Rc<OutputState>),
}
/// One driver execution state; actual hardware lifetime is separate and resource-owned.
pub struct GLRenderer {
    /// Dispatch is accompanied by the actual context lifetime guard.
    gl: Rc<glow::Context>,
    /// Owns no driver/submission/channel state and may outlive this facade.
    core: Rc<Core>,
    /// Current output dimensions, separate from allocation/compatibility identity.
    width: u32,
    /// Current output dimensions, separate from allocation/compatibility identity.
    height: u32,
    /// Real incomplete-FBO injection exercises actual construction rollback.
    #[cfg(test)]
    incomplete_output: bool,
    /// Exercise begin rollback after the array has been acquired.
    #[cfg(test)]
    fail_begin: bool,
    /// Fail after reserving the PBO and before any drawing or swap.
    #[cfg(all(test, feature = "glow"))]
    pub(crate) reject_capture: bool,
    /// Test admission ordering before creating the private blit cache.
    #[cfg(all(test, feature = "glow"))]
    pub(crate) reject_retirement: bool,
    /// Settle issued work before releasing a forgotten frame's target.
    executor: renderer::Executor,
    /// Exclusive current target retained until the executor shuts down.
    target: DrawTarget,
}
impl GLRenderer {
    /// Check the presentation target before any immediate draw, preserving
    /// host bindings even on an incomplete default framebuffer.
    pub(crate) fn begin_batch(&mut self, window: bool, delivery: crate::gpu::backends::Delivery) -> Result<(), FrameError> {
        self.executor.admit_graphics(delivery)?;
        self.core.current()?;
        if window {
            let restore = bindings::Framebuffer::Draw.save(&self.core)?;
            // SAFETY: the context is selected and the saved binding is live.
            let status = unsafe {
                self.gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
                let status = self.gl.check_framebuffer_status(glow::DRAW_FRAMEBUFFER);
                restore();
                status
            };
            self.core.check_error("check default draw framebuffer")?;
            if status != glow::FRAMEBUFFER_COMPLETE {
                return Err("incomplete default draw framebuffer".into());
            }
        }
        self.executor.batching = true;
        Ok(())
    }
    /// Let browser fixtures yield between direct frames without losing
    /// the single-use output they are about to submit.
    #[cfg(all(any(test, feature = "test-support"), target_arch = "wasm32"))]
    pub(crate) fn check_graphics_slot(&mut self) -> Result<(), crate::gpu::abi::RenderError> {
        self.executor.admit_graphics(crate::gpu::backends::Delivery::Receipt).map_err(Into::into)
    }

    /// Seal both success and partial work before releasing its last owners.
    pub(crate) fn end_batch(&mut self) -> Result<(), String> {
        self.executor.batching = false;
        let arrays = self.executor.discard_arrays();
        arrays.and(self.executor.maintain())
    }
    /// An offscreen transfer may now draw as well as copy. Restore the
    /// host's draw framebuffer after the last command even if setup or
    /// finish fails. The read framebuffer is restored by each Load.
    pub(crate) fn render_offscreen(&mut self, info: FrameInfo, output: Output, blocks: &[PreparedBlock]) -> Result<Option<Rc<Image>>, FrameError> {
        let core = self.core.clone();
        core.current().map_err(FrameError::new)?;
        let restore = bindings::Framebuffer::Draw.save(&core).map_err(FrameError::new)?;
        let result = (|| {
            let mut frame = self.begin_output(info, output)?;
            for block in blocks {
                frame.apply_native(block);
            }
            frame.finish()
        })();
        let restored = core.current().and_then(|()| {
            restore();
            core.check_error("restore offscreen draw framebuffer")
        });
        result.and_then(|image| restored.map(|()| image).map_err(FrameError::new))
    }

    /// Starts a concrete executor using already owned compatible physical context lifetime.
    #[cfg(any(test, feature = "webgl"))]
    pub(crate) fn new(core: Rc<Core>, width: u32, height: u32) -> Result<Self, String> {
        core.current()?;
        Ok(Self::from_current(core, width, height))
    }
    /// Construct only CPU state after either verified import or public
    /// selection. There are no GL calls or provider callbacks here.
    pub(crate) fn from_current(core: Rc<Core>, width: u32, height: u32) -> Self {
        let gl = core.dispatch().clone();
        let executor = renderer::Executor::new(core.clone());
        Self {
            gl,
            core,
            width,
            height,
            #[cfg(test)]
            incomplete_output: false,
            #[cfg(test)]
            fail_begin: false,
            #[cfg(all(test, feature = "glow"))]
            reject_capture: false,
            #[cfg(all(test, feature = "glow"))]
            reject_retirement: false,
            target: DrawTarget::Window,
            executor,
        }
    }
    /// Shares hardware lifetime without rendering/submission or input authority.
    #[cfg(any(test, all(feature = "webgl", feature = "test-support")))]
    pub(crate) fn core(&self) -> Rc<Core> {
        self.core.clone()
    }
    /// Borrow the physical owner without adding a second core to the device.
    pub(crate) fn core_ref(&self) -> &Rc<Core> {
        &self.core
    }
    /// Native supported entries reselect the physical context after foreign activity or late drops.
    pub(crate) fn make_current(&self) -> Result<(), String> {
        self.core.current()
    }
    /// Query the default framebuffer rather than any previously bound FBO.
    /// The browser may select multisampling independently of the window size.
    pub(crate) fn presentation_info(&self, size: Size) -> Result<crate::gpu::abi::GpuTargetInfo, neocogi_com_sdk::NcStatus> {
        use crate::gpu::abi::{GpuTargetFormat as T, GpuTextureFormat as F, RENDER_E_UNSUPPORTED, RENDER_E_BACKEND};
        self.core.current().map_err(|_| RENDER_E_BACKEND)?;
        let restore = bindings::Framebuffer::Draw.save(&self.core).map_err(|_| RENDER_E_BACKEND)?;
        // SAFETY: this context is current and the default framebuffer's
        // back attachment and sample counts can be queried without drawing.
        let (bits, encoding, depth, samples) = unsafe {
            self.gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
            let bits = [glow::RED_BITS, glow::GREEN_BITS, glow::BLUE_BITS, glow::ALPHA_BITS].map(|n| self.gl.get_parameter_i32(n));
            let encoding = self
                .gl
                .get_framebuffer_attachment_parameter_i32(glow::DRAW_FRAMEBUFFER, glow::BACK, glow::FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING)
                as u32;
            (
                bits,
                encoding,
                self.gl.get_parameter_i32(glow::DEPTH_BITS),
                self.gl.get_parameter_i32(glow::SAMPLES),
            )
        };
        restore();
        self.core.check_error("query window framebuffer").map_err(|_| RENDER_E_BACKEND)?;
        let color = match (bits, encoding) {
            ([8, 8, 8, 8], glow::LINEAR) => F::Rgba8Unorm,
            ([8, 8, 8, 8], glow::SRGB) => F::Rgba8Srgb,
            ([8, 8, 8, 0], glow::LINEAR) => F::Rgb8Unorm,
            ([8, 8, 8, 0], glow::SRGB) => F::Rgb8Srgb,
            ([5, 6, 5, 0], glow::LINEAR) => F::Rgb565Unorm,
            ([5, 5, 5, 1], glow::LINEAR) => F::Rgb5A1Unorm,
            ([4, 4, 4, 4], glow::LINEAR) => F::Rgba4Unorm,
            ([10, 10, 10, 2], glow::LINEAR) => F::Rgb10A2Unorm,
            _ => return Err(RENDER_E_UNSUPPORTED),
        };
        let depth = match depth {
            16 => T::Texture(F::Depth16Unorm),
            24.. => T::Depth24Plus,
            _ => return Err(RENDER_E_UNSUPPORTED),
        };
        let mut info = crate::gpu::resource::attachment::window_info(size, T::Texture(color), depth, samples.max(1) as u32);
        // Fixed-point color buffers permit RGBA/UNSIGNED_BYTE even when
        // the implementation prefers a different native read pair. Only
        // advertise exact single-sample byte results, including opaque alpha.
        if info.samples == 1 && matches!(color, F::Rgba8Unorm | F::Rgba8Srgb | F::Rgb8Unorm | F::Rgb8Srgb) {
            info.window_capture = crate::gpu::abi::GpuSupport::Native;
        }
        Ok(info)
    }
    /// Lower the entire invocation, including every ordered pass, before
    /// performing a user-visible upload or clearing any attachment.
    pub(crate) fn prepare_plan<T>(
        &mut self,

        passes: usize,
        state: &mut crate::gpu::native::IssueState,
        compile: impl FnOnce(&mut Self) -> Result<T, crate::gpu::abi::RenderError>,
    ) -> Result<T, crate::gpu::abi::RenderError> {
        self.executor.begin_plan().map_err(FrameError::new)?;
        let compiled = compile(self);
        self.executor.end_plan(passes, state, compiled)
    }

    /// Prepare without consulting any completed public attachment.
    pub(crate) fn prepare_pass_block(
        &mut self,
        block: &crate::gpu::record::PassCommands<Backend>,
        output: Option<&Output>,
        outputs: &[crate::gpu::blit::PassImages<Image>],
    ) -> Result<PreparedBlock, String> {
        self.executor.prepare_inputs(block, output.is_some(), outputs)
    }
    /// Realizes exact immutable objects, checking driver ownership even for empty/clear-only blocks.
    #[cfg(all(test, feature = "glow"))]
    fn lower_fixture(&mut self, block: &crate::gpu::record::PassCommands<Backend>, offscreen: bool) -> Result<PreparedBlock, String> {
        self.executor.prepare(block, offscreen)
    }
    /// Synchronize before the device drops its recording and pending work.
    /// The remaining native owners need only the physical deletion binding.
    pub(crate) fn shutdown(&mut self) {
        self.executor.shutdown();
        self.target = DrawTarget::Window;
    }

    /// Reserve all startup stores while the newly acquired context is
    /// still current. No provider callback occurs between allocations.
    pub(crate) fn reserve_appends(&mut self, slots: &[Rc<crate::gpu::resource::BufferVersion<Backend>>]) -> Result<(), String> {
        for slot in slots {
            self.executor.reserve_current_buffer(slot)?;
        }
        Ok(())
    }

    /// Reserve capacity before publishing a new buffer or geometry.
    pub(crate) fn reserve_linear(&mut self, source: &crate::gpu::resource::BufferVersion<Backend>) -> std::result::Result<(), String> {
        self.executor.reserve_buffer(source)
    }
    /// Exclusively observe native writes during a standalone transfer.
    pub(crate) fn upload_state(&mut self) -> &mut crate::gpu::native::IssueState {
        &mut self.executor.upload_state
    }
    /// Prepares an owned imported image without acquiring or clearing any target.
    pub fn prepare_texture(&mut self, source: Rc<crate::gpu::resource::TextureVersion<Backend>>) -> Result<(), String> {
        self.executor.prepare_texture(source)
    }
    /// Build the complete sparse framebuffer before issuing clears or draws.
    pub(crate) fn create_attachments(&mut self, size: Size, init: crate::gpu::blit::PassInit<Image>) -> Result<Output, String> {
        self.executor.maintain()?;
        let (image, set) = crate::gpu::blit::AttachmentSet::new(init, |format, _| self.executor.color_image(size, format))?;
        let mut reads: crate::gpu::blit::Colors<FramebufferAllocation> = Default::default();
        for (i, color) in set.init.iter().enumerate() {
            if let Some(source) = color.as_ref().and_then(|c| c.previous.as_ref()) {
                reads[i] = Some(Output::read_framebuffer(source).map_err(|e| e.to_string())?);
            }
        }
        let depth_read = set
            .depth
            .as_ref()
            .and_then(|d| d.init.previous.as_deref())
            .map(Output::read_framebuffer)
            .transpose()
            .map_err(|e| e.to_string())?;
        let region_read = set
            .depth
            .as_ref()
            .and_then(|d| d.init.region.as_ref())
            .map(|blit| Output::read_framebuffer(&blit.source))
            .transpose()
            .map_err(|e| e.to_string())?;
        let multisample = multisample::Raster::new(&self.core, &set, size)?;
        let allocation = FramebufferAllocation {
            core: self.core.clone(),
            // SAFETY: allocation selected the owning context. The local guard
            // releases the new name on every subsequent error.
            raw: unsafe { self.gl.create_framebuffer()? },
            multisample,
        };
        let restore = bindings::Framebuffer::Draw.save(&self.core)?;
        // SAFETY: All images share this context and dimensions. Attachment
        // names are fixed by location and ownership precedes the first bind.
        let status = unsafe {
            self.gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(allocation.raw));
            for (i, image) in set.images.iter().enumerate() {
                self.gl.framebuffer_texture_2d(
                    glow::DRAW_FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0 + i as u32,
                    glow::TEXTURE_2D,
                    image.as_ref().map(|v| v.raw),
                    0,
                );
            }
            if let Some(depth) = &set.depth {
                self.gl.framebuffer_texture_2d(
                    glow::DRAW_FRAMEBUFFER,
                    attachment_point(&depth.image),
                    glow::TEXTURE_2D,
                    Some(depth.image.raw),
                    0,
                );
            }
            self.gl.draw_buffers(&draw_buffers(set.mask()));
            self.gl.check_framebuffer_status(glow::DRAW_FRAMEBUFFER)
        };
        restore();
        self.executor.check()?;
        if status != glow::FRAMEBUFFER_COMPLETE {
            return Err(format!("incomplete color framebuffer: 0x{status:04x}"));
        }
        Ok(Output {
            state: Rc::new(OutputState {
                #[cfg(any(test, feature = "test-support"))]
                target: replay::identity::<Backend>(&image.core, &image),
                image,
                colors: Some(MultiColor { set, reads, depth_read, region_read }),
                allocation,
            }),
        })
    }

    /// Returns the full default framebuffer in the UI's top-left coordinates.
    fn full_clip(&self) -> Recti {
        Recti::new(0, 0, self.width as i32, self.height as i32)
    }

    /// Establishes the window/canvas target and complete color-write region for draws and clears.
    fn bind_target(&self, clip: Recti) {
        // Restore the exact selected target before every draw, regardless of
        // framebuffer state left by preceding operations.
        unsafe {
            match &self.target {
                DrawTarget::Window => {
                    self.gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
                    self.gl.draw_buffers(&[glow::BACK]);
                }
                DrawTarget::Texture(output) => {
                    self.gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(output.framebuffer()));
                    if let Some(colors) = &output.colors {
                        self.gl.draw_buffers(&draw_buffers(colors.set.mask()));
                    } else {
                        self.gl.draw_buffers(&[glow::COLOR_ATTACHMENT0]);
                    }
                }
            }
            self.gl.viewport(0, 0, self.width as i32, self.height as i32);
            self.gl.color_mask(true, true, true, true);
            self.gl.disable(glow::RASTERIZER_DISCARD);
            self.gl.disable(glow::DITHER);
            self.gl.enable(glow::SCISSOR_TEST);
            let (x, y, width, height) = self.scissor_from_ui(clip).unwrap_or((0, 0, 0, 0));
            self.gl.scissor(x, y, width, height);
        }
    }

    /// Resets pixel-unpack inputs before any tightly packed CPU RGBA upload.
    fn prepare_upload(gl: &glow::Context) {
        // SAFETY: the selected context's active unit stays unchanged.
        // A stale PBO or row layout would reinterpret the supplied CPU slice.
        unsafe {
            gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, None);
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            for parameter in [
                glow::UNPACK_ROW_LENGTH,
                glow::UNPACK_IMAGE_HEIGHT,
                glow::UNPACK_SKIP_PIXELS,
                glow::UNPACK_SKIP_ROWS,
                glow::UNPACK_SKIP_IMAGES,
            ] {
                gl.pixel_store_i32(parameter, 0);
            }
            #[cfg(target_arch = "wasm32")]
            {
                // Browser unpack conversion flags must not alter already-decoded RGBA bytes.
                // Glow exposes pixelStorei but omits these WebGL-only enum constants.
                const UNPACK_FLIP_Y_WEBGL: u32 = 0x9240;
                const UNPACK_PREMULTIPLY_ALPHA_WEBGL: u32 = 0x9241;
                const UNPACK_COLORSPACE_CONVERSION_WEBGL: u32 = 0x9243;
                gl.pixel_store_i32(UNPACK_FLIP_Y_WEBGL, 0);
                gl.pixel_store_i32(UNPACK_PREMULTIPLY_ALPHA_WEBGL, 0);
                gl.pixel_store_i32(UNPACK_COLORSPACE_CONVERSION_WEBGL, glow::NONE as i32);
            }
        }
    }

    /// Converts a UI clip rectangle into GL scissor coordinates with bottom-left origin.
    fn scissor_from_ui(&self, clip: Recti) -> Option<(i32, i32, i32, i32)> {
        if clip.width <= 0 || clip.height <= 0 {
            return None;
        }
        let x = clip.x;
        let y = match &self.target {
            DrawTarget::Window => (self.height as i32).saturating_sub(clip.y.saturating_add(clip.height)),
            DrawTarget::Texture(_) => clip.y,
        };
        Some((x, y, clip.width, clip.height))
    }

    /// Complete host-owned output clear. The caller installs target work ownership before issuing it.
    fn begin(&mut self, info: FrameInfo) -> Result<(), FrameError> {
        self.executor.begin_array().map_err(FrameError::new)?;
        #[cfg(test)]
        if std::mem::take(&mut self.fail_begin) {
            return Err(FrameError::new("injected frame setup failure"));
        }
        let size = info.dimensions();
        self.width = size.width as u32;
        self.height = size.height as u32;
        let [r, g, b, a] = info.clear();
        // SAFETY: The selected live target and full clip belong to this exclusively borrowed driver.
        unsafe {
            if let DrawTarget::Texture(output) = &self.target
                && let Some(colors) = &output.colors
            {
                let restore = bindings::Framebuffer::Read.save(&self.core).map_err(FrameError::new)?;
                self.bind_target(self.full_clip());
                // Every valid attachment set has a color or depth operation
                // below. There are no fallible calls until its clear or copy.
                self.executor.begin_graphics();
                for (i, init) in colors.set.init.iter().enumerate() {
                    let Some(init) = init else { continue };
                    self.gl.draw_buffers(&draw_buffers(1 << i));
                    if let Some(read) = &colors.reads[i] {
                        self.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(read.raw));
                        self.gl.blit_framebuffer(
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
                    } else {
                        use crate::gpu::abi::GpuClearColor as C;
                        match init.clear {
                            C::Float(v) => self.gl.clear_buffer_f32_slice(glow::COLOR, i as u32, &v),
                            C::Sint(v) => self.gl.clear_buffer_i32_slice(glow::COLOR, i as u32, &v),
                            C::Uint(v) => self.gl.clear_buffer_u32_slice(glow::COLOR, i as u32, &v),
                        }
                    }
                }
                self.gl.draw_buffers(&draw_buffers(colors.set.mask()));
                if let Some(depth) = &colors.set.depth {
                    self.gl.depth_mask(true);
                    self.gl.stencil_mask(255);
                    let packed = attachment_point(&depth.image) == glow::DEPTH_STENCIL_ATTACHMENT;
                    let all = glow::DEPTH_BUFFER_BIT | if packed { glow::STENCIL_BUFFER_BIT } else { 0 };
                    let load =
                        if depth.init.load.depth { glow::DEPTH_BUFFER_BIT } else { 0 } | if depth.init.load.stencil { glow::STENCIL_BUFFER_BIT } else { 0 };
                    if let Some(read) = &colors.depth_read {
                        self.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(read.raw));
                        self.gl
                            .blit_framebuffer(0, 0, size.width, size.height, 0, 0, size.width, size.height, load, glow::NEAREST);
                    }
                    if load != all {
                        self.gl.clear_depth_f32(depth.init.clear);
                        self.gl.clear_stencil(i32::from(depth.init.stencil));
                        self.gl.clear(all & !load);
                    }
                    if let Some(transfer) = &depth.init.region {
                        let read = colors.region_read.as_ref().expect("prepared transfer framebuffer");
                        self.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(read.raw));
                        for (x, y) in transfer.regions() {
                            self.gl.blit_framebuffer(
                                x.src[0],
                                y.src[0],
                                x.src[1],
                                y.src[1],
                                x.dst[0],
                                y.dst[0],
                                x.dst[1],
                                y.dst[1],
                                all,
                                glow::NEAREST,
                            );
                        }
                    }
                }
                restore();
                return self.executor.check().map_err(FrameError::new);
            }
            self.bind_target(self.full_clip());
            self.gl.clear_color(r, g, b, a);
            let mut attachments = glow::COLOR_BUFFER_BIT;
            if matches!(&self.target, DrawTarget::Window) {
                // glClear respects the write mask, which a preceding color-only draw can leave off.
                self.gl.depth_mask(true);
                self.gl.clear_depth_f32(info.clear_depth());
                attachments |= glow::DEPTH_BUFFER_BIT;
            }
            self.executor.begin_graphics();
            self.gl.clear(attachments);
        }
        self.executor.check().map_err(FrameError::new)
    }
}
/// Exclusively borrowed immediate frame. Drop abandons publication and services already-issued work.
#[must_use = "call finish to observe rendering errors and obtain a completed image"]
pub(crate) struct NativeFrame<'a> {
    /// Keeps abandonment cleanup armed until explicit retirement returns.
    backend: Option<&'a mut GLRenderer>,
    /// Preserve the first native failure even if safe final maintenance also reports a failure.
    error: Option<FrameError>,
}
impl NativeFrame<'_> {
    /// Inject a primary error only after a legitimate clear has issued.
    #[cfg(all(target_arch = "wasm32", any(test, feature = "test-support")))]
    pub(crate) fn inject_primary_error(&mut self) {
        self.error = Some(FrameError::new("earlier draw error"));
    }

    /// Executes only prevalidated immutable native objects at their original painter position.
    pub(crate) fn apply_native(&mut self, block: &PreparedBlock) {
        if self.error.is_some() {
            return;
        }
        let backend = self.backend.as_deref_mut().expect("an active Glow frame owns its backend");
        if let Err(error) = backend.core.current() {
            self.error = Some(FrameError::new(error));
            return;
        }
        backend.bind_target(backend.full_clip());
        let size = Size {
            width: backend.width as i32,
            height: backend.height as i32,
        };
        let offscreen = matches!(&backend.target, DrawTarget::Texture(_));
        if let Err(error) = backend.executor.execute(block, size, size, offscreen) {
            self.error = Some(FrameError::new(error));
        }
    }
}
impl RendererFrame for NativeFrame<'_> {
    type Image = Rc<Image>;
    /// Releases the frame's attachment reference before observing completion.
    /// Issued work retains its own attachment and draw snapshots through its fence.
    fn finish(mut self) -> Result<Option<Rc<Image>>, FrameError> {
        let backend = self.backend.as_deref_mut().expect("an active Glow frame owns its backend");
        let result = match (self.error.take(), std::mem::replace(&mut backend.target, DrawTarget::Window)) {
            (Some(error), _) => Err(error),
            (None, DrawTarget::Window) => Ok(None),
            (None, DrawTarget::Texture(output)) => {
                let resolved = multisample::resolve(&output).map_err(FrameError::new);
                resolved.map(|()| Some(output.image.clone()))
            }
        };
        // Always service issued work and observe context loss, even with a primary draw error.
        let retirement = backend.executor.maintain().map_err(FrameError::new);
        self.backend = None;
        result.and_then(|image| retirement.map(|()| image))
    }
}
impl Drop for NativeFrame<'_> {
    /// Services issued work if the caller abandons the frame or finish unwinds.
    fn drop(&mut self) {
        let Some(backend) = self.backend.take() else { return };
        backend.target = DrawTarget::Window;
        let _ = backend.executor.maintain();
    }
}
impl GLRenderer {
    /// Read a tightly packed RGBA rectangle into test storage. A host PBO
    /// would reinterpret the address as an offset. Skips, row pitch and
    /// alignment could otherwise write beyond the exact caller allocation.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn read_fixture(core: &Core, source: Option<Framebuffer>, x: i32, y: i32, width: i32, height: i32, pixels: &mut [u8]) -> Result<(), String> {
        if neocogi_platform::render::checked_rgba_len(width, height).ok() != Some(pixels.len()) {
            return Err("incorrect fixture read size".into());
        }
        core.current()?;
        let gl = core.dispatch();
        let restore_read = bindings::Framebuffer::Read.save(core)?;
        let restore_pack = bindings::TransferBuffer::Pack.save(core)?;
        let names = [glow::PACK_ALIGNMENT, glow::PACK_ROW_LENGTH, glow::PACK_SKIP_ROWS, glow::PACK_SKIP_PIXELS];
        // SAFETY: the selected live context owns these bindings. Validate
        // the tight packing setup before handing the slice to the driver.
        unsafe {
            let saved = names.map(|name| gl.get_parameter_i32(name));
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, source);
            let selector = gl.get_parameter_i32(glow::READ_BUFFER);
            gl.read_buffer(if source.is_some() { glow::COLOR_ATTACHMENT0 } else { glow::BACK });
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
            for (name, value) in names.into_iter().zip([1, 0, 0, 0]) {
                gl.pixel_store_i32(name, value);
            }
            let setup = core.check_error("configure fixture read");
            if setup.is_ok() {
                gl.read_pixels(x, y, width, height, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(pixels)));
            }
            core.ensure_live()?;
            for (name, value) in names.into_iter().zip(saved) {
                gl.pixel_store_i32(name, value);
            }
            restore_pack();
            gl.read_buffer(selector as u32);
            restore_read();
            setup.and(core.check_error("completed fixture read"))
        }
    }
    /// Apply an already-prepared pass to the default framebuffer.
    pub(crate) fn begin_window(&mut self, info: FrameInfo) -> Result<NativeFrame<'_>, FrameError> {
        self.executor.collect().map_err(FrameError::new)?;
        self.target = DrawTarget::Window;
        if let Err(error) = self.begin(info) {
            self.target = DrawTarget::Window;
            let _ = self.executor.maintain();
            return Err(error);
        }
        Ok(NativeFrame { backend: Some(self), error: None })
    }
    /// Retain the private framebuffer before issuing its clear or load.
    pub(crate) fn begin_output(&mut self, info: FrameInfo, output: Output) -> Result<NativeFrame<'_>, FrameError> {
        let dimensions = info.dimensions();
        if !Rc::ptr_eq(&self.core, &output.state.image.core)
            || output.state.image.size
                != (Size {
                    width: dimensions.width,
                    height: dimensions.height,
                })
        {
            return Err(FrameError::new("incompatible output driver or extent"));
        }
        self.executor.collect().map_err(FrameError::new)?;
        self.executor.retain_target(output.state.clone()).map_err(FrameError::new)?;
        self.target = DrawTarget::Texture(output.state);
        if let Err(error) = self.begin(info) {
            self.executor.cancel_unissued_target();
            self.target = DrawTarget::Window;
            let _ = self.executor.maintain();
            return Err(error);
        }
        Ok(NativeFrame { backend: Some(self), error: None })
    }
}
/// Only logical owners exist before finish. Dropping this value cannot
/// initialize an output, select framebuffer state or issue a command.
///
/// ```compile_fail,E0603
/// use neocogi_platform::gpu::backends::glow::PreparedBlock;
/// ```
#[must_use = "call finish to submit the GL frame and observe errors"]
pub struct GlFrame<'a> {
    backend: &'a mut GLRenderer,
    info: FrameInfo,
    output: Option<Output>,
    replay: DirectPass,
}

impl GlFrame<'_> {
    /// Attach one authenticated test pass before native execution.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn attach_pass(&mut self, block: &Rc<crate::gpu::record::PassCommands<Backend>>) -> Result<(), FrameError> {
        self.replay.attach(
            &self.backend.core,
            replay::size(self.info),
            self.output.as_ref().map(|output| &output.state.target),
            block,
        )
    }

    /// Probe only completed images. The unpublished FBO may already have
    /// retired, so attach the returned immutable image to a new read FBO.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn finish_read<const N: usize>(self, x: i32, y: i32, width: i32, height: i32) -> [u8; N] {
        let core = self.backend.core.clone();
        let image = self.finish().unwrap();
        let read = image.as_deref().map(Output::read_framebuffer).transpose().unwrap();
        let mut pixels = [0; N];
        GLRenderer::read_fixture(&core, read.as_ref().map(|f| f.raw), x, y, width, height, &mut pixels).unwrap();
        pixels
    }
}

impl RendererFrame for GlFrame<'_> {
    type Image = Rc<Image>;

    fn finish(self) -> Result<Option<Rc<Image>>, FrameError> {
        let Self { backend, info, output, replay } = self;
        let commands = replay.commands()?;
        backend.executor.collect()?;
        if output.is_none() && backend.core.drawable_size()? != replay::size(info) {
            return Err(FrameError::window_retry("GL drawable changed before issue"));
        }
        backend.begin_batch(output.is_none(), crate::gpu::backends::Delivery::Synchronous)?;
        let result = (|| {
            let commands = backend.prepare_plan(1, &mut Default::default(), |renderer| {
                commands
                    .map(|pass| {
                        renderer
                            .prepare_pass_block(pass, output.as_ref(), &[])
                            .map_err(|e| crate::gpu::abi::RenderError::from(FrameError::new(e)))
                    })
                    .transpose()
            })?;
            let mut issued = match output {
                None => backend.begin_window(info)?,
                Some(output) => backend.begin_output(info, output)?,
            };
            if let Some(command) = &commands {
                issued.apply_native(command);
            }
            issued.finish()
        })();
        let cleanup = backend.end_batch().map_err(FrameError::new);
        result.and_then(|image| cleanup.map(|()| image))
    }
}

impl RendererBackend for GLRenderer {
    type Image = Rc<Image>;
    type Output = Output;
    type Frame<'a> = GlFrame<'a>;
    fn frame(&mut self, info: FrameInfo) -> Result<GlFrame<'_>, FrameError> {
        self.core.ensure_live()?;
        Ok(GlFrame {
            backend: self,
            info,
            output: None,
            replay: DirectPass::default(),
        })
    }

    fn create_render_texture(&mut self, size: Size) -> Result<Output, TextureError> {
        neocogi_platform::render::checked_rgba_len(size.width, size.height)?;
        self.executor.maintain().map_err(TextureError::backend)?;
        // The image stays inaccessible in the single-use Output until the complete host clear.
        let image = self.executor.create_image(size, glow::RGBA8, None, false).map_err(TextureError::backend)?;
        let gl = self.gl.clone();
        let core = self.core.clone();
        // SAFETY: The matching current context owns both the guarded framebuffer and image.
        let framebuffer = unsafe {
            let cleanup = core.clone();
            let framebuffer = ResourceGuard::new(gl.create_framebuffer().map_err(TextureError::backend)?, move |raw| {
                if cleanup.for_drop() {
                    cleanup.dispatch().delete_framebuffer(raw);
                }
            });
            let restore = bindings::Framebuffer::Draw.save(&core).map_err(TextureError::backend)?;
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(*framebuffer.get()));
            gl.framebuffer_texture_2d(glow::DRAW_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(image.raw), 0);
            #[cfg(test)]
            if std::mem::take(&mut self.incomplete_output) {
                gl.framebuffer_texture_2d(glow::DRAW_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, None, 0);
            }
            gl.draw_buffers(&[glow::COLOR_ATTACHMENT0]);
            let status = gl.check_framebuffer_status(glow::DRAW_FRAMEBUFFER);
            restore();
            core.check_error("attach output image").map_err(TextureError::backend)?;
            if status != glow::FRAMEBUFFER_COMPLETE {
                return Err(TextureError::backend(format!("incomplete output framebuffer: 0x{status:04x}")));
            }
            framebuffer.into_inner()
        };
        Ok(Output {
            state: Rc::new(OutputState {
                #[cfg(any(test, feature = "test-support"))]
                target: replay::identity::<Backend>(&image.core, &image),
                colors: None,
                allocation: FramebufferAllocation {
                    core,
                    raw: framebuffer,
                    multisample: None,
                },
                image,
            }),
        })
    }
    fn texture_frame(&mut self, info: FrameInfo, output: Output) -> Result<GlFrame<'_>, FrameError> {
        self.core.ensure_live()?;
        if !Rc::ptr_eq(&self.core, &output.state.image.core) || output.state.image.size != replay::size(info) {
            return Err(FrameError::new("incompatible output driver or extent"));
        }
        Ok(GlFrame {
            backend: self,
            info,
            output: Some(output),
            replay: DirectPass::default(),
        })
    }
    fn maintain(&mut self) -> Result<(), FrameError> {
        #[cfg(all(test, feature = "glow"))]
        if std::mem::take(&mut self.reject_retirement) {
            return Err(FrameError::new("injected retirement failure"));
        }
        self.executor.maintain().map_err(FrameError::new)
    }
    fn create_texture(&mut self, size: Size, pixels: Option<&[u8]>) -> Result<Rc<Image>, TextureError> {
        match pixels {
            Some(pixels) => ImageSource {
                width: size.width,
                height: size.height,
                pixels,
            }
            .validate()?,
            None => {
                neocogi_platform::render::checked_rgba_len(size.width, size.height)?;
            }
        }
        // Observe completed uploads before admitting another image.
        self.executor.maintain().map_err(TextureError::backend)?;
        self.executor.create_image(size, glow::RGBA8, pixels, true).map_err(TextureError::backend)
    }
}

/// Compiles and links a GL program from vertex/fragment shader sources.
fn create_program(core: &Core, vertex_shader_source: &str, fragment_shader_source: &str, capture: Option<&feedback::Varyings>) -> Result<Program, io::Error> {
    let gl = core.dispatch();
    // SAFETY: creation begins on the selected generation. A guard can
    // run after another guard or terminal failure, so it selects again.
    unsafe {
        // Program and shader guards cover allocation errors, compile/link errors, and unwinding.
        // Handles leave these guards only after a successful link.
        let program = ResourceGuard::new(gl.create_program().map_err(io::Error::other)?, |program| {
            if core.for_drop() {
                gl.delete_program(program);
            }
        });

        let shader_sources = [(glow::VERTEX_SHADER, vertex_shader_source), (glow::FRAGMENT_SHADER, fragment_shader_source)];

        let mut shaders = Vec::with_capacity(shader_sources.len());

        // Compile both stages first so we can bail out with a useful shader log if needed.
        for (shader_type, shader_source) in shader_sources.iter() {
            let shader = ResourceGuard::new(gl.create_shader(*shader_type).map_err(io::Error::other)?, |shader| {
                if core.for_drop() {
                    gl.delete_shader(shader);
                }
            });
            gl.shader_source(*shader.get(), shader_source);
            gl.compile_shader(*shader.get());
            if !gl.get_shader_compile_status(*shader.get()) {
                core.check_error("compile shader").map_err(io::Error::other)?;
                return Err(io::Error::other(gl.get_shader_info_log(*shader.get())));
            }
            gl.attach_shader(*program.get(), *shader.get());
            shaders.push(shader);
        }

        // Link once both stages compiled successfully.
        if let Some(link) = capture {
            link.bind(gl, *program.get());
        }
        gl.link_program(*program.get());
        if !gl.get_program_link_status(*program.get()) {
            core.check_error("link program").map_err(io::Error::other)?;
            return Err(io::Error::other(gl.get_program_info_log(*program.get())));
        }

        if let Some(link) = capture {
            link.verify(gl, *program.get())?;
        }
        for shader in shaders {
            core.ensure_live().map_err(io::Error::other)?;
            let shader = shader.into_inner();
            gl.detach_shader(*program.get(), shader);
            gl.delete_shader(shader);
        }

        core.check_error("link program").map_err(io::Error::other)?;
        Ok(program.into_inner())
    }
}

mod shader_adapter;
