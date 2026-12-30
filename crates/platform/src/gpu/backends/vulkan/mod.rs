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
// -----------------------------------------------------------------------------
//
//! Vulkan native targets, immutable images and generic command execution.
//!
//! Window and private offscreen passes share the generic executor. Preparatory uploads
//! and submitted blocks retain typed native owners through completion. GFX owns all UI
//! shaders, vertex layouts, atlas selection and batching.

use std::{
    rc::Rc,
    sync::mpsc::{Sender, SendError},
};
use neocogi_platform::render::abi::{RenderError, Size};

use ash::{khr, vk, Entry};
use neocogi_platform::render::prelude::*;
use crate::gpu::{native_window::NativeWindow, attachment::OpenError};

use crate::gpu::resource_guard::ResourceGuard;

mod completion;
pub(crate) use completion::CompletionFence;
mod queries;
pub(crate) use queries::QueryPool;
mod dispatch;
mod generic;
mod offscreen;
mod pass;
pub use generic::{Backend, Core, Texture as Image, PreparedBlock};
#[cfg(test)]
use crate::gpu::sampled_fixture as sampled;
#[cfg(test)]
pub(crate) mod surface_tests;

type Result<T> = std::result::Result<T, String>;
type Surface = khr::surface::Instance;
type Swapchain = khr::swapchain::Device;

/// Shared physical presentation observation. It owns a live surface and its
/// parents, without retaining submission state, a swapchain generation or input routing.
pub(crate) struct SurfaceObserver {
    /// Keeps the instance alive through surface destruction and tracks device loss.
    core: Rc<Core>,
    /// Surface query and destruction are scoped to this instance.
    loader: Surface,
    /// The single surface used by all generations of the window's swapchain.
    raw: vk::SurfaceKHR,
    /// The selected physical device determines this surface's capabilities.
    physical: vk::PhysicalDevice,
    /// Ownership keeps the native display and window live.
    window: NativeWindow,
    /// Once reported lost, this surface may never be used again.
    lost: std::cell::Cell<bool>,
}

impl SurfaceObserver {
    /// Reads the latest WSI extent while the renderer may be detached from its device facade.
    pub(crate) fn size(&self) -> Result<Size> {
        let (_, extent) = self.select()?;
        Self::extent_size(extent)
    }

    /// Keep both observation and swapchain admission in platform pixel units.
    fn extent_size(extent: vk::Extent2D) -> Result<Size> {
        Ok(Size {
            width: i32::try_from(extent.width).map_err(|_| "Vulkan drawable width exceeds the platform range")?,
            height: i32::try_from(extent.height).map_err(|_| "Vulkan drawable height exceeds the platform range")?,
        })
    }

    /// A single capability observation supplies both extent admission and construction.
    fn select(&self) -> Result<(vk::SurfaceCapabilitiesKHR, vk::Extent2D)> {
        self.observe().map_err(|error| crate::render::abi::RenderError::from(error).message)
    }

    /// Preserve failed host calls during initial setup. Reobserve the
    /// physical extent after device creation, which can take many frames.
    fn observe(&self) -> std::result::Result<(vk::SurfaceCapabilitiesKHR, vk::Extent2D), OpenError> {
        let caps = self.capabilities()?;
        let Size { width, height } = self.window.size()?;
        Ok((caps, VulkanContext::choose_extent(&caps, width as u32, height as u32)))
    }

    /// Surface and physical device share a live instance and native window.
    fn capabilities(&self) -> Result<vk::SurfaceCapabilitiesKHR> {
        self.core.check()?;
        if self.lost.get() {
            return Err("Vulkan surface is lost; recreate the window".into());
        }
        // SAFETY: The retained context parents the physical device and this surface.
        let caps = unsafe { self.loader.get_physical_device_surface_capabilities(self.physical, self.raw) }
            .map_err(|error| self.failure("get_surface_capabilities", error))?;
        #[cfg(test)]
        let caps = surface_tests::observe_capabilities(caps);
        Ok(caps)
    }

    /// Distinguishes terminal surface loss from transient swapchain invalidation.
    fn failure(&self, operation: &str, error: vk::Result) -> String {
        if error == vk::Result::ERROR_SURFACE_LOST_KHR {
            self.lost.set(true);
        }
        self.core.failure(operation, error)
    }

    /// Latches the normal surface-loss result without destroying a surface in use by the fixture.
    #[cfg(test)]
    pub(crate) fn inject_surface_loss(&self) {
        self.failure("injected surface loss", vk::Result::ERROR_SURFACE_LOST_KHR);
    }
}

impl Drop for SurfaceObserver {
    fn drop(&mut self) {
        // SAFETY: VulkanContext destroys all swapchains before dropping this owner.
        // The instance and native window stay live throughout this call.
        unsafe { self.loader.destroy_surface(self.raw, None) };
    }
}

/// A frame can finish synchronization even if the display rejected the presentation.
enum PresentOutcome {
    /// The display engine accepted the request, even if the swapchain was suboptimal.
    Accepted,
    /// WSI rejected this frame and recovery released the old synchronization ownership.
    Rejected,
}

/// Native swapchain image and synchronization slot acquired before display-list execution.
struct AcquiredVulkanFrame {
    /// Frame-in-flight slot whose acquire semaphore was signaled for this image.
    frame: usize,
    /// Swapchain image that must either be submitted and presented or make the context fatal.
    image_index: u32,
    /// Whether acquisition reported that the swapchain should be rebuilt after presentation.
    suboptimal: bool,
}

/// Which target the borrowed frame will finish against.
enum FrameTarget {
    /// The selected generation is ready. Open Rust frames reobserve the surface at finish
    /// because callers can resize the window while holding the frame.
    Window { reobserve_extent: bool },
    /// Device images are selected without touching any swapchain synchronization slot.
    Texture(Rc<OutputState>),
}

/// Readiness of complete presentation storage and the active acquired-image lifecycle.
///
/// Complete presentation storage is required before preparation or acquisition.
/// A successful acquire signals a binary semaphore and removes one image from the presentation
/// engine. If any later record, submit, or present step fails, neither that semaphore nor that image
/// can be blindly reused. The fatal state deliberately disables later frames instead of attempting
/// a partial synchronization repair whose correctness would depend on how far the driver progressed.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
enum PresentationState {
    /// No acquired image or signaled acquire semaphore is outstanding.
    #[default]
    Ready,
    /// One [`AcquiredVulkanFrame`] must complete through graphics submission and presentation.
    Acquired,
    /// Failed destructive reconstruction or abandoned synchronization forbids native reuse.
    Unavailable,
}

impl PresentationState {
    /// Rejects acquisition unless every earlier image and semaphore completed normally.
    fn ensure_ready(self) -> Result<()> {
        match self {
            Self::Ready => Ok(()),
            Self::Acquired => Err(String::from("cannot acquire a second Vulkan frame while one is outstanding")),
            Self::Unavailable => Err(String::from("cannot acquire a Vulkan frame after an earlier native lifecycle failed")),
        }
    }

    /// Records that swapchain acquisition succeeded and its synchronization objects are now live.
    fn acquire_succeeded(&mut self) -> Result<()> {
        match self {
            Self::Ready => {
                // Only a ready context can publish a new acquired-frame token.
                *self = Self::Acquired;
                Ok(())
            }
            Self::Acquired => Err(String::from("cannot acquire a second Vulkan frame while one is outstanding")),
            Self::Unavailable => Err(String::from("cannot acquire a Vulkan frame after an earlier native lifecycle failed")),
        }
    }

    /// Commits a successful acquired frame or permanently latches any post-acquire failure.
    fn finish<T>(&mut self, result: Result<T>) -> Result<T> {
        match (*self, result) {
            (Self::Acquired, Ok(value)) => {
                *self = Self::Ready;
                Ok(value)
            }
            (Self::Acquired | Self::Unavailable, Err(error)) => {
                // A failed swapchain rebuild may have already set Unavailable. Preserve its error.
                *self = Self::Unavailable;
                Err(error)
            }
            (Self::Ready, _) | (Self::Unavailable, Ok(_)) => {
                *self = Self::Unavailable;
                Err("invalid Vulkan presentation state at frame completion".into())
            }
        }
    }

    /// Disable presentation if unwinding interrupts completion of an acquired frame.
    fn abandon(&mut self) {
        // A panic can occur after native commands have been recorded. Treat it exactly like an
        // explicit error so unwinding cannot make the same slot available again.
        if *self == Self::Acquired {
            *self = Self::Unavailable;
        }
    }

    /// Returns whether later rendering must remain disabled.
    fn is_unavailable(self) -> bool {
        self == Self::Unavailable
    }
}

/// Actual reconstruction boundaries exercised by native tests, absent from production.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RebuildPoint {
    /// Before waiting on the old generation.
    WaitIdle,
    /// After the old generation has been destroyed.
    Teardown,
    /// New swapchain and extent are installed, dependent storage is still missing.
    Swapchain,
    /// Guarded presentation semaphore prefix.
    PresentSemaphore(usize),
    /// Guarded image-view prefix.
    View(usize),
    /// Guarded depth-image prefix.
    Depth(usize),
    /// A new render pass exists, but framebuffers are not published.
    RenderPass,
    /// Guarded framebuffer prefix.
    Framebuffer(usize),
    /// Complete command storage exists, immediately before readiness publication.
    Commands,
}

/// Vulkan presentation and texture ownership with one validated generic graphics executor.
/// Prepared commands never expose the device, render pass or command buffer to callers.
pub struct VulkanRenderer {
    /// Generic caches and completion owners drop before context-owned fences and presentation.
    generic: generic::Executor,
    /// Independent image submission state is destroyed before its logical device.
    offscreen: Option<offscreen::Offscreen>,
    /// Native Vulkan state owned exclusively by the backend.
    context: VulkanContext,
    /// Realized generic blocks in painter order, with no UI-specific commands.
    commands: Vec<PreparedBlock>,
    /// Color cleared at the beginning of the shared graphics render pass.
    clear_color: [f32; 4],
    /// Normalized value passed to the next window depth load operation.
    clear_depth: f32,
    /// Logical microui frame width used when scaling application rectangles.
    width: u32,
    /// Logical microui frame height used when scaling application rectangles.
    height: u32,
}

/// Raw window copies preserve stored bytes in either RGBA or BGRA order.
fn presentation_bgra(format: vk::Format) -> Option<bool> {
    match format {
        vk::Format::R8G8B8A8_UNORM | vk::Format::R8G8B8A8_SRGB => Some(false),
        vk::Format::B8G8R8A8_UNORM | vk::Format::B8G8R8A8_SRGB => Some(true),
        _ => None,
    }
}

/// A private allocation reserved before acquisition. After issue the
/// frame fence and public receipt each retain their own reference.
pub(crate) struct Capture<'a> {
    /// Host-visible copy destination, never reused for a later frame.
    pixels: Rc<generic::readback::Readback>,
    /// Independent queue proof reserved before any native issue.
    fence: completion::ReservedFence,
    /// The result stays private until presentation and retirement succeed.
    output: &'a mut Option<CompletionFence>,
}

/// The same format table controls admission and public presentation metadata.
fn presentation_color(format: vk::Format) -> Option<crate::gpu::abi::GpuTargetFormat> {
    use crate::gpu::abi::{GpuTargetFormat as T, GpuTextureFormat as F};
    Some(match format {
        vk::Format::B8G8R8A8_UNORM => T::Bgra8Unorm,
        vk::Format::B8G8R8A8_SRGB => T::Bgra8Srgb,
        vk::Format::R8G8B8A8_UNORM => T::Texture(F::Rgba8Unorm),
        vk::Format::R8G8B8A8_SRGB => T::Texture(F::Rgba8Srgb),
        vk::Format::A2B10G10R10_UNORM_PACK32 => T::Texture(F::Rgb10A2Unorm),
        vk::Format::R16G16B16A16_SFLOAT => T::Texture(F::Rgba16Float),
        _ => return None,
    })
}

