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
#[cfg(feature = "extended-rendering")]
mod bindings;
#[cfg(feature = "extended-rendering")]
mod completion;
#[cfg(feature = "extended-rendering")]
mod multisample;
#[cfg(feature = "extended-rendering")]
pub(crate) use completion::CompletionFence;
#[cfg(feature = "extended-rendering")]
mod feedback;
#[cfg(feature = "extended-rendering")]
mod queries;
#[cfg(feature = "extended-rendering")]
pub(crate) use queries::QueryPool;
mod generic;
pub use generic::{Backend, PreparedBlock};
use std::{
    io,
    ops::Deref,
    rc::Rc,
    sync::mpsc::{Sender, SendError},
};
use glow::*;
use neocogi_platform::render::{prelude::*, abi::Size};
use crate::gpu::resource::BackingCharge;
use crate::gpu::resource_guard::ResourceGuard;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) use tests::{WaitOverride, read_image};

/// One bounded read-only chunk shared by allocation-only storage initialization.
static ZERO_BYTES: [u8; 64 * 1024] = [0; 64 * 1024];

/// Self-contained owned pixels. Queued retirement never carries a sender or source version.
pub struct ImageAllocation {
    /// Actual compatible physical context lifetime.
    core: Rc<Core>,
    /// Keep the host's canonical format with the immutable native storage.
    #[cfg(feature = "extended-rendering")]
    format: crate::gpu::abi::GpuTextureFormat,
    /// Bind the same target during allocation, refresh and drawing.
    target: u32,
    /// Exactly one native image name.
    raw: Texture,
    /// Immutable admitted extent of this same allocation.
    size: Size,
    /// Generic storage charge; ordinary images/import-use receipts have distinct owners.
    _charge: Option<BackingCharge>,
}
impl Drop for ImageAllocation {
    fn drop(&mut self) {
        if self.core.for_drop() {
            // SAFETY: The actual owning physical context was selected before native destruction.
            unsafe { self.core.dispatch().delete_texture(self.raw) };
        }
    }
}
/// Shared initialized native image backing; last wrapper release signals the existing driver.
/// An unpublished output keeps this private until successful frame completion.
pub struct Image {
    /// Output attachments may retain this sender-free allocation independently of sampling wrappers.
    allocation: Rc<ImageAllocation>,
    /// Only the notifying wrapper retains a producer; the core and payload never do.
    retired: Sender<generic::Retirement>,
}
impl Deref for Image {
    type Target = ImageAllocation;
    fn deref(&self) -> &ImageAllocation {
        &self.allocation
    }
}
impl Drop for Image {
    fn drop(&mut self) {
        if let Err(SendError(retired)) = self.retired.send(generic::Retirement::Image(self.allocation.clone())) {
            drop(retired);
        }
    }
}
/// Owned attachment packet; it retains only raw allocation lifetime, never a notifying image wrapper.
pub(in crate::gpu::backends::glow) struct FramebufferAllocation {
    /// Parent context selected for this framebuffer's destruction.
    core: Rc<Core>,
    /// One framebuffer name, no public target-selector API.
    raw: Framebuffer,
    /// Pixels outlive attachment destruction even when sampling/retirement owners overlap.
    _image: Rc<ImageAllocation>,
    /// Additional raw image owners outlive deletion of a sparse framebuffer.
    #[cfg(feature = "extended-rendering")]
    _colors: crate::gpu::blit::Images<ImageAllocation>,
    /// Keep the raw depth allocation until its FBO is destroyed.
    #[cfg(feature = "extended-rendering")]
    _depth: Option<Rc<ImageAllocation>>,
    /// Optional renderbuffers and their separate draw framebuffer.
    #[cfg(feature = "extended-rendering")]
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
    /// Immutable image can be published only by successful frame finish.
    image: Rc<Image>,
    /// Sparse outputs and the individual read framebuffers for Load.
    #[cfg(feature = "extended-rendering")]
    colors: Option<MultiColor>,
    /// Taken exactly once by final target destruction; packet owns real allocation dependencies.
    allocation: Option<FramebufferAllocation>,
    /// Notifier remains outside the actual owned attachment packet.
    retired: Sender<generic::Retirement>,
}
/// GLES blits to every enabled draw buffer. Per-slot preservation therefore
/// uses a separate source FBO and temporarily enables exactly one destination.
#[cfg(feature = "extended-rendering")]
struct MultiColor {
    /// The pass retains the old and new image owners until retirement.
    set: crate::gpu::blit::AttachmentSet<Image>,
    /// Only slots with Load allocate a read framebuffer.
    reads: crate::gpu::blit::Colors<FramebufferAllocation>,
    /// The depth source has no color read buffer.
    depth_read: Option<FramebufferAllocation>,
    /// Independent source for a regional transfer after preserving the destination.
    region_read: Option<FramebufferAllocation>,
}