impl VulkanRenderer {
    /// Validate both the SDL compatibility path before native lookup
    /// and the direct adapter path before any Vulkan object is created.
    pub(crate) fn check_initial_extent(width: u32, height: u32) -> Result<()> {
        if width == 0 || height == 0 {
            return Err("initial Vulkan extent must be positive".into());
        }
        Ok(())
    }

    /// Creates native presentation and a private generic executor on the same device.
    pub(crate) fn from_window(window: NativeWindow, width: u32, height: u32) -> std::result::Result<Self, OpenError> {
        let context = VulkanContext::new(window, width, height)?;
        let generic = generic::Executor::new(context.core.clone())?;

        Ok(Self {
            offscreen: None,
            context,
            commands: Vec::new(),
            generic,
            clear_color: [0., 0., 0., 1.],
            clear_depth: 1.,
            width,
            height,
        })
    }

    /// Retains only physical device lifetime; queued work and input remain with their existing owners.
    pub fn core(&self) -> Rc<Core> {
        self.context.core.clone()
    }
    /// Borrow the physical owner without adding a second core to the device.
    pub(crate) fn core_ref(&self) -> &Rc<Core> {
        &self.context.core
    }
    /// New queue submissions require the full renderer lifecycle to remain usable.
    /// Previously issued proofs can still be observed after a presentation failure.
    pub(crate) fn insert_fence(&self, state: &mut crate::gpu::native::IssueState) -> Result<CompletionFence> {
        self.ensure_usable()?;
        CompletionFence::insert(self.core_ref().clone(), state)
    }
    /// Every public native-work entry checks the genuine retained lifecycle owners.
    /// Collection, diagnostics and destruction remain available after terminal failure.
    pub(crate) fn ensure_usable(&self) -> Result<()> {
        if self.context.is_unusable() || self.generic.unusable() || self.offscreen.as_ref().is_some_and(offscreen::Offscreen::unusable) {
            Err("Vulkan renderer is unavailable after a native lifecycle failure".into())
        } else {
            Ok(())
        }
    }

    /// Retains the window/surface lifetime without retaining mutable presentation state.
    pub(crate) fn surface_observer(&self) -> Rc<SurfaceObserver> {
        self.context.surface.clone()
    }

    /// Describe the selected swapchain generation. Rebuilds can select
    /// another supported format, so never cache this on a framebuffer view.
    pub(crate) fn presentation_info(&self, size: Size) -> std::result::Result<crate::gpu::abi::GpuTargetInfo, neocogi_com_sdk::NcStatus> {
        use crate::gpu::abi::{GpuTargetFormat as T, GpuTextureFormat as F, RENDER_E_UNSUPPORTED, RENDER_E_BACKEND};
        self.ensure_usable().map_err(|_| RENDER_E_BACKEND)?;
        let color = presentation_color(self.context.swapchain_format).ok_or(RENDER_E_UNSUPPORTED)?;
        let depth = match self.context.depth_format {
            vk::Format::D32_SFLOAT => T::Texture(F::Depth32Float),
            vk::Format::D24_UNORM_S8_UINT | vk::Format::D32_SFLOAT_S8_UINT => T::Depth24Plus,
            _ => return Err(RENDER_E_UNSUPPORTED),
        };
        let mut info = crate::gpu::resource::attachment::window_info(size, color, depth, 1);
        if self.context.swapchain_usage.contains(vk::ImageUsageFlags::TRANSFER_SRC) {
            info.window_capture = crate::gpu::abi::GpuSupport::Native;
        } else if let Some(depth) = self.window_depth() {
            #[cfg(test)]
            if surface_tests::WINDOW_PROBE.with_borrow(|slot| slot.as_ref().is_some_and(|p| p.no_intermediate)) {
                return Ok(info);
            }
            crate::gpu::readback::window_intermediate::<Backend>(&self.context.core, &mut info, Some(depth));
        }
        Ok(info)
    }

    /// Preserve the actual precision of the selected depth buffer.
    fn window_depth(&self) -> Option<crate::gpu::abi::GpuTextureFormat> {
        use crate::gpu::abi::GpuTextureFormat as F;
        match self.context.depth_format {
            vk::Format::D32_SFLOAT => Some(F::Depth32Float),
            vk::Format::D24_UNORM_S8_UINT => Some(F::Depth24Stencil8),
            vk::Format::D32_SFLOAT_S8_UINT => Some(F::Depth32FloatStencil8),
            _ => None,
        }
    }

    /// The same pass and allocation machinery as ordinary offscreen
    /// targets, with the depth precision and clear of the window frame.
    pub(crate) fn create_window_target(&mut self, frame: FrameInfo, format: crate::gpu::abi::GpuTextureFormat) -> Result<Output> {
        use crate::gpu::blit::{ColorInit, DepthInit, PassInit};
        let size = frame.dimensions();
        let color = ColorInit {
            format,
            clear: crate::gpu::abi::GpuClearColor::Float(frame.clear()),
            previous: None,
        };
        let depth = DepthInit {
            format: self.window_depth().ok_or("unknown window depth format")?,
            clear: frame.clear_depth(),
            stencil: 0,
            load: Default::default(),
            region: None,
            previous: None,
        };
        self.create_attachments(
            Size { width: size.width, height: size.height },
            PassInit {
                samples: 1,
                colors: [Some(color), None, None, None],
                depth: Some(depth),
            },
        )
    }

    /// Allocate staging against the selected generation before image acquisition.
    pub(crate) fn prepare_capture<'a>(&self, out: &'a mut crate::gpu::readback::WindowCapture<CompletionFence>) -> Result<Capture<'a>> {
        let bgra = presentation_bgra(self.context.swapchain_format).ok_or("unsupported presentation capture")?;
        let read = if bgra { out.read.blue_first() } else { out.read };
        let pixels = Rc::new(generic::readback::Readback::new(&self.context.core, read)?);
        Ok(Capture {
            pixels,
            fence: completion::ReservedFence::new(self.context.core.clone())?,
            output: &mut out.fence,
        })
    }

    /// Returns the current physical WSI extent for Rust callers recording a frame.
    pub fn drawable_size(&self) -> Result<Size> {
        self.context.surface.size()
    }

    /// Selects the authoritative WSI extent and completes any required generation
    /// change before preparing pipelines against its pass and attachment formats.
    /// Rust callers that prepare window blocks call this first with the frame size.
    pub fn prepare_window(&mut self, size: Size) -> std::result::Result<(), RenderError> {
        self.ensure_usable().map_err(FrameError::new)?;
        self.context.presentation.ensure_ready().map_err(FrameError::new)?;
        let (caps, extent) = self.context.surface.select().map_err(FrameError::new)?;
        crate::gpu::endpoint::check_window_extent(
            size,
            SurfaceObserver::extent_size(extent).map_err(FrameError::new)?,
            "window drawable size changed during Vulkan frame preparation",
        )?;
        if self.context.reconfigure || self.context.extent != extent {
            self.context.recreate_selected(caps, extent).map_err(FrameError::new)?;
        }
        Ok(())
    }

    /// Opens a frame against the generation selected after the final foreign callback.
    /// The synchronous COM path runs only native preparation and submission from here.
    pub(crate) fn prepared_window_frame(&mut self, info: FrameInfo) -> std::result::Result<VulkanFrame<'_>, FrameError> {
        self.window_frame(info, false)
    }

    /// The borrowed frame keeps the selected generation fixed until finish or drop.
    fn window_frame(&mut self, info: FrameInfo, reobserve_extent: bool) -> std::result::Result<VulkanFrame<'_>, FrameError> {
        self.ensure_usable().map_err(FrameError::new)?;
        let dimensions = info.dimensions();
        self.begin(dimensions.width, dimensions.height, info.clear()).map_err(FrameError::new)?;
        self.clear_depth = info.clear_depth();
        Ok(VulkanFrame {
            backend: Some(self),
            target: Some(FrameTarget::Window { reobserve_extent }),
        })
    }

    /// Realize a sparse pass and its dense framebuffer before recording.
    /// Allocation guards keep all failures private, including FBO rejection.
    pub(crate) fn create_attachments(&mut self, size: Size, init: crate::gpu::blit::PassInit<Image>) -> Result<Output> {
        self.ensure_usable()?;
        self.generic.collect()?;
        let core = &self.context.core;
        if self.offscreen.is_none() {
            self.offscreen = Some(offscreen::Offscreen::new(core)?);
        }
        let (image, set) = crate::gpu::blit::AttachmentSet::new(init, |format, samples| {
            let storage = generic::sampled_format(format).ok_or("unsupported Vulkan attachment format")?;
            let (usage, aspect) = if !format.info().map_err(|_| "invalid attachment format")?.color_renderable {
                // A depth-only view exposes no stencil to samplers. For render
                // pass attachments Vulkan uses the aspects of the format.
                (depth_usage(), vk::ImageAspectFlags::DEPTH)
            } else {
                (output_usage(), vk::ImageAspectFlags::COLOR)
            };
            let native = if samples > 1 {
                generic::Image::multisample(core, size, storage, aspect)?
            } else {
                generic::Image::allocate(core, size, storage, usage, aspect)?
            };
            Ok(self.generic.own_color(native, size, None, format))
        })?;
        let loads = set
            .init
            .iter()
            .enumerate()
            .fold(0u8, |mask, (i, op)| mask | (u8::from(op.as_ref().is_some_and(|c| c.previous.is_some())) << i));
        let device = &self.context.device;
        let depth_final = set.depth.as_ref().map(|_| {
            if set.samples > 1 {
                vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL
            } else {
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
            }
        });
        let load = set.depth.as_ref().map(|d| d.init.load).unwrap_or_default();
        let pass = ResourceGuard::new(
            pass::with_loads(
                device,
                generic::Signature::colors(&set),
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                depth_final,
                loads,
                load.depth,
                load.stencil,
            )?,
            // SAFETY: an unpublished pass is not used by any submitted commands.
            |pass| unsafe { device.destroy_render_pass(pass, None) },
        );
        // The render pass orders raster colors, depth, then resolved colors.
        let raster = if set.samples == 1 { &set.images } else { &set.multisampled };
        let views: Vec<_> = raster
            .iter()
            .flatten()
            .map(|image| image.native.view)
            .chain(set.depth.iter().map(|d| d.image.native.view))
            .chain(set.images.iter().flatten().filter(|_| set.samples > 1).map(|image| image.native.view))
            .collect();
        let info = vk::FramebufferCreateInfo::default()
            .render_pass(*pass.get())
            .attachments(&views)
            .width(size.width as u32)
            .height(size.height as u32)
            .layers(1);
        // SAFETY: the view array is in the exact order of the pass's
        // attachment descriptions. Raw allocations follow the framebuffer.
        let raw = unsafe { device.create_framebuffer(&info, None) }.map_err(|e| format!("color framebuffer: {e:?}"))?;
        let framebuffer = Some(FramebufferAllocation {
            core: core.clone(),
            raw,
            _native: image.native.clone(),
            pass: Some(pass.into_inner()),
            _depth: set.depth.as_ref().map(|d| d.image.native.clone()),
            _multisampled: set.multisampled.each_ref().map(|image| image.as_ref().map(|v| v.native.clone())),
            _colors: set.images.each_ref().map(|image| image.as_ref().map(|v| v.native.clone())),
        });
        Ok(Output {
            state: Rc::new(OutputState {
                image,
                colors: Some(set),
                framebuffer,
                retired: self.generic.sender(),
            }),
        })
    }

    /// Compile against this output’s exact subpass and declared inputs.
    pub(crate) fn prepare_pass_block(
        &mut self,
        block: &crate::gpu::record::Block<Backend>,
        output: Option<&Output>,
        outputs: &[crate::gpu::blit::PassImages<Image>],
    ) -> Result<PreparedBlock> {
        if let Some(output) = output {
            if let Some(colors) = &output.state.colors {
                return self
                    .generic
                    .prepare_inputs(block, output.state.color_pass()?, generic::Signature::colors(colors), outputs);
            }
            return self.prepare_block(block, true);
        }
        self.generic.prepare_inputs(block, self.context.render_pass, self.context.signature(), outputs)
    }
    /// Compiles immutable resources before acquiring or clearing a presentation target.
    pub fn prepare_block(&mut self, block: &crate::gpu::record::Block<Backend>, offscreen: bool) -> Result<PreparedBlock> {
        self.ensure_usable()?;
        if offscreen {
            if self.offscreen.is_none() {
                self.offscreen = Some(offscreen::Offscreen::new(&self.context.core)?);
            }
            return self.generic.prepare(
                block,
                self.offscreen.as_ref().expect("initialized above").render_pass,
                generic::Signature::single(vk::Format::R8G8B8A8_UNORM, None),
            );
        }
        self.generic.prepare(block, self.context.render_pass, self.context.signature())
    }

    /// Destroy only packets whose final native owner has gone away.
    pub(crate) fn drain_released(&mut self) -> std::result::Result<bool, String> {
        self.generic.drain();
        // Destruction cannot invoke an application context provider.
        Ok(false)
    }
    /// Reserve capacity before publishing a new buffer or geometry.
    pub(crate) fn reserve_linear(&mut self, source: &crate::gpu::resource::BufferVersion<Backend>) -> std::result::Result<(), String> {
        self.ensure_usable()?;
        self.generic.reserve_buffer(source)
    }
    /// Exclusively observe native writes during a standalone transfer.
    pub(crate) fn upload_state(&mut self) -> &mut crate::gpu::native::IssueState {
        &mut self.generic.upload_state
    }
    /// Prepare the exact destination version, retaining uploads under the
    /// same completion rules as ordinary resource initialization.
    pub(crate) fn prepare_transfer_buffer(&mut self, source: &crate::gpu::resource::BufferVersion<Backend>) -> std::result::Result<(), String> {
        self.ensure_usable()?;
        self.generic.prepare_transfer_buffer(source)
    }
    /// Trusted UI resource preparation never acquires or clears a rendering target.
    pub fn prepare_texture(&mut self, texture: Rc<crate::gpu::resource::TextureVersion<Backend>>) -> Result<()> {
        self.ensure_usable()?;
        self.generic.prepare_texture(texture)
    }

    /// Leave final conversion to the attachment format.
    fn color_to_vk_clear(float32: [f32; 4]) -> vk::ClearValue {
        vk::ClearValue { color: vk::ClearColorValue { float32 } }
    }
}

/// Prefix draws retain their exact native owners, including framebuffers,
/// until the same slot fence that covers the final window draw completes.
struct Batch {
    /// Offscreen render pass used by simple RGBA8 destinations.
    default_pass: vk::RenderPass,
    /// Additional render and copy passes in submission order.
    passes: crate::gpu::endpoint::batch::ChargedList<crate::gpu::endpoint::execute::Prepared>,
    /// Unique per submission, expired by completion collection before reset.
    _generation: Rc<()>,
}
/// One acquired image transaction. Move the owners before queue_submit
/// and distinguish errors after a successful submission from uncertainty.
#[derive(Default)]
struct WindowWork {
    /// Optional final color copy.
    capture: Option<Rc<generic::readback::Readback>>,
    /// Absent for the legacy immediate Rust frame interface.
    batch: Option<Batch>,
    /// True only if the native queue expressly accepted the command list.
    submitted: bool,
}
impl VulkanRenderer {
    /// Check and acquire before native uploads. A positive resize result
    /// therefore never follows a submitted prefix or a swap.
    pub(crate) fn render_batch(
        &mut self,
        mut passes: crate::gpu::endpoint::batch::ChargedList<crate::gpu::endpoint::execute::Prepared>,
        outputs: &[crate::gpu::blit::PassImages<Image>],
        capture: Option<&mut crate::gpu::readback::WindowCapture<CompletionFence>>,
    ) -> crate::gpu::endpoint::batch::Issue<CompletionFence> {
        use crate::gpu::endpoint::batch::Issue;
        let generation = Rc::new(());
        let setup = (|| -> std::result::Result<_, FrameError> {
            self.ensure_usable()?;
            let last = passes.items.last().ok_or_else(|| FrameError::new("empty render batch"))?;
            if last.target.is_some() {
                return Ok(None);
            }
            let size = last.frame_info.dimensions();
            let extent = self.context.extent;
            if self.context.reconfigure || extent.width != size.width as u32 || extent.height != size.height as u32 {
                return Err(FrameError::window_retry("Vulkan drawable changed before acquisition"));
            }
            let pixels = capture
                .map(|out| -> Result<_> {
                    // Emulated capture reads the private RGBA image.
                    let bgra = self.context.swapchain_usage.contains(vk::ImageUsageFlags::TRANSFER_SRC)
                        && presentation_bgra(self.context.swapchain_format).ok_or("unsupported presentation capture")?;
                    let read = if bgra { out.read.blue_first() } else { out.read };
                    Ok(Rc::new(generic::readback::Readback::new(&self.context.core, read)?))
                })
                .transpose()?;
            self.context.wait_for_frame_slot()?;
            self.generic.collect()?;
            self.generic.reserve_submission()?;
            Ok(Some((self.context.acquire_frame()?, pixels)))
        })();
        let acquired = match setup {
            Err(e) => return Issue::Rejected(e.into()),
            Ok(value) => value,
        };
        for pass in &mut passes.items {
            if let Err(e) = pass.compile(self, outputs) {
                // A signalled acquire semaphore must never go back to Ready.
                if acquired.is_some() {
                    self.context.presentation = PresentationState::Unavailable;
                }
                return Issue::Failed(e, self.completed_uploads());
            }
        }
        let Some((acquired, pixels)) = acquired else {
            let result = self
                .offscreen
                .as_mut()
                .ok_or_else(|| String::from("missing offscreen session"))
                .and_then(|out| out.render_batch(&self.generic, passes));
            return match result {
                Ok(()) => Issue::Submitted(self.completed_batch()),
                Err(e) => Issue::Failed(FrameError::new(e).into(), self.completed_uploads()),
            };
        };
        let mut last = passes.items.pop().expect("checked above");
        let clear = [
            Self::color_to_vk_clear(last.frame_info.clear()),
            vk::ClearValue {
                depth_stencil: vk::ClearDepthStencilValue {
                    depth: last.frame_info.clear_depth(),
                    stencil: 0,
                },
            },
        ];
        let fence = self.context.in_flight_fences[acquired.frame];
        let proof = CompletionFence::slot(self.context.core.clone(), fence, Rc::downgrade(&generation), pixels.clone());
        let default_pass = self.offscreen.as_ref().map_or(vk::RenderPass::null(), |o| o.render_pass);
        let mut work = WindowWork {
            capture: pixels,
            batch: Some(Batch {
                passes,
                default_pass,
                _generation: generation,
            }),
            submitted: false,
        };
        match self.context.draw_frame(acquired, clear, &mut last.blocks, &mut self.generic, &mut work) {
            Ok(()) => Issue::Submitted(proof),
            Err(e) => Issue::Failed(e.into(), work.submitted.then_some(proof)),
        }
    }
    /// Synchronous offscreen and texture sessions already waited their fences.
    fn completed_batch(&self) -> CompletionFence {
        CompletionFence::slot(self.context.core.clone(), vk::Fence::null(), std::rc::Weak::new(), None)
    }
    /// Never infer completion if either synchronous session lost its proof.
    fn completed_uploads(&self) -> Option<CompletionFence> {
        (!self.generic.unusable() && !self.offscreen.as_ref().is_some_and(offscreen::Offscreen::unusable)).then(|| self.completed_batch())
    }
}
impl VulkanRenderer {
    /// Starts an ordered generic frame without acquiring presentation.
    fn begin(&mut self, width: i32, height: i32, clr: [f32; 4]) -> Result<()> {
        // Realization precedes acquisition; native command recording happens at finish.
        self.width = width as u32;
        self.height = height as u32;
        self.clear_color = clr;
        self.commands.clear();
        self.generic.collect()?;

        Ok(())
    }

    /// Submit the queued blocks to the selected Vulkan target.
    fn finish(&mut self, target: FrameTarget, capture: Option<Capture<'_>>) -> std::result::Result<Option<Rc<Image>>, FrameError> {
        match target {
            FrameTarget::Window { reobserve_extent } => self.finish_window(reobserve_extent, capture).map(|_| None),
            FrameTarget::Texture(output) => {
                let result = self.offscreen.as_mut().ok_or("offscreen execution was not initialized")?.render(
                    &self.generic,
                    &output,
                    Self::color_to_vk_clear(self.clear_color),
                    self.width,
                    self.height,
                    &self.commands,
                );
                self.commands.clear();
                result.map(|_| Some(output.image.clone())).map_err(FrameError::new)
            }
        }
    }

    /// Admits prepared blocks, retires prior uses and reserves completion storage before acquiring.
    fn finish_window(&mut self, reobserve_extent: bool, capture: Option<Capture<'_>>) -> std::result::Result<(), FrameError> {
        let mut commands = std::mem::take(&mut self.commands);
        let result = (|| {
            self.ensure_usable()?;
            for block in &commands {
                self.generic.admit(block, self.context.signature())?;
            }
            let size = Size {
                width: self.width as i32,
                height: self.height as i32,
            };
            // COM has already selected the actual surface after callbacks. Acquisition
            // and presentation still handle WSI invalidation after that observation.
            if (reobserve_extent && self.context.surface.size()? != size)
                || self.context.reconfigure
                || self.context.extent.width != self.width
                || self.context.extent.height != self.height
            {
                return Err(FrameError::window_retry("Vulkan drawable changed before acquisition"));
            }
            // Fence reuse is exclusive to the context. Collect the old owner after waiting for
            // this slot and before acquiring or resetting its fence for a different submission.
            self.context.wait_for_frame_slot()?;
            self.generic.collect()?;
            let retain = !commands.is_empty();
            let retain = retain || capture.is_some();
            if retain {
                self.generic.reserve_submission()?;
            }
            let acquired = self.context.acquire_frame()?;
            let clear = [
                Self::color_to_vk_clear(self.clear_color),
                vk::ClearValue {
                    depth_stencil: vk::ClearDepthStencilValue { depth: self.clear_depth, stencil: 0 },
                },
            ];
            self.context.draw_frame(
                acquired,
                clear,
                &mut commands,
                &mut self.generic,
                &mut WindowWork {
                    capture: capture.as_ref().map(|c| c.pixels.clone()),
                    ..Default::default()
                },
            )?;
            if let Some(capture) = capture {
                *capture.output = Some(capture.fence.issue(Some(capture.pixels), &mut Default::default(), Ok)?);
            }
            Ok(())
        })();
        // Reuse command storage only if no submission took ownership of it.
        commands.clear();
        self.commands = commands;
        result
    }