/// GL draw-buffer index i must name COLOR_ATTACHMENTi or NONE.
#[cfg(feature = "extended-rendering")]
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
    /// An active shared target always owns its attachment; only final Drop can take it.
    fn framebuffer(&self) -> Framebuffer {
        let allocation = self.allocation.as_ref().expect("live output attachment");
        #[cfg(feature = "extended-rendering")]
        if let Some(raster) = &allocation.multisample {
            return raster.raw;
        }
        allocation.raw
    }
}
impl Drop for OutputState {
    fn drop(&mut self) {
        #[cfg(feature = "extended-rendering")]
        for read in self
            .colors
            .take()
            .into_iter()
            .flat_map(|colors| colors.reads.into_iter().flatten().chain(colors.depth_read).chain(colors.region_read))
        {
            if let Err(SendError(packet)) = self.retired.send(generic::Retirement::Framebuffer(read)) {
                drop(packet);
            }
        }
        if let Some(allocation) = self.allocation.take()
            && let Err(SendError(retired)) = self.retired.send(generic::Retirement::Framebuffer(allocation))
        {
            drop(retired);
        }
    }
}
/// Single-use unpublished destination. Consuming it prevents rewriting an already returned image.
pub struct Output {
    /// Only native work can clone the attachment owner; callers receive no mutable pixels.
    state: Rc<OutputState>,
}
/// Packed depth/stencil storage must bind both aspects at the same time.
#[cfg(feature = "extended-rendering")]
fn attachment_point(image: &Image) -> u32 {
    use crate::gpu::abi::GpuTextureClass;
    match image.format.info().expect("validated attachment").class {
        GpuTextureClass::Depth => glow::DEPTH_ATTACHMENT,
        GpuTextureClass::DepthStencil => glow::DEPTH_STENCIL_ATTACHMENT,
        _ => glow::COLOR_ATTACHMENT0,
    }
}
#[cfg(feature = "extended-rendering")]
impl Output {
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
                _image: previous.allocation.clone(),
                _colors: Default::default(),
                #[cfg(feature = "extended-rendering")]
                _depth: None,
                #[cfg(feature = "extended-rendering")]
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
    #[cfg(all(test, feature = "extended-rendering", feature = "glow"))]
    pub(crate) reject_capture: bool,
    /// Test admission ordering before the private blit group takes any charges.
    #[cfg(all(test, feature = "extended-rendering", feature = "glow"))]
    pub(crate) reject_retirement: bool,
    /// Exclusive current target; only this native implementation constructs it.
    target: DrawTarget,
    /// Prepared/completed work plus the one retirement receiver belong to this existing driver.
    generic: generic::Executor,
}
impl GLRenderer {
    /// An offscreen transfer may now draw as well as copy. Restore the
    /// host's draw framebuffer after the last command even if setup or
    /// finish fails. The read framebuffer is restored by each Load.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn render_offscreen(&mut self, info: FrameInfo, output: Output, blocks: &[PreparedBlock]) -> Result<Option<Rc<Image>>, FrameError> {
        let core = self.core.clone();
        core.current().map_err(FrameError::new)?;
        let restore = bindings::Framebuffer::Draw.save(&core).map_err(FrameError::new)?;
        let result = (|| {
            let mut frame = self.texture_frame(info, output)?;
            for block in blocks {
                frame.execute_block(block);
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
        let generic = generic::Executor::new(core.clone());
        Self {
            gl,
            core,
            width,
            height,
            #[cfg(test)]
            incomplete_output: false,
            #[cfg(test)]
            fail_begin: false,
            #[cfg(all(test, feature = "extended-rendering", feature = "glow"))]
            reject_capture: false,
            #[cfg(all(test, feature = "extended-rendering", feature = "glow"))]
            reject_retirement: false,
            target: DrawTarget::Window,
            generic,
        }
    }
    /// Shares hardware lifetime without rendering/submission or input authority.
    pub fn core(&self) -> Rc<Core> {
        self.core.clone()
    }
    /// Borrow the physical owner without adding a second core to the device.
    pub(crate) fn core_ref(&self) -> &Rc<Core> {
        &self.core
    }
    /// Native supported entries reselect the physical context after foreign activity or late drops.
    pub fn make_current(&self) -> Result<(), String> {
        self.core.current()
    }
    /// Query the default framebuffer rather than any previously bound FBO.
    /// The browser may select multisampling independently of the window size.
    #[cfg(feature = "extended-rendering")]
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
    /// Realizes exact immutable objects, checking driver ownership even for empty/clear-only blocks.
    pub fn prepare_block(&mut self, block: &crate::gpu::record::Block<Backend>, offscreen: bool) -> Result<PreparedBlock, String> {
        self.generic.prepare(block, offscreen)
    }
    /// Destroy only packets whose final native owner has gone away.
    pub(crate) fn drain_released(&mut self) -> Result<bool, String> {
        let released = self.generic.drain();
        if released {
            // Destructors cannot return the provider's selection failure.
            self.core.ensure_live()?;
        }
        Ok(released)
    }
    /// Reserve capacity before publishing a new buffer or geometry.
    pub(crate) fn reserve_linear(&mut self, source: &crate::gpu::resource::BufferVersion<Backend>) -> std::result::Result<(), String> {
        self.generic.reserve_buffer(source)
    }
    /// Prepare the exact destination version, retaining uploads under the
    /// same completion rules as ordinary resource initialization.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn prepare_transfer_buffer(&mut self, source: &crate::gpu::resource::BufferVersion<Backend>) -> std::result::Result<(), String> {
        self.generic.prepare_transfer_buffer(source)
    }
    /// Prepares an owned imported image without acquiring or clearing any target.
    pub fn prepare_texture(&mut self, source: Rc<crate::gpu::resource::TextureVersion<Backend>>) -> Result<(), String> {
        self.generic.prepare_texture(source)
    }
    /// Build the complete sparse framebuffer before issuing clears or draws.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn create_attachments(&mut self, size: Size, init: crate::gpu::blit::PassInit<Image>) -> Result<Output, String> {
        self.generic.maintain()?;
        let (image, set) = crate::gpu::blit::AttachmentSet::new(init, |format, _| self.generic.color_image(size, format))?;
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
            _image: image.allocation.clone(),
            multisample,
            _depth: set.depth.as_ref().map(|d| d.image.allocation.clone()),
            _colors: set.images.each_ref().map(|image| image.as_ref().map(|v| v.allocation.clone())),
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
        self.generic.check()?;
        if status != glow::FRAMEBUFFER_COMPLETE {
            return Err(format!("incomplete color framebuffer: 0x{status:04x}"));
        }
        Ok(Output {
            state: Rc::new(OutputState {
                image,
                colors: Some(MultiColor { set, reads, depth_read, region_read }),
                allocation: Some(allocation),
                retired: self.generic.sender(),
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
                    #[cfg(feature = "extended-rendering")]
                    if let Some(colors) = &output.colors {
                        self.gl.draw_buffers(&draw_buffers(colors.set.mask()));
                    } else {
                        self.gl.draw_buffers(&[glow::COLOR_ATTACHMENT0]);
                    }
                    #[cfg(not(feature = "extended-rendering"))]
                    self.gl.draw_buffers(&[glow::COLOR_ATTACHMENT0]);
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
        // Selecting the unit precedes binding a texture. A stale unpack buffer would reinterpret
        // a CPU slice as a buffer offset; stale strides/skips would change its addressed byte range.
        unsafe {
            gl.active_texture(glow::TEXTURE0);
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
        self.generic.begin_array().map_err(FrameError::new)?;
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
            #[cfg(feature = "extended-rendering")]
            if let DrawTarget::Texture(output) = &self.target
                && let Some(colors) = &output.colors
            {
                let restore = bindings::Framebuffer::Read.save(&self.core).map_err(FrameError::new)?;
                self.bind_target(self.full_clip());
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
                return self.generic.check().map_err(FrameError::new);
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
            self.gl.clear(attachments);
        }
        self.generic.check().map_err(FrameError::new)
    }
}
/// Exclusively borrowed immediate frame. Drop abandons publication and services already-issued work.
#[must_use = "call finish to observe rendering errors and obtain a completed image"]
pub struct GlFrame<'a> {
    /// Keeps abandonment cleanup armed until explicit retirement returns.
    backend: Option<&'a mut GLRenderer>,
    /// Preserve the first native failure even if safe final maintenance also reports a failure.
    error: Option<FrameError>,
}
impl GlFrame<'_> {
    /// Executes only prevalidated immutable native objects at their original painter position.
    pub fn execute_block(&mut self, block: &PreparedBlock) {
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
        if let Err(error) = backend.generic.execute(block, size, size, offscreen) {
            self.error = Some(FrameError::new(error));
        }
    }
}
impl RendererFrame for GlFrame<'_> {
    type Image = Rc<Image>;
    /// Releases the frame's attachment reference before observing completion.
    /// Issued work retains its own attachment and draw snapshots through its fence.
    fn finish(mut self) -> Result<Option<Rc<Image>>, FrameError> {
        let backend = self.backend.as_deref_mut().expect("an active Glow frame owns its backend");
        let result = match (self.error.take(), std::mem::replace(&mut backend.target, DrawTarget::Window)) {
            (Some(error), _) => Err(error),
            (None, DrawTarget::Window) => Ok(None),
            (None, DrawTarget::Texture(output)) => {
                #[cfg(feature = "extended-rendering")]
                let resolved = multisample::resolve(&output).map_err(FrameError::new);
                #[cfg(not(feature = "extended-rendering"))]
                let resolved: Result<(), FrameError> = Ok(());
                resolved.map(|()| Some(output.image.clone()))
            }
        };
        // Always service issued work and observe context loss, even with a primary draw error.
        let retirement = backend.generic.maintain().map_err(FrameError::new);
        self.backend = None;
        result.and_then(|image| retirement.map(|()| image))
    }
}
impl Drop for GlFrame<'_> {
    /// Services issued work if the caller abandons the frame or finish unwinds.
    fn drop(&mut self) {
        let Some(backend) = self.backend.take() else { return };
        backend.target = DrawTarget::Window;
        let _ = backend.generic.maintain();
    }
}
impl RendererBackend for GLRenderer {
    type Image = Rc<Image>;
    type Output = Output;
    type Frame<'a> = GlFrame<'a>;
    fn frame(&mut self, info: FrameInfo) -> Result<GlFrame<'_>, FrameError> {
        self.generic.collect().map_err(FrameError::new)?;
        self.target = DrawTarget::Window;
        if let Err(error) = self.begin(info) {
            self.target = DrawTarget::Window;
            let _ = self.generic.maintain();
            return Err(error);
        }
        Ok(GlFrame { backend: Some(self), error: None })
    }
    fn create_render_texture(&mut self, size: Size) -> Result<Output, TextureError> {
        neocogi_platform::render::checked_rgba_len(size.width, size.height)?;
        self.generic.maintain().map_err(TextureError::backend)?;
        // The image stays inaccessible in the single-use Output until the complete host clear.
        let image = self.generic.create_image(size, glow::RGBA8, None, None, false).map_err(TextureError::backend)?;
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
            #[cfg(feature = "extended-rendering")]
            let restore = bindings::Framebuffer::Draw.save(&core).map_err(TextureError::backend)?;
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(*framebuffer.get()));
            gl.framebuffer_texture_2d(glow::DRAW_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(image.raw), 0);
            #[cfg(test)]
            if std::mem::take(&mut self.incomplete_output) {
                gl.framebuffer_texture_2d(glow::DRAW_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, None, 0);
            }
            gl.draw_buffers(&[glow::COLOR_ATTACHMENT0]);
            let status = gl.check_framebuffer_status(glow::DRAW_FRAMEBUFFER);
            #[cfg(feature = "extended-rendering")]
            restore();
            #[cfg(not(feature = "extended-rendering"))]
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
            if status != glow::FRAMEBUFFER_COMPLETE {
                return Err(TextureError::backend(format!("incomplete output framebuffer: 0x{status:04x}")));
            }
            framebuffer.into_inner()
        };
        Ok(Output {
            state: Rc::new(OutputState {
                #[cfg(feature = "extended-rendering")]
                colors: None,
                allocation: Some(FramebufferAllocation {
                    core,
                    raw: framebuffer,
                    _image: image.allocation.clone(),
                    #[cfg(feature = "extended-rendering")]
                    _colors: Default::default(),
                    #[cfg(feature = "extended-rendering")]
                    _depth: None,
                    #[cfg(feature = "extended-rendering")]
                    multisample: None,
                }),
                image,
                retired: self.generic.sender(),
            }),
        })
    }
    fn texture_frame(&mut self, info: FrameInfo, output: Output) -> Result<GlFrame<'_>, FrameError> {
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
        self.generic.collect().map_err(FrameError::new)?;
        self.generic.retain_target(output.state.clone()).map_err(FrameError::new)?;
        self.target = DrawTarget::Texture(output.state);
        if let Err(error) = self.begin(info) {
            self.target = DrawTarget::Window;
            let _ = self.generic.maintain();
            return Err(error);
        }
        Ok(GlFrame { backend: Some(self), error: None })
    }
    fn maintain(&mut self) -> Result<(), FrameError> {
        #[cfg(all(test, feature = "extended-rendering", feature = "glow"))]
        if std::mem::take(&mut self.reject_retirement) {
            return Err(FrameError::new("injected retirement failure"));
        }
        self.generic.maintain().map_err(FrameError::new)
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
        // Independent image admission can reclaim idle packets before allocating new native storage.
        self.generic.maintain().map_err(TextureError::backend)?;
        self.generic.create_image(size, glow::RGBA8, pixels, None, true).map_err(TextureError::backend)
    }
}