    /// Ordinary immutable images share the generic initialized storage owner and retirement path.
    fn create_texture(&mut self, size: Size, pixels: Option<&[u8]>) -> std::result::Result<Rc<Image>, TextureError> {
        if let Some(pixels) = pixels {
            ImageSource {
                width: size.width,
                height: size.height,
                pixels,
            }
            .validate()?;
        } else {
            neocogi_platform::render::checked_rgba_len(size.width, size.height)?;
        }
        self.ensure_usable().map_err(TextureError::backend)?;
        self.generic
            .create_image(size, vk::Format::R8G8B8A8_UNORM, pixels, None)
            .map_err(TextureError::backend)
    }
}

impl Drop for VulkanRenderer {
    /// Native quiescence precedes facade field teardown; escaped allocations retain only Core.
    fn drop(&mut self) {
        self.context.core.wait_idle();
    }
}

#[must_use = "call finish to submit the Vulkan frame and observe errors"]
/// Vulkan frame owns pending work. Only finish acquires, submits and presents a window image.
pub struct VulkanFrame<'a> {
    /// Keeps abandonment cleanup armed until explicit finish and retirement both return.
    backend: Option<&'a mut VulkanRenderer>,
    /// Explicit target is consumed exactly once; texture frames own no native acquisition.
    target: Option<FrameTarget>,
}

impl VulkanFrame<'_> {
    /// Preserves the painter position of a block prepared before target acquisition.
    pub fn execute_block(&mut self, block: &PreparedBlock) {
        self.backend
            .as_mut()
            .expect("an active Vulkan frame owns its backend")
            .commands
            .push(block.clone());
    }
}

impl RendererFrame for VulkanFrame<'_> {
    type Image = Rc<Image>;
    fn finish(self) -> std::result::Result<Option<Rc<Image>>, FrameError> {
        self.finish_frame(None)
    }
}
impl VulkanFrame<'_> {
    /// Finish native work and return the first retirement failure on success or retry.
    /// Drop remains armed until both steps return, including after the target is consumed.
    pub(crate) fn finish_frame(mut self, capture: Option<Capture<'_>>) -> std::result::Result<Option<Rc<Image>>, FrameError> {
        let target = self.target.take().expect("an active Vulkan frame owns its explicit target");
        let backend = self.backend.as_deref_mut().expect("an active Vulkan frame owns its backend");
        let result = backend.finish(target, capture);
        backend.commands.clear();
        let retirement = backend.generic.collect().map_err(FrameError::new);
        self.backend = None;
        match result {
            Err(error) if error.status() == neocogi_platform::render::abi::RENDER_E_WINDOW_RETRY => retirement.and(Err(error)),
            result => result.and_then(|value| retirement.map(|()| value)),
        }
    }
}

impl Drop for VulkanFrame<'_> {
    fn drop(&mut self) {
        let Some(backend) = self.backend.take() else { return };
        // Dropping a never-finished frame leaves Ready. A panic after actual
        // acquisition forbids reuse of the potentially signaled semaphore.
        backend.context.abandon_acquired_frame();
        self.target.take();
        backend.commands.clear();
        let _ = backend.generic.collect();
    }
}

impl RendererBackend for VulkanRenderer {
    type Image = Rc<Image>;
    type Output = Output;
    type Frame<'a> = VulkanFrame<'a>;

    fn frame(&mut self, info: FrameInfo) -> std::result::Result<Self::Frame<'_>, FrameError> {
        let dimensions = info.dimensions();
        self.prepare_window(Size {
            width: dimensions.width,
            height: dimensions.height,
        })
        .map_err(FrameError::from)?;
        self.window_frame(info, true)
    }

    /// Constructs one private target aggregate. It can be consumed exactly once before publication.
    fn create_render_texture(&mut self, size: Size) -> std::result::Result<Output, TextureError> {
        neocogi_platform::render::checked_rgba_len(size.width, size.height)?;
        self.ensure_usable().map_err(TextureError::backend)?;
        self.generic.collect().map_err(TextureError::backend)?;
        if self.offscreen.is_none() {
            self.offscreen = Some(offscreen::Offscreen::new(&self.context.core).map_err(TextureError::backend)?);
        }
        let native = generic::Image::allocate(
            &self.context.core,
            size,
            vk::Format::R8G8B8A8_UNORM,
            output_usage(),
            vk::ImageAspectFlags::COLOR,
        )
        .map_err(TextureError::backend)?;
        let attachments = [native.view];
        let info = vk::FramebufferCreateInfo::default()
            .render_pass(self.offscreen.as_ref().expect("initialized above").render_pass)
            .attachments(&attachments)
            .width(size.width as u32)
            .height(size.height as u32)
            .layers(1);
        // SAFETY: Matching retained Core owns the unpublished pass, image and framebuffer.
        let raw = unsafe { self.context.device.create_framebuffer(&info, None) }
            .map_err(|error| TextureError::backend(format!("offscreen framebuffer: {error:?}")))?;
        let framebuffer = FramebufferAllocation {
            core: self.context.core.clone(),
            raw,
            _native: native.clone(),
            pass: None,
            _colors: Default::default(),
            _multisampled: Default::default(),
            _depth: None,
        };
        let image = self.generic.own_image(native, size, None);
        Ok(Output {
            state: Rc::new(OutputState {
                image,
                colors: None,
                framebuffer: Some(framebuffer),
                retired: self.generic.sender(),
            }),
        })
    }
    /// Consumes one compatible unpublished destination; completed pixels cannot be retargeted.
    fn texture_frame(&mut self, info: FrameInfo, output: Output) -> std::result::Result<VulkanFrame<'_>, FrameError> {
        self.ensure_usable().map_err(FrameError::new)?;
        let size = info.dimensions();
        let actual = <Backend as crate::gpu::native::NativeResources>::image_size(&output.state.image);
        if !Rc::ptr_eq(
            &self.context.core,
            <Backend as crate::gpu::native::NativeResources>::image_core(&output.state.image),
        ) || (size.width, size.height) != (actual.width, actual.height)
        {
            return Err(FrameError::new("invalid Vulkan output or extent"));
        }
        self.begin(size.width, size.height, info.clear()).map_err(FrameError::new)?;
        Ok(VulkanFrame {
            backend: Some(self),
            target: Some(FrameTarget::Texture(output.state)),
        })
    }
    /// Completion collection and owned packet destruction never acquire or clear a target.
    fn maintain(&mut self) -> std::result::Result<(), FrameError> {
        self.generic.collect().map_err(FrameError::new)
    }
    /// Creates initialized native pixels; no global image ID or explicit destruction API exists.
    fn create_texture(&mut self, size: Size, pixels: Option<&[u8]>) -> std::result::Result<Rc<Image>, TextureError> {
        self.create_texture(size, pixels)
    }
}

/// Keep physical-device capability checks and RGBA8 allocation in sync.
fn output_usage() -> vk::ImageUsageFlags {
    let usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC;

    usage | vk::ImageUsageFlags::TRANSFER_DST
}

/// Depth attachments end shader-readable and use transfer commands
/// for Load. Use these same flags when probing the physical device.
fn depth_usage() -> vk::ImageUsageFlags {
    vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST
}

/// Single-use unpublished native output; no Clone or initialized-image getter is provided.
pub struct Output {
    /// Private target aggregate moves into one frame and cannot be reacquired after publication.
    state: Rc<OutputState>,
}
impl Output {
    /// Snapshot all private images in fragment location order.
    pub(crate) fn images(&self) -> crate::gpu::blit::PassImages<Image> {
        crate::gpu::blit::AttachmentSet::snapshots(self.state.colors.as_ref(), &self.state.image)
    }
}
/// Private completed/uncertain work shares the actual framebuffer/image aggregate.
struct OutputState {
    /// Exact native pixels, retained independently of any public image or driver facade.
    image: Rc<Image>,
    /// All locations for a sparse pass, including the first image.
    colors: Option<crate::gpu::blit::AttachmentSet<Image>>,
    /// Attachment ownership follows uncertain use, including an empty host clear.
    framebuffer: Option<FramebufferAllocation>,
    /// Only this native target/backing clones the existing driver producer.
    retired: Sender<generic::Retirement>,
}
impl OutputState {
    /// Sparse framebuffers own their compatible native render pass.
    fn color_pass(&self) -> Result<vk::RenderPass> {
        self.framebuffer.as_ref().and_then(|fb| fb.pass).ok_or_else(|| "missing color pass".into())
    }
    /// The private aggregate owns this handle until final retirement notification.
    fn framebuffer(&self) -> vk::Framebuffer {
        self.framebuffer.as_ref().expect("live framebuffer").raw
    }
}
impl Drop for OutputState {
    fn drop(&mut self) {
        if let Some(framebuffer) = self.framebuffer.take()
            && let Err(SendError(packet)) = self.retired.send(generic::Retirement::Framebuffer(framebuffer))
        {
            packet.discard();
        }
    }
}
/// Sender-free framebuffer packet retains its raw attachment until framebuffer destruction.
pub(in crate::gpu::backends::vulkan) struct FramebufferAllocation {
    /// Same native device remains alive independently of the renderer facade.
    core: Rc<Core>,
    /// One framebuffer is destroyed before releasing its raw attachment owner.
    raw: vk::Framebuffer,
    /// Raw attachment survives framebuffer destruction and contains no producer endpoint.
    _native: Rc<generic::Image>,
    /// Sparse render passes share the precise lifetime of this framebuffer.
    pass: Option<vk::RenderPass>,
    /// Retain view allocations without creating a cycle with the retirement sender.
    _colors: crate::gpu::blit::Images<generic::Image>,
    /// Keep every multisampled view alive until framebuffer retirement.
    _multisampled: crate::gpu::blit::Images<generic::Image>,
    /// Retain the raw depth view until the framebuffer is destroyed.
    _depth: Option<Rc<generic::Image>>,
}
impl Drop for FramebufferAllocation {
    fn drop(&mut self) {
        // SAFETY: Completion or final idle/loss ended every use; this Core owns the handle.
        unsafe {
            self.core.device.destroy_framebuffer(self.raw, None);
            if let Some(pass) = self.pass {
                self.core.device.destroy_render_pass(pass, None);
            }
        }
    }
}

/// Host image metadata keeps one shared native owner; prepared graphics can retain that same image.
struct ImageResource {
    /// Present while live; explicit host retirement takes only this reference.
    native: Option<Rc<generic::Image>>,
}

impl ImageResource {
    /// Arms reverse-order destruction for a complete image/memory/view aggregate.
    fn guarded(self, device: &ash::Device) -> ResourceGuard<Self, impl FnOnce(Self) + use<>> {
        let device = device.clone();
        ResourceGuard::new(self, move |mut image| image.destroy(&device))
    }

    /// A view has exactly the same lifetime as its native image owner.
    fn view(&self) -> vk::ImageView {
        self.native.as_ref().expect("live host image").view
    }

    /// Descriptor/framebuffer references have ended; prepared aliases may still retain the allocation.
    fn destroy(&mut self, _device: &ash::Device) {
        self.native.take();
    }
}
/// Owns the native objects acquired before a full [`VulkanContext`] can exist.
///
/// `VulkanContext::drop` cannot help while instance/surface/device creation is only partially
/// complete. This bootstrap owner mirrors their dependency order and is disarmed only after the
/// last fallible discovery step succeeds.
struct VulkanBootstrap {
    /// Root Vulkan instance retained until the completed context takes ownership.
    instance: Option<ash::Instance>,
    /// Instance-level surface dispatch table required to destroy `surface`.
    surface_loader: Option<Surface>,
    /// Window surface owned after creation and nulled when committed or destroyed.
    surface: vk::SurfaceKHR,
    /// Logical device retained only after device creation succeeds.
    device: Option<ash::Device>,
}

impl VulkanBootstrap {
    /// Starts a partial native ownership chain with the already-created instance.
    fn new(instance: ash::Instance) -> Self {
        // Later stages remain absent/null so Drop can distinguish exactly which prefix exists.
        Self {
            instance: Some(instance),
            surface_loader: None,
            surface: vk::SurfaceKHR::null(),
            device: None,
        }
    }

    /// Borrows the instance required by surface and physical-device discovery.
    fn instance(&self) -> &ash::Instance {
        // Bootstrap construction installs the instance before any helper can borrow it.
        self.instance.as_ref().expect("bootstrap instance is present before commit")
    }

    /// Borrows the surface loader after it has been paired with the created surface.
    fn surface_loader(&self) -> &Surface {
        // Callers reach this helper only after installing both loader and surface during startup.
        self.surface_loader.as_ref().expect("bootstrap surface loader is installed with the surface")
    }

    /// Borrows the logical device during the final queue/bootstrap stages.
    fn device(&self) -> &ash::Device {
        // Device-dependent discovery runs only after logical-device creation stored this owner.
        self.device.as_ref().expect("bootstrap device is present after logical-device creation")
    }

    /// Transfers the completed native ownership chain into `VulkanContext`.
    fn commit(mut self) -> (ash::Instance, Surface, vk::SurfaceKHR, ash::Device) {
        // Null/take every field before Drop runs, preserving dependency order while disarming all
        // bootstrap cleanup paths in one infallible ownership transfer.
        let surface = std::mem::replace(&mut self.surface, vk::SurfaceKHR::null());
        (
            self.instance.take().expect("bootstrap instance cannot be committed twice"),
            self.surface_loader.take().expect("bootstrap surface loader cannot be committed twice"),
            surface,
            self.device.take().expect("bootstrap device cannot be committed twice"),
        )
    }
}

impl Drop for VulkanBootstrap {
    /// Tears down only the prefix that was acquired, in reverse dependency order.
    fn drop(&mut self) {
        unsafe {
            if let Some(device) = self.device.take() {
                device.destroy_device(None);
            }
            if self.surface != vk::SurfaceKHR::null() {
                if let Some(loader) = self.surface_loader.as_ref() {
                    loader.destroy_surface(self.surface, None);
                }
                self.surface = vk::SurfaceKHR::null();
            }
            if let Some(instance) = self.instance.take() {
                instance.destroy_instance(None);
            }
        }
    }
}

pub(in crate::gpu::backends::vulkan) struct VulkanContext {
    // `VulkanContext` owns the actual Vulkan objects and implements the frame graph used by the
    // example renderer: acquire -> upload/record -> submit -> present -> recreate on demand.
    /// Cache-free native owner can outlive presentation through escaped prepared blocks.
    core: Rc<generic::Core>,
    device: ash::Device,
    queue_indices: QueueFamilyIndices,
    graphics_queue: vk::Queue,
    present_queue: vk::Queue,
    swapchain_loader: Swapchain,
    swapchain: vk::SwapchainKHR,
    swapchain_images: Vec<vk::Image>,
    swapchain_image_views: Vec<vk::ImageView>,
    swapchain_format: vk::Format,
    /// Negotiated with the surface and physical format on each rebuild.
    swapchain_usage: vk::ImageUsageFlags,
    depth_format: vk::Format,
    extent: vk::Extent2D,
    render_pass: vk::RenderPass,
    framebuffers: Vec<vk::Framebuffer>,
    command_pool: vk::CommandPool,
    command_buffers: Vec<vk::CommandBuffer>,
    image_available_semaphores: Vec<vk::Semaphore>,
    /// One per swapchain image: a graphics fence cannot prove consumption by presentation.
    render_finished_semaphores: Vec<vk::Semaphore>,
    in_flight_fences: Vec<vk::Fence>,
    current_frame: usize,
    max_frames_in_flight: usize,
    /// Presentation readiness covers complete generations and acquired synchronization.
    presentation: PresentationState,
    /// An out-of-date generation is replaced as soon as a nonempty drawable is available.
    reconfigure: bool,
    /// Bounded test seam rejects actual reconstruction stages without forcing driver OOM.
    #[cfg(test)]
    rebuild_failure: Option<RebuildPoint>,
    /// A real acquire can be treated as suboptimal to exercise post-present reconstruction.
    #[cfg(test)]
    force_suboptimal: bool,
    depth_images: Vec<ImageResource>,
    /// Owns the surface and native window past destruction of every swapchain resource.
    surface: Rc<SurfaceObserver>,
}

impl VulkanContext {
    /// Pipeline compatibility is independent of swapchain extent and descriptor generations.
    fn signature(&self) -> generic::Signature {
        generic::Signature::single(self.swapchain_format, Some(self.depth_format))
    }

    /// Creates the Vulkan instance/device state and the first set of swapchain-dependent resources.
    fn new(window: NativeWindow, width: u32, height: u32) -> std::result::Result<Self, OpenError> {
        VulkanRenderer::check_initial_extent(width, height)?;
        // Context creation front-loads the permanent objects: instance/device/queues, the shared
        // command pool, and the initial swapchain-dependent resources.
        let entry = Entry::linked();
        let app_name = c"neocogi-ui-examples";
        let engine_name = c"neocogi-ui";

        // The parameter owns the exact pair throughout bootstrap and is
        // transferred to the observer after successful surface creation.
        let (raw_display_handle, raw_window_handle) = window.handles();

        let app_info = vk::ApplicationInfo::default()
            .application_name(app_name)
            .engine_name(engine_name)
            .api_version(vk::API_VERSION_1_1);

        let mut extension_names = ash_window_handle::enumerate_required_extensions(raw_display_handle)
            .map_err(|err| format!("enumerate_required_extensions failed: {err:?}"))?
            .to_vec();
        let surface_extension = khr::surface::NAME.as_ptr();
        if !extension_names.contains(&surface_extension) {
            extension_names.push(surface_extension);
        }

        let instance_info = vk::InstanceCreateInfo::default()
            .application_info(&app_info)
            .enabled_extension_names(&extension_names);
        let instance = unsafe { entry.create_instance(&instance_info, None) }.map_err(|err| format!("create_instance failed: {err:?}"))?;
        let mut bootstrap = VulkanBootstrap::new(instance);

        let surface_loader = Surface::new(&entry, bootstrap.instance());
        bootstrap.surface_loader = Some(surface_loader);
        // SAFETY: this matched native pair outlives bootstrap on error and
        // the surface observer destroys its surface before releasing it.
        let surface = unsafe { ash_window_handle::create_surface(&entry, bootstrap.instance(), raw_display_handle, raw_window_handle, None) }
            .map_err(|err| format!("create_surface failed: {err:?}"))?;
        bootstrap.surface = surface;

        let (physical_device, queue_indices) = Self::select_physical_device(bootstrap.instance(), bootstrap.surface_loader(), surface)?;

        let features = generic::device_features(bootstrap.instance(), physical_device);
        let feedback = generic::feedback::Support::probe(bootstrap.instance(), physical_device);
        let device = Self::create_logical_device(&entry, bootstrap.instance(), physical_device, &queue_indices, &features, feedback)?;
        bootstrap.device = Some(device);
        let graphics_queue = unsafe { bootstrap.device().get_device_queue(queue_indices.graphics_family, 0) };
        let present_queue = unsafe { bootstrap.device().get_device_queue(queue_indices.present_family, 0) };

        let depth_format = Self::find_depth_format(bootstrap.instance(), physical_device)?;
        let (instance, surface_loader, surface, device) = bootstrap.commit();
        let swapchain_loader = Swapchain::new(&instance, &device);
        let core = generic::Core::new(
            entry,
            instance.clone(),
            physical_device,
            device.clone(),
            queue_indices.graphics_family,
            &features,
            feedback,
        );
        let surface = Rc::new(SurfaceObserver {
            core: core.clone(),
            loader: surface_loader,
            raw: surface,
            physical: physical_device,
            window,
            lost: false.into(),
        });

        let mut ctx = Self {
            core,
            device,
            queue_indices,
            graphics_queue,
            present_queue,
            swapchain_loader,
            swapchain: vk::SwapchainKHR::null(),
            swapchain_images: Vec::new(),
            swapchain_image_views: Vec::new(),
            swapchain_format: vk::Format::UNDEFINED,
            swapchain_usage: vk::ImageUsageFlags::empty(),
            depth_format,
            extent: vk::Extent2D { width, height },
            render_pass: vk::RenderPass::null(),
            framebuffers: Vec::new(),
            command_pool: vk::CommandPool::null(),
            command_buffers: Vec::new(),
            image_available_semaphores: Vec::new(),
            render_finished_semaphores: Vec::new(),
            in_flight_fences: Vec::new(),
            current_frame: 0,
            max_frames_in_flight: 2,
            presentation: PresentationState::Ready,
            reconfigure: true,
            #[cfg(test)]
            rebuild_failure: None,
            #[cfg(test)]
            force_suboptimal: false,
            depth_images: Vec::new(),
            surface,
        };

        ctx.command_pool = ctx.create_command_pool()?;
        let (caps, extent) = ctx.surface.observe()?;
        ctx.recreate_selected(caps, extent)?;
        if ctx.reconfigure {
            return Err("initial Vulkan drawable must be positive".into());
        }
        ctx.create_sync_objects()?;

        Ok(ctx)
    }

    /// Picks the first physical device that exposes both graphics and present queue families.
    fn select_physical_device(instance: &ash::Instance, surface_loader: &Surface, surface: vk::SurfaceKHR) -> Result<(vk::PhysicalDevice, QueueFamilyIndices)> {
        let devices = unsafe { instance.enumerate_physical_devices() }.map_err(|err| format!("enumerate_physical_devices failed: {err:?}"))?;

        for device in devices {
            // SAFETY: the handle was just enumerated from this live instance.
            let required = unsafe { instance.get_physical_device_properties(device) }
                .limits
                .min_uniform_buffer_offset_alignment;
            if required == 0 || !u64::from(crate::gpu::UNIFORM_ALIGNMENT).is_multiple_of(required) {
                continue;
            }
            if let Some(indices) = Self::find_queue_families(instance, surface_loader, surface, device) {
                return Ok((device, indices));
            }
        }

        Err("no suitable Vulkan physical device found".into())
    }

    /// Finds queue families that can render and present to the supplied surface.
    fn find_queue_families(
        instance: &ash::Instance,
        surface_loader: &Surface,
        surface: vk::SurfaceKHR,
        device: vk::PhysicalDevice,
    ) -> Option<QueueFamilyIndices> {
        let queue_families = unsafe { instance.get_physical_device_queue_family_properties(device) };
        let mut graphics_family = None;
        let mut present_family = None;

        for (index, family) in queue_families.iter().enumerate() {
            if family.queue_flags.contains(vk::QueueFlags::GRAPHICS) {
                graphics_family = Some(index as u32);
            }

            let present_support = unsafe {
                surface_loader
                    .get_physical_device_surface_support(device, index as u32, surface)
                    .unwrap_or(false)
            };

            if present_support {
                present_family = Some(index as u32);
            }

            if graphics_family.is_some() && present_family.is_some() {
                break;
            }
        }

        match (graphics_family, present_family) {
            (Some(graphics_family), Some(present_family)) => Some(QueueFamilyIndices { graphics_family, present_family }),
            _ => None,
        }
    }