/// Compiles and links a GL program from vertex/fragment shader sources.
fn create_program(
    gl: &glow::Context,
    vertex_shader_source: &str,
    fragment_shader_source: &str,
    #[cfg(feature = "extended-rendering")] capture: Option<&feedback::Varyings>,
) -> Result<Program, io::Error> {
    unsafe {
        // Program and shader guards cover allocation errors, compile/link errors, and unwinding.
        // Handles leave these guards only after a successful link.
        let program = ResourceGuard::new(gl.create_program().map_err(io::Error::other)?, |program| gl.delete_program(program));

        let shader_sources = [(glow::VERTEX_SHADER, vertex_shader_source), (glow::FRAGMENT_SHADER, fragment_shader_source)];

        let mut shaders = Vec::with_capacity(shader_sources.len());

        // Compile both stages first so we can bail out with a useful shader log if needed.
        for (shader_type, shader_source) in shader_sources.iter() {
            let shader = ResourceGuard::new(gl.create_shader(*shader_type).map_err(io::Error::other)?, |shader| gl.delete_shader(shader));
            gl.shader_source(*shader.get(), shader_source);
            gl.compile_shader(*shader.get());
            if !gl.get_shader_compile_status(*shader.get()) {
                return Err(io::Error::other(gl.get_shader_info_log(*shader.get())));
            }
            gl.attach_shader(*program.get(), *shader.get());
            shaders.push(shader);
        }

        // Link once both stages compiled successfully.
        #[cfg(feature = "extended-rendering")]
        if let Some(link) = capture {
            link.bind(gl, *program.get());
        }
        gl.link_program(*program.get());
        if !gl.get_program_link_status(*program.get()) {
            return Err(io::Error::other(gl.get_program_info_log(*program.get())));
        }

        #[cfg(feature = "extended-rendering")]
        if let Some(link) = capture {
            link.verify(gl, *program.get())?;
        }
        for shader in shaders {
            let shader = shader.into_inner();
            gl.detach_shader(*program.get(), shader);
            gl.delete_shader(shader);
        }

        Ok(program.into_inner())
    }
}

mod shader_adapter;