    /// Creates the logical device and queues needed by the example renderer.
    fn create_logical_device(
        entry: &Entry,
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        indices: &QueueFamilyIndices,
        device_features: &vk::PhysicalDeviceFeatures,
        feedback: generic::feedback::Support,
    ) -> Result<ash::Device> {
        let unique_indices = if indices.graphics_family == indices.present_family {
            vec![indices.graphics_family]
        } else {
            vec![indices.graphics_family, indices.present_family]
        };

        let queue_priority = 1.0f32;
        let queue_infos: Vec<_> = unique_indices
            .iter()
            .map(|index| {
                vk::DeviceQueueCreateInfo::default()
                    .queue_family_index(*index)
                    .queue_priorities(std::slice::from_ref(&queue_priority))
            })
            .collect();

        let device_extensions = [khr::swapchain::NAME.as_ptr()];

        let device_extensions = feedback.extensions(&device_extensions);
        let device_info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queue_infos)
            .enabled_extension_names(&device_extensions)
            .enabled_features(device_features);
        let mut xfb = vk::PhysicalDeviceTransformFeedbackFeaturesEXT::default().transform_feedback(true);
        let device_info = if feedback.enabled() { device_info.push_next(&mut xfb) } else { device_info };

        // SAFETY: The selected physical device and both queue families were
        // queried from this instance. Priorities and names outlive the call.
        unsafe { dispatch::create(entry, instance, physical_device, &device_info) }
    }

    /// Refreshes capabilities for recovery. A minimized drawable defers replacement.
    fn recreate_swapchain(&mut self) -> Result<()> {
        self.reconfigure = true;
        let (caps, extent) = self.surface.select()?;
        self.recreate_selected(caps, extent)
    }

    /// Replaces the complete presentation generation using the selected extent.
    /// A successful rebuild restores the previous state. After presentation it stays
    /// `Acquired` until `PresentationState::finish` completes the frame.
    /// A failed destructive rebuild latches Unavailable.
    fn recreate_selected(&mut self, caps: vk::SurfaceCapabilitiesKHR, extent: vk::Extent2D) -> Result<()> {
        if self.is_unusable() {
            return Err("cannot recreate an unavailable Vulkan presentation context".into());
        }
        if extent.width == 0 || extent.height == 0 {
            self.reconfigure = true;
            return Ok(());
        }
        let previous = self.presentation;
        self.presentation = PresentationState::Unavailable;
        let result = (|| {
            #[cfg(test)]
            self.rebuild_checkpoint(RebuildPoint::WaitIdle)?;
            // SAFETY: the context owns this device; idle precedes old-generation destruction.
            unsafe {
                self.device.device_wait_idle().map_err(|err| self.handle_vk_error("device_wait_idle", err))?;
            }
            self.cleanup_swapchain();
            #[cfg(test)]
            self.rebuild_checkpoint(RebuildPoint::Teardown)?;
            self.create_swapchain(caps, extent)?;
            #[cfg(test)]
            self.rebuild_checkpoint(RebuildPoint::Swapchain)?;
            self.create_present_semaphores()?;
            self.create_image_views()?;
            self.create_depth_images()?;
            self.render_pass = self.create_render_pass()?;
            #[cfg(test)]
            self.rebuild_checkpoint(RebuildPoint::RenderPass)?;
            self.framebuffers = self.create_framebuffers()?;
            self.allocate_command_buffers()?;
            #[cfg(test)]
            self.rebuild_checkpoint(RebuildPoint::Commands)?;
            Ok(())
        })();
        if result.is_ok() {
            self.reconfigure = false;
            self.presentation = previous;
        }
        result
    }

    /// Inject a normal Result error after real guarded construction, leaving cleanup unchanged.
    #[cfg(test)]
    fn rebuild_checkpoint(&self, point: RebuildPoint) -> Result<()> {
        if self.rebuild_failure == Some(point) {
            Err(format!("injected swapchain reconstruction: {point:?}"))
        } else {
            Ok(())
        }
    }

    /// Creates the Vulkan swapchain that backs presentation to the native window.
    fn create_swapchain(&mut self, surface_caps: vk::SurfaceCapabilitiesKHR, extent: vk::Extent2D) -> Result<()> {
        let composition = Self::opaque_window_composition(surface_caps.supported_composite_alpha)?;

        let formats = unsafe {
            self.surface
                .loader
                .get_physical_device_surface_formats(self.surface.physical, self.surface.raw)
                .map_err(|err| self.surface.failure("get_surface_formats", err))?
        };

        let present_modes = unsafe {
            self.surface
                .loader
                .get_physical_device_surface_present_modes(self.surface.physical, self.surface.raw)
                .map_err(|err| self.surface.failure("get_surface_present_modes", err))?
        };

        #[cfg(test)]
        let formats = surface_tests::surface_formats(formats);
        let surface_format = Self::choose_surface_format(&formats)?;
        let present_mode = Self::choose_present_mode(&present_modes);
        self.core
            .image_extent(surface_format.format, extent.width, extent.height, vk::ImageUsageFlags::COLOR_ATTACHMENT)?;
        let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT;
        let usage = {
            let format = surface_format.format;
            let requested = usage | vk::ImageUsageFlags::TRANSFER_SRC;
            let supported = surface_caps.supported_usage_flags;
            #[cfg(test)]
            let supported = surface_tests::WINDOW_PROBE.with_borrow(|slot| {
                if slot.as_ref().is_some_and(|p| p.render_only) {
                    supported & usage
                } else {
                    supported
                }
            });
            if supported.contains(requested)
                && presentation_bgra(format).is_some()
                && self.core.copy_source(format)
                && self.core.image_extent(format, extent.width, extent.height, requested).is_ok()
            {
                requested
            } else {
                usage
            }
        };
        let mut image_count = (surface_caps.min_image_count + 1).max(2);
        if surface_caps.max_image_count > 0 {
            image_count = image_count.min(surface_caps.max_image_count);
        }

        let queue_family_indices = [self.queue_indices.graphics_family, self.queue_indices.present_family];

        let mut create_info = vk::SwapchainCreateInfoKHR::default()
            .surface(self.surface.raw)
            .min_image_count(image_count)
            .image_format(surface_format.format)
            .image_color_space(surface_format.color_space)
            .image_extent(extent)
            .image_array_layers(1)
            .image_usage(usage)
            .pre_transform(surface_caps.current_transform)
            .composite_alpha(composition)
            .present_mode(present_mode)
            // A clipped swapchain can leave obscured pixels undefined.
            .clipped(!usage.contains(vk::ImageUsageFlags::TRANSFER_SRC))
            .image_sharing_mode(vk::SharingMode::EXCLUSIVE);

        if self.queue_indices.graphics_family != self.queue_indices.present_family {
            create_info = create_info
                .image_sharing_mode(vk::SharingMode::CONCURRENT)
                .queue_family_indices(&queue_family_indices);
        }

        // Do not publish a swapchain until its image list can also be queried. The guard closes
        // the otherwise easy-to-miss leak when `get_swapchain_images` fails.
        #[cfg(test)]
        surface_tests::record_swapchain_create(surface_format.format);
        let swapchain = ResourceGuard::new(
            unsafe { self.swapchain_loader.create_swapchain(&create_info, None) }.map_err(|err| self.surface.failure("create_swapchain failed", err))?,
            |swapchain| unsafe { self.swapchain_loader.destroy_swapchain(swapchain, None) },
        );
        let images =
            unsafe { self.swapchain_loader.get_swapchain_images(*swapchain.get()) }.map_err(|err| self.surface.failure("get_swapchain_images", err))?;
        let previous = std::mem::replace(&mut self.swapchain, swapchain.into_inner());
        if previous != vk::SwapchainKHR::null() {
            unsafe { self.swapchain_loader.destroy_swapchain(previous, None) };
        }
        self.swapchain_images = images;
        self.swapchain_format = surface_format.format;
        {
            self.swapchain_usage = usage;
        }
        self.extent = extent;

        Ok(())
    }

    /// Creates image views for every swapchain image.
    fn create_image_views(&mut self) -> Result<()> {
        // Keep every newly created view guarded until the full image set succeeds; `collect` over
        // raw Vulkan handles would leak the successful prefix on the first error.
        let mut pending = Vec::with_capacity(self.swapchain_images.len());
        for &image in &self.swapchain_images {
            let components = vk::ComponentMapping {
                r: vk::ComponentSwizzle::IDENTITY,
                g: vk::ComponentSwizzle::IDENTITY,
                b: vk::ComponentSwizzle::IDENTITY,
                a: vk::ComponentSwizzle::IDENTITY,
            };
            let subresource_range = vk::ImageSubresourceRange {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                base_mip_level: 0,
                level_count: 1,
                base_array_layer: 0,
                layer_count: 1,
            };
            let view_info = vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(self.swapchain_format)
                .components(components)
                .subresource_range(subresource_range);
            let view = unsafe { self.device.create_image_view(&view_info, None) }.map_err(|err| format!("create_image_view failed: {err:?}"))?;
            pending.push(ResourceGuard::new(view, |view| unsafe { self.device.destroy_image_view(view, None) }));
            #[cfg(test)]
            self.rebuild_checkpoint(RebuildPoint::View(pending.len() - 1))?;
        }
        let views = pending.into_iter().map(|view| view.into_inner()).collect();
        for previous in std::mem::replace(&mut self.swapchain_image_views, views) {
            unsafe { self.device.destroy_image_view(previous, None) };
        }
        Ok(())
    }

    /// Builds the shared render pass used for UI and application graphics.
    fn create_render_pass(&self) -> Result<vk::RenderPass> {
        pass::create(
            &self.device,
            self.signature(),
            vk::ImageLayout::PRESENT_SRC_KHR,
            Some(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL),
        )
    }

    /// Creates one framebuffer per swapchain image view.
    fn create_framebuffers(&self) -> Result<Vec<vk::Framebuffer>> {
        let mut pending = Vec::with_capacity(self.swapchain_image_views.len());
        for (index, &view) in self.swapchain_image_views.iter().enumerate() {
            let depth_view = self.depth_images.get(index).map(|image| image.view()).unwrap_or(vk::ImageView::null());
            let attachments = [view, depth_view];
            let framebuffer_info = vk::FramebufferCreateInfo::default()
                .render_pass(self.render_pass)
                .attachments(&attachments)
                .width(self.extent.width)
                .height(self.extent.height)
                .layers(1);
            let framebuffer =
                unsafe { self.device.create_framebuffer(&framebuffer_info, None) }.map_err(|err| format!("create_framebuffer failed: {err:?}"))?;
            pending.push(ResourceGuard::new(framebuffer, |framebuffer| unsafe {
                self.device.destroy_framebuffer(framebuffer, None)
            }));
            #[cfg(test)]
            self.rebuild_checkpoint(RebuildPoint::Framebuffer(pending.len() - 1))?;
        }
        Ok(pending.into_iter().map(|framebuffer| framebuffer.into_inner()).collect())
    }

    /// Creates the shared command pool used for graphics and transient copy work.
    fn create_command_pool(&self) -> Result<vk::CommandPool> {
        let pool_info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(self.queue_indices.graphics_family)
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        unsafe { self.device.create_command_pool(&pool_info, None) }.map_err(|err| format!("create_command_pool failed: {err:?}"))
    }

    /// Each reusable graphics command buffer belongs to its waited frame-slot fence.
    fn allocate_command_buffers(&mut self) -> Result<()> {
        let alloc_info = vk::CommandBufferAllocateInfo::default()
            .command_pool(self.command_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(self.max_frames_in_flight as u32);
        // Allocate replacement buffers before releasing the currently valid set.
        let buffers = unsafe { self.device.allocate_command_buffers(&alloc_info) }.map_err(|err| format!("allocate_command_buffers failed: {err:?}"))?;
        let previous = std::mem::replace(&mut self.command_buffers, buffers);
        if !previous.is_empty() {
            unsafe { self.device.free_command_buffers(self.command_pool, &previous) };
        }
        Ok(())
    }

    /// Swapchain image ownership, rather than frame-slot graphics completion, protects present waits.
    fn create_present_semaphores(&mut self) -> Result<()> {
        let mut candidates = Vec::new();
        candidates.try_reserve_exact(self.swapchain_images.len()).map_err(|error| error.to_string())?;
        for _ in &self.swapchain_images {
            let raw = unsafe { self.device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) }
                .map_err(|error| format!("create presentation semaphore: {error:?}"))?;
            candidates.push(ResourceGuard::new(raw, |raw| unsafe { self.device.destroy_semaphore(raw, None) }));
            #[cfg(test)]
            self.rebuild_checkpoint(RebuildPoint::PresentSemaphore(candidates.len() - 1))?;
        }
        self.render_finished_semaphores = candidates.into_iter().map(ResourceGuard::into_inner).collect();
        Ok(())
    }

    /// Per-frame fences protect command buffers, acquire waits and transfer completion.
    fn create_sync_objects(&mut self) -> Result<()> {
        let semaphore_info = vk::SemaphoreCreateInfo::default();
        let fence_info = vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED);

        // Build a complete replacement set under guards. A failure in any frame slot destroys all
        // semaphores/fences created for earlier slots and preserves the installed set.
        let mut image_available = Vec::with_capacity(self.max_frames_in_flight);
        let mut fences = Vec::with_capacity(self.max_frames_in_flight);

        for _ in 0..self.max_frames_in_flight {
            unsafe {
                let image_available_handle = self
                    .device
                    .create_semaphore(&semaphore_info, None)
                    .map_err(|err| format!("create_semaphore failed: {err:?}"))?;
                let image_available_guard = ResourceGuard::new(image_available_handle, |semaphore| self.device.destroy_semaphore(semaphore, None));
                let fence_handle = self
                    .device
                    .create_fence(&fence_info, None)
                    .map_err(|err| format!("create_fence failed: {err:?}"))?;
                let fence_guard = ResourceGuard::new(fence_handle, |fence| self.device.destroy_fence(fence, None));

                image_available.push(image_available_guard);
                fences.push(fence_guard);
            }
        }

        let image_available = image_available.into_iter().map(|guard| guard.into_inner()).collect();
        let fences = fences.into_iter().map(|guard| guard.into_inner()).collect();
        for semaphore in std::mem::replace(&mut self.image_available_semaphores, image_available) {
            unsafe { self.device.destroy_semaphore(semaphore, None) };
        }
        for fence in std::mem::replace(&mut self.in_flight_fences, fences) {
            unsafe { self.device.destroy_fence(fence, None) };
        }

        Ok(())
    }

    /// Destroys resources that depend on the current swapchain and framebuffer set.
    fn cleanup_swapchain(&mut self) {
        unsafe {
            for semaphore in self.render_finished_semaphores.drain(..) {
                self.device.destroy_semaphore(semaphore, None);
            }
            // Only swapchain-dependent resources are destroyed here. The permanent command pool,
            // device, queues, and synchronization objects live until `Drop`.
            for &framebuffer in &self.framebuffers {
                self.device.destroy_framebuffer(framebuffer, None);
            }
            self.framebuffers.clear();

            if !self.command_buffers.is_empty() {
                self.device.free_command_buffers(self.command_pool, &self.command_buffers);
                self.command_buffers.clear();
            }

            for &view in &self.swapchain_image_views {
                self.device.destroy_image_view(view, None);
            }
            self.swapchain_image_views.clear();
            for mut depth in self.depth_images.drain(..) {
                depth.destroy(&self.device);
            }

            if self.render_pass != vk::RenderPass::null() {
                self.device.destroy_render_pass(self.render_pass, None);
                self.render_pass = vk::RenderPass::null();
            }

            if self.swapchain != vk::SwapchainKHR::null() {
                self.swapchain_loader.destroy_swapchain(self.swapchain, None);
                self.swapchain = vk::SwapchainKHR::null();
            }
        }
    }

    /// Waits for the current slot so its submitted owners can retire before acquiring a new image.
    fn wait_for_frame_slot(&mut self) -> Result<()> {
        if self.core.check().is_err() {
            return Err("device is lost; VulkanContext is disabled".into());
        }
        // Never reuse a binary acquire semaphore or swapchain image left outstanding by an earlier
        // post-acquire failure. The fatal policy makes this check finite instead of waiting on an
        // unsignaled fence that was reset but never submitted.
        self.presentation.ensure_ready()?;
        let fence = self.in_flight_fences[self.current_frame];
        // SAFETY: This context owns the live slot fence and has no outstanding acquisition.
        unsafe {
            self.device
                .wait_for_fences(&[fence], true, u64::MAX)
                .map_err(|err| self.handle_vk_error("wait_for_fences", err))?;
        }
        #[cfg(test)]
        surface_tests::record_waited_slot(fence);
        Ok(())
    }

    /// Acquires from the slot whose prior work the caller has just waited for and collected.
    fn acquire_frame(&mut self) -> std::result::Result<AcquiredVulkanFrame, FrameError> {
        let frame = self.current_frame;
        #[cfg(test)]
        if surface_tests::reject_acquire() {
            return self.recover_acquisition();
        }
        #[cfg(test)]
        surface_tests::record_acquire();
        // SAFETY: The ready slot belongs to this generation and owns an unused acquire semaphore.
        match unsafe {
            self.swapchain_loader
                .acquire_next_image(self.swapchain, u64::MAX, self.image_available_semaphores[frame], vk::Fence::null())
        } {
            Ok((image_index, suboptimal)) => {
                // Publish the ownership transition only after Vulkan has returned a real image and
                // signaled this frame slot's acquire semaphore.
                self.presentation.acquire_succeeded()?;
                #[cfg(test)]
                let suboptimal = suboptimal | std::mem::take(&mut self.force_suboptimal);
                Ok(AcquiredVulkanFrame { frame, image_index, suboptimal })
            }
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => self.recover_acquisition(),
            Err(err) => Err(FrameError::new(self.handle_vk_error("acquire_next_image", err))),
        }
    }

    /// An acquisition error owns no token. A successful rebuild keeps Ready and returns
    /// the established transient frame error; only reconstruction failure is terminal.
    fn recover_acquisition(&mut self) -> std::result::Result<AcquiredVulkanFrame, FrameError> {
        self.presentation.ensure_ready()?;
        self.recreate_swapchain()?;
        Err(FrameError::window_retry("Vulkan swapchain changed during frame acquisition"))
    }

    /// Executes one complete Vulkan frame from an acquired image through submit and present.
    fn draw_frame(
        &mut self,
        acquired: AcquiredVulkanFrame,
        clear_values: [vk::ClearValue; 2],
        commands: &mut Vec<PreparedBlock>,
        generic: &mut generic::Executor,
        work: &mut WindowWork,
    ) -> std::result::Result<(), FrameError> {
        // Every exit after acquisition commits synchronization before reporting whether the
        // frame was accepted. Uncertain native work permanently disables the presentation path.
        let result = self.draw_acquired_frame(acquired, clear_values, commands, generic, work);
        match self.presentation.finish(result)? {
            PresentOutcome::Accepted => Ok(()),
            PresentOutcome::Rejected => Err(FrameError::new("Vulkan presentation rejected an out-of-date swapchain after submission")),
        }
    }

    /// Performs the fallible native work for one already-acquired swapchain image.
    fn draw_acquired_frame(
        &mut self,
        acquired: AcquiredVulkanFrame,
        clear_values: [vk::ClearValue; 2],
        commands: &mut Vec<PreparedBlock>,
        generic: &mut generic::Executor,
        work: &mut WindowWork,
    ) -> Result<PresentOutcome> {
        if self.core.check().is_err() {
            return Err("device is lost; VulkanContext is disabled".into());
        }
        // Finish has already checked all prepared blocks and acquired their matching image.
        let AcquiredVulkanFrame { frame, image_index, suboptimal } = acquired;
        debug_assert_eq!(frame, self.current_frame);
        let fence = self.in_flight_fences[frame];

        // UI drawing and custom rendering share one graphics command buffer per acquired image.
        let command_buffer = self.command_buffers[frame];
        self.record_command_buffer(command_buffer, image_index, clear_values, commands, generic, work)?;
        let wait_semaphores = [self.image_available_semaphores[frame]];
        // Include depth attachment work when reusing the acquired image's private depth backing.
        let wait_stages = [vk::PipelineStageFlags::ALL_GRAPHICS];
        let signal_semaphores = [self.render_finished_semaphores[image_index as usize]];

        let submit_info = vk::SubmitInfo::default()
            .wait_semaphores(&wait_semaphores)
            .wait_dst_stage_mask(&wait_stages)
            .command_buffers(std::slice::from_ref(&command_buffer))
            .signal_semaphores(&signal_semaphores);
        let submit_infos = [submit_info];

        // SAFETY: Recording has completed on the waited slot. The acquired transaction owns
        // its fence and semaphore until successful presentation or terminal failure.
        let submit_result = unsafe {
            // Keep the fence signaled throughout every fallible CPU recording and transfer-submit
            // step. Reset it only when the graphics submission is fully assembled. If reset or
            // queue submission fails, the outer acquired-frame transaction becomes fatal and no
            // later frame can wait on or reuse this slot.
            self.device.reset_fences(&[fence]).map_err(|err| self.handle_vk_error("reset_fences", err))?;
            // Install native owners before the driver can observe this submission. An error
            // leaves them retained under the terminal acquired-frame state until idle/teardown.
            generic.submitted(fence, std::mem::take(commands), work.capture.take(), work.batch.take());
            #[cfg(feature = "test-support")]
            crate::gpu::testing::submitting();
            self.device.queue_submit(self.graphics_queue, &submit_infos, fence)
        };
        #[cfg(test)]
        let submit_result = surface_tests::submit_result(submit_result);
        submit_result.map_err(|err| self.handle_vk_error("queue_submit", err))?;

        work.submitted = true;
        let swapchains = [self.swapchain];
        let image_indices = [image_index];
        let present_info = vk::PresentInfoKHR::default()
            .wait_semaphores(&signal_semaphores)
            .swapchains(&swapchains)
            .image_indices(&image_indices);

        let present_result = unsafe { self.swapchain_loader.queue_present(self.present_queue, &present_info) };
        #[cfg(test)]
        let present_result = surface_tests::present_result(present_result);
        let (outcome, reconfigure) = match present_result {
            Ok(present_suboptimal) => (PresentOutcome::Accepted, suboptimal || present_suboptimal),
            // Vulkan still queues the semaphore wait in this case. Rebuild waits for idle
            // before destroying that generation, or defers if there is no drawable.
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => (PresentOutcome::Rejected, true),
            Err(err) => return Err(self.handle_vk_error("queue_present", err)),
        };

        if reconfigure {
            self.recreate_swapchain()?;
        }

        self.current_frame = (self.current_frame + 1) % self.max_frames_in_flight;

        Ok(outcome)
    }

    /// Records the graphics command buffer by replaying queued UI and custom commands in order.
    fn record_command_buffer(
        &mut self,
        command_buffer: vk::CommandBuffer,
        image_index: u32,
        clear_values: [vk::ClearValue; 2],
        commands: &[PreparedBlock],
        generic: &generic::Executor,
        work: &WindowWork,
    ) -> Result<()> {
        // The caller retains the command owners during replay and moves them into the ledger
        // only after this command buffer is ready to submit.
        let begin_info = vk::CommandBufferBeginInfo::default();
        unsafe {
            self.device
                .begin_command_buffer(command_buffer, &begin_info)
                .map_err(|err| format!("begin_command_buffer failed: {err:?}"))?;
        }

        if let Some(batch) = &work.batch {
            offscreen::Offscreen::record_batch(&self.device, batch.default_pass, command_buffer, generic, &batch.passes.items)?;
        }

        let render_pass_info = vk::RenderPassBeginInfo::default()
            .render_pass(self.render_pass)
            .framebuffer(self.framebuffers[image_index as usize])
            .render_area(vk::Rect2D {
                offset: vk::Offset2D { x: 0, y: 0 },
                extent: self.extent,
            })
            .clear_values(&clear_values);

        unsafe {
            if let Some(pool) = commands.iter().find_map(PreparedBlock::query_pool) {
                pool.reset(command_buffer);
            }
            self.device
                .cmd_begin_render_pass(command_buffer, &render_pass_info, vk::SubpassContents::INLINE);
        }

        let extent = crate::gpu::abi::Size {
            width: self.extent.width as i32,
            height: self.extent.height as i32,
        };
        for block in commands {
            generic.record(command_buffer, block, extent, extent, self.signature())?;
        }

        unsafe {
            self.device.cmd_end_render_pass(command_buffer);
            if let Some(pool) = commands.iter().find_map(PreparedBlock::query_pool) {
                pool.feedback.finish(command_buffer);
            }
            if let Some(pixels) = &work.capture {
                if self.swapchain_usage.contains(vk::ImageUsageFlags::TRANSFER_SRC) {
                    pixels.encode(command_buffer, self.swapchain_images[image_index as usize], true);
                } else {
                    let source = work
                        .batch
                        .as_ref()
                        .and_then(|b| b.passes.items.last())
                        .and_then(|p| p.target.as_ref())
                        .ok_or("missing intermediate capture source")?;
                    pixels.encode(command_buffer, source.state.image.native.raw, false);
                }
            }
            if work.batch.is_some() {
                // Supply the wait_gpu dependency in this graphics submit.
                // Later queue work cannot pass the final writes or readback.
                self.device.cmd_pipeline_barrier(
                    command_buffer,
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::DependencyFlags::empty(),
                    &[vk::MemoryBarrier::default()
                        .src_access_mask(vk::AccessFlags::MEMORY_WRITE)
                        .dst_access_mask(vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE)],
                    &[],
                    &[],
                );
            }
            self.device
                .end_command_buffer(command_buffer)
                .map_err(|err| format!("end_command_buffer failed: {err:?}"))?;
        }

        Ok(())
    }

    /// Preserve opaque window composition without submitting an unsupported native bit.
    /// Other modes require a separate pixel-alpha contract and are not fallback policies.
    fn opaque_window_composition(supported: vk::CompositeAlphaFlagsKHR) -> Result<vk::CompositeAlphaFlagsKHR> {
        if supported.contains(vk::CompositeAlphaFlagsKHR::OPAQUE) {
            Ok(vk::CompositeAlphaFlagsKHR::OPAQUE)
        } else {
            Err("Vulkan surface does not support opaque window composition".to_owned())
        }
    }

    /// Prefer linear BGRA8. Explicit passes require a describable fallback.
    fn choose_surface_format(available_formats: &[vk::SurfaceFormatKHR]) -> Result<vk::SurfaceFormatKHR> {
        available_formats
            .iter()
            .cloned()
            .find(|format| format.format == vk::Format::B8G8R8A8_UNORM)
            .or_else(|| available_formats.iter().copied().find(|row| presentation_color(row.format).is_some()))
            .ok_or_else(|| "Vulkan surface advertises no usable formats".into())
    }

    /// Finds a depth format supported for depth-stencil attachments on the selected device.
    fn find_depth_format(instance: &ash::Instance, physical_device: vk::PhysicalDevice) -> Result<vk::Format> {
        let candidates = [vk::Format::D32_SFLOAT, vk::Format::D32_SFLOAT_S8_UINT, vk::Format::D24_UNORM_S8_UINT];
        for &format in &candidates {
            let props = unsafe { instance.get_physical_device_format_properties(physical_device, format) };
            if props.optimal_tiling_features.contains(vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT) {
                return Ok(format);
            }
        }
        Err("no supported depth format found".into())
    }

    /// Prefers mailbox presentation when available, otherwise falls back to FIFO.
    fn choose_present_mode(available_present_modes: &[vk::PresentModeKHR]) -> vk::PresentModeKHR {
        if available_present_modes.contains(&vk::PresentModeKHR::MAILBOX) {
            vk::PresentModeKHR::MAILBOX
        } else {
            vk::PresentModeKHR::FIFO
        }
    }

    /// Resolves the swapchain extent from surface caps and the requested window size.
    fn choose_extent(capabilities: &vk::SurfaceCapabilitiesKHR, width: u32, height: u32) -> vk::Extent2D {
        if capabilities.current_extent.width != u32::MAX {
            capabilities.current_extent
        } else if width == 0 || height == 0 {
            vk::Extent2D { width, height }
        } else {
            vk::Extent2D {
                width: width.clamp(capabilities.min_image_extent.width, capabilities.max_image_extent.width),
                height: height.clamp(capabilities.min_image_extent.height, capabilities.max_image_extent.height),
            }
        }
    }

    /// Converts a Vulkan error into a user-facing string and latches device-lost state.
    fn handle_vk_error(&mut self, op: &str, err: vk::Result) -> String {
        self.surface.failure(op, err)
    }

    /// Leave an unacquired frame alone. An abandoned acquisition disables further presentation.
    fn abandon_acquired_frame(&mut self) {
        // VulkanFrame's panic guard calls this before allowing another backend operation.
        self.presentation.abandon();
    }

    /// Returns whether native rendering must remain disabled for the rest of this context's life.
    fn is_unusable(&self) -> bool {
        // Actual device loss and an abandoned acquired-frame transaction are both permanent here;
        // this example deliberately chooses a simple fatal policy instead of partial sync repair.
        self.core.check().is_err() || self.surface.lost.get() || self.presentation.is_unavailable()
    }
    /// Recreates the per-swapchain-image depth attachments for the current extent.
    fn create_depth_images(&mut self) -> Result<()> {
        // A failed nth attachment must clean the first n-1 and leave the installed set alone.
        let mut attachments = Vec::with_capacity(self.swapchain_images.len());
        for _ in &self.swapchain_images {
            attachments.push(self.create_depth_attachment(self.extent)?.guarded(&self.device));
            #[cfg(test)]
            self.rebuild_checkpoint(RebuildPoint::Depth(attachments.len() - 1))?;
        }
        let attachments = attachments.into_iter().map(ResourceGuard::into_inner).collect();
        for mut previous in std::mem::replace(&mut self.depth_images, attachments) {
            previous.destroy(&self.device);
        }
        Ok(())
    }

    /// Creates one depth attachment image and transitions it into attachment layout.
    fn create_depth_attachment(&self, extent: vk::Extent2D) -> Result<ImageResource> {
        let aspect = if Self::has_stencil_component(self.depth_format) {
            vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL
        } else {
            vk::ImageAspectFlags::DEPTH
        };
        let size = crate::gpu::abi::Size {
            width: extent.width as i32,
            height: extent.height as i32,
        };
        let native = generic::Image::allocate(&self.core, size, self.depth_format, vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT, aspect)?;
        Ok(ImageResource { native: Some(native) })
    }

    /// Returns whether the chosen depth format also carries a stencil component.
    fn has_stencil_component(format: vk::Format) -> bool {
        matches!(format, vk::Format::D32_SFLOAT_S8_UINT | vk::Format::D24_UNORM_S8_UINT)
    }
}

impl Drop for VulkanContext {
    fn drop(&mut self) {
        unsafe {
            // The drop order mirrors creation order in reverse: wait for the device to go idle,
            // destroy per-frame sync/swapchain resources, then tear down the command pool.
            // The shared surface and device owners release their own parents afterward.
            self.core.wait_idle();

            for &fence in &self.in_flight_fences {
                self.device.destroy_fence(fence, None);
            }
            for &semaphore in &self.image_available_semaphores {
                self.device.destroy_semaphore(semaphore, None);
            }
            self.cleanup_swapchain();

            if self.command_pool != vk::CommandPool::null() {
                self.device.destroy_command_pool(self.command_pool, None);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct QueueFamilyIndices {
    graphics_family: u32,
    present_family: u32,
}
impl VulkanContext {}

#[cfg(test)]
mod tests {

    use super::*;

    /// Every defined combination, including defensive empty input, has one policy.
    #[test]
    fn window_composition_requires_advertised_opaque_support() {
        for bits in 0..16 {
            let supported = vk::CompositeAlphaFlagsKHR::from_raw(bits);
            let result = VulkanContext::opaque_window_composition(supported);
            if supported.contains(vk::CompositeAlphaFlagsKHR::OPAQUE) {
                assert!(result == Ok(vk::CompositeAlphaFlagsKHR::OPAQUE));
            } else {
                assert_eq!(result.err().unwrap(), "Vulkan surface does not support opaque window composition");
            }
        }
    }

    /// Every phase/result pair has an explicit terminal or successful outcome.
    #[test]
    fn only_successful_completion_of_an_acquired_frame_restores_ready() {
        for initial in [PresentationState::Ready, PresentationState::Acquired, PresentationState::Unavailable] {
            for succeeded in [false, true] {
                let mut state = initial;
                let result = state.finish(if succeeded { Ok(7) } else { Err("original native error".into()) });
                if initial == PresentationState::Acquired && succeeded {
                    assert_eq!(result, Ok(7));
                    assert_eq!(state, PresentationState::Ready);
                } else {
                    assert!(result.is_err());
                    assert_eq!(state, PresentationState::Unavailable);
                    if !succeeded && initial != PresentationState::Ready {
                        assert_eq!(result, Err("original native error".into()));
                    } else {
                        assert_eq!(result, Err("invalid Vulkan presentation state at frame completion".into()));
                    }
                }
            }
        }
    }

    /// Verifies every post-acquire failure and panic permanently closes the frame lifecycle.
    #[test]
    fn acquired_frame_failure_is_fatal_while_success_returns_to_ready() {
        let mut state = PresentationState::Ready;
        state.ensure_ready().unwrap();
        state.acquire_succeeded().unwrap();
        assert_eq!(state, PresentationState::Acquired);

        let error = state.finish::<()>(Err(String::from("injected record failure"))).unwrap_err();
        assert_eq!(error, "injected record failure");
        assert!(state.is_unavailable());
        assert!(state.ensure_ready().is_err(), "a failed acquired frame must reject all later acquisition");

        let mut successful = PresentationState::Ready;
        successful.acquire_succeeded().unwrap();
        successful.finish(Ok(())).unwrap();
        assert_eq!(successful, PresentationState::Ready);

        successful.acquire_succeeded().unwrap();
        successful.abandon();
        assert!(successful.is_unavailable(), "panic-style abandonment must use the same fatal latch");
    }
}
