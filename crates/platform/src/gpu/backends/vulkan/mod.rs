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

use neocogi_platform::render::abi::{RenderError, Size};
use std::rc::Rc;

use crate::gpu::{open_error::OpenError, native_window::NativeWindow};
use ash::{Entry, khr, vk};
use neocogi_platform::render::prelude::*;

use crate::gpu::construction_guard::ResourceGuard;

mod completion;
pub(crate) use completion::CompletionFence;
mod queries;
pub(crate) use queries::QueryPool;
mod dispatch;
mod offscreen;
mod pass;
mod renderer;
use crate::gpu::replay::{self, DirectPass};
#[cfg(test)]
use crate::gpu::sampled_fixture as sampled;
pub(crate) use renderer::PreparedBlock;
pub use renderer::{Backend, Core, Texture as Image};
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
    executor: renderer::Executor,
    /// Lazy render pass only. All targets use the same graphics slots.
    offscreen: Option<offscreen::Offscreen>,
    /// Native Vulkan state owned exclusively by the backend.
    context: VulkanContext,
}

/// Raw window copies preserve stored bytes in either RGBA or BGRA order.
fn presentation_bgra(format: vk::Format) -> Option<bool> {
    match format {
        vk::Format::R8G8B8A8_UNORM | vk::Format::R8G8B8A8_SRGB => Some(false),
        vk::Format::B8G8R8A8_UNORM | vk::Format::B8G8R8A8_SRGB => Some(true),
        _ => None,
    }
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
        let executor = renderer::Executor::new(context.core.clone())?;

        Ok(Self { offscreen: None, context, executor })
    }

    /// Retains only physical device lifetime; queued work and input remain with their existing owners.
    #[cfg(test)]
    pub(crate) fn core(&self) -> Rc<Core> {
        self.context.core.clone()
    }
    /// Borrow the physical owner without adding a second core to the device.
    pub(crate) fn core_ref(&self) -> &Rc<Core> {
        &self.context.core
    }
    /// New queue submissions require the full renderer lifecycle to remain usable.
    /// Previously issued proofs can still be observed after a presentation failure.
    pub(crate) fn insert_fence(&mut self, state: &mut crate::gpu::native::IssueState) -> Result<CompletionFence> {
        self.ensure_usable()?;
        CompletionFence::insert(&mut self.executor, state)
    }

    /// Reserve the source, staging and synchronization before issuing the copy.
    pub(crate) fn issue_read_pixels(
        &mut self,
        state: &mut crate::gpu::native::IssueState,
        image: &Rc<Image>,
        read: crate::gpu::readback::PixelRead,
    ) -> Result<CompletionFence> {
        self.ensure_usable()?;
        CompletionFence::read_pixels(&mut self.executor, image, read, state)
    }
    /// Every public native-work entry checks the genuine retained lifecycle owners.
    /// Collection, diagnostics and destruction remain available after terminal failure.
    pub(crate) fn ensure_usable(&self) -> Result<()> {
        if self.context.is_unusable() || self.executor.unusable() {
            Err("Vulkan renderer is unavailable after a native lifecycle failure".into())
        } else {
            Ok(())
        }
    }

    /// Provision a peer swapchain on the original instance, physical device
    /// and present family. A failed attempt restores the selected generation.
    pub(crate) fn open_window(&mut self, window: NativeWindow, size: Size) -> Result<(WindowTarget, Rc<SurfaceObserver>)> {
        self.ensure_usable()?;
        let ctx = &mut self.context;
        ctx.presentation.ensure_ready()?;
        if size.width <= 0 || size.height <= 0 {
            return Err("initial Vulkan extent must be positive".into());
        }
        let selected = &ctx.window.surface;
        let (display, handle) = window.handles();
        if std::mem::discriminant(&display) != std::mem::discriminant(&selected.window.handles().0) {
            return Err("window requires another Vulkan instance extension".into());
        }
        // SAFETY: SDL supplies a matching pair for the same display API.
        // The new observer owns that pair through destruction of its surface.
        let raw = unsafe { ash_window_handle::create_surface(&Entry::linked(), &ctx.core.instance, display, handle, None) }
            .map_err(|err| format!("create_surface failed: {err:?}"))?;
        let surface = Rc::new(SurfaceObserver {
            core: ctx.core.clone(),
            loader: selected.loader.clone(),
            raw,
            physical: selected.physical,
            window,
            lost: false.into(),
        });
        // SAFETY: both query handles and the existing queue family belong
        // to this instance and the live surface has not escaped.
        let supported = unsafe {
            surface.loader.get_physical_device_surface_support(surface.physical, ctx.queue_indices.present_family, raw)
        }.map_err(|err| surface.failure("check present queue", err))?;
        if !supported {
            return Err("window is incompatible with the device present queue".into());
        }
        let (caps, extent) = surface.select()?;
        let mut peer = WindowTarget::new(surface.clone(), ctx.window.swapchain_loader.clone(), size.width as u32, size.height as u32);
        // Reuse construction and rollback of individual swapchain resources.
        // No acquire or queue submission occurs during this transaction.
        std::mem::swap(&mut ctx.window, &mut peer);
        let ready = ctx.presentation;
        let result = ctx.recreate_selected(caps, extent);
        ctx.presentation = ready;
        std::mem::swap(&mut ctx.window, &mut peer);
        result?;
        if peer.reconfigure {
            return Err("initial Vulkan drawable must be positive".into());
        }
        Ok((peer, surface))
    }

    /// Change only presentation. Both in-flight graphics slots stay on the device.
    pub(crate) fn replace_window(&mut self, next: WindowTarget) -> WindowTarget {
        assert!(Rc::ptr_eq(&self.context.core, &next.surface.core));
        std::mem::replace(&mut self.context.window, next)
    }

    /// Retains the window/surface lifetime without retaining mutable presentation state.
    pub(crate) fn surface_observer(&self) -> Rc<SurfaceObserver> {
        self.context.window.surface.clone()
    }

    /// Describe the selected swapchain generation. Rebuilds can select
    /// another supported format, so never cache this on a framebuffer view.
    pub(crate) fn presentation_info(&self, size: Size) -> std::result::Result<crate::gpu::abi::GpuTargetInfo, neocogi_com_sdk::NcStatus> {
        use crate::gpu::abi::{GpuTargetFormat as T, GpuTextureFormat as F, RENDER_E_BACKEND, RENDER_E_UNSUPPORTED};
        self.ensure_usable().map_err(|_| RENDER_E_BACKEND)?;
        let color = presentation_color(self.context.window.swapchain_format).ok_or(RENDER_E_UNSUPPORTED)?;
        let depth = match self.context.depth_format {
            vk::Format::D32_SFLOAT => T::Texture(F::Depth32Float),
            vk::Format::D24_UNORM_S8_UINT | vk::Format::D32_SFLOAT_S8_UINT => T::Depth24Plus,
            _ => return Err(RENDER_E_UNSUPPORTED),
        };
        let mut info = crate::gpu::resource::attachment::window_info(size, color, depth, 1);
        if self.context.window.swapchain_usage.contains(vk::ImageUsageFlags::TRANSFER_SRC) {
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

    /// Returns the current physical WSI extent for Rust callers recording a frame.
    pub fn drawable_size(&self) -> Result<Size> {
        self.context.window.surface.size()
    }

    /// Selects the authoritative WSI extent and completes any required generation
    /// change before preparing pipelines against its pass and attachment formats.
    /// Called by the frame constructor before any logical draws.
    pub(crate) fn prepare_window(&mut self, size: Size) -> std::result::Result<(), RenderError> {
        self.ensure_usable().map_err(FrameError::new)?;
        self.context.presentation.ensure_ready().map_err(FrameError::new)?;
        let (caps, extent) = self.context.window.surface.select().map_err(FrameError::new)?;
        crate::gpu::device::check_window_extent(
            size,
            SurfaceObserver::extent_size(extent).map_err(FrameError::new)?,
            "window drawable size changed during Vulkan frame preparation",
        )?;
        if self.context.window.reconfigure || self.context.window.extent != extent {
            self.context.recreate_selected(caps, extent).map_err(FrameError::new)?;
        }
        Ok(())
    }

    /// Realize a sparse pass and its dense framebuffer before recording.
    /// Allocation guards keep all failures private, including FBO rejection.
    pub(crate) fn create_attachments(&mut self, size: Size, init: crate::gpu::blit::PassInit<Image>) -> Result<Output> {
        self.ensure_usable()?;
        self.executor.collect()?;
        let core = &self.context.core;
        if self.offscreen.is_none() {
            self.offscreen = Some(offscreen::Offscreen::new(core)?);
        }
        let (image, set) = crate::gpu::blit::AttachmentSet::new(init, |format, samples| {
            let storage = renderer::sampled_format(format).ok_or("unsupported Vulkan attachment format")?;
            let (usage, aspect) = if !format.info().map_err(|_| "invalid attachment format")?.color_renderable {
                // A depth-only view exposes no stencil to samplers. For render
                // pass attachments Vulkan uses the aspects of the format.
                (depth_usage(), vk::ImageAspectFlags::DEPTH)
            } else {
                (output_usage(), vk::ImageAspectFlags::COLOR)
            };
            let native = if samples > 1 {
                renderer::Image::multisample(core, size, storage, aspect)?
            } else {
                renderer::Image::allocate(core, size, storage, usage, aspect)?
            };
            Ok(self.executor.own_color(native, size, format))
        })?;
        let depth_regions = set
            .depth
            .as_ref()
            .and_then(|depth| depth.init.region.as_ref().map(|transfer| (depth, transfer)))
            .map(|(depth, transfer)| offscreen::depth_regions(depth, transfer))
            .transpose()?
            .unwrap_or_default();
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
                renderer::Signature::colors(&set),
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
        let framebuffer = FramebufferAllocation {
            core: core.clone(),
            raw,
            pass: Some(pass.into_inner()),
        };
        Ok(Output {
            state: Rc::new(OutputState {
                #[cfg(any(test, feature = "test-support"))]
                target: replay::identity::<Backend>(&self.context.core, &image),
                image,
                colors: Some(set),
                depth_regions,
                framebuffer,
            }),
        })
    }

    /// Compile against this output’s exact subpass and declared inputs.
    pub(crate) fn prepare_pass_block(
        &mut self,
        block: &crate::gpu::record::PassCommands<Backend>,
        output: Option<&Output>,
        outputs: &[crate::gpu::blit::PassImages<Image>],
    ) -> std::result::Result<PreparedBlock, RenderError> {
        let (pass, signature) = match output {
            Some(output) => {
                let pass = if output.state.colors.is_some() {
                    output.state.color_pass().map_err(FrameError::new)?
                } else {
                    self.offscreen.as_ref().ok_or_else(|| FrameError::new("missing color pass"))?.render_pass
                };
                (pass, output.state.signature())
            }
            None => (self.context.window.render_pass, self.context.signature()),
        };
        self.executor.prepare_checked(block, pass, signature, outputs)
    }
    #[cfg(test)]
    /// Compiles immutable resources before acquiring or clearing a presentation target.
    fn lower_native(&mut self, block: &crate::gpu::record::PassCommands<Backend>, offscreen: bool) -> Result<PreparedBlock> {
        self.ensure_usable()?;
        if offscreen {
            if self.offscreen.is_none() {
                self.offscreen = Some(offscreen::Offscreen::new(&self.context.core)?);
            }
            return self.executor.prepare(
                block,
                self.offscreen.as_ref().expect("initialized above").render_pass,
                renderer::Signature::single(vk::Format::R8G8B8A8_UNORM, None),
            );
        }
        self.executor.prepare(block, self.context.window.render_pass, self.context.signature())
    }

    /// Reserve capacity before publishing a new buffer or geometry.
    pub(crate) fn reserve_linear(&mut self, source: &crate::gpu::resource::BufferVersion<Backend>) -> std::result::Result<(), String> {
        self.ensure_usable()?;
        self.executor.reserve_buffer(source)
    }
    /// Exclusively observe native writes during a standalone transfer.
    pub(crate) fn upload_state(&mut self) -> &mut crate::gpu::native::IssueState {
        &mut self.executor.upload_state
    }
    /// Trusted UI resource preparation never acquires or clears a rendering target.
    pub fn prepare_texture(&mut self, texture: Rc<crate::gpu::resource::TextureVersion<Backend>>) -> Result<()> {
        self.ensure_usable()?;
        self.executor.prepare_texture(texture)
    }

    /// Leave final conversion to the attachment format.
    fn color_to_vk_clear(float32: [f32; 4]) -> vk::ClearValue {
        vk::ClearValue { color: vk::ClearColorValue { float32 } }
    }
}

use crate::gpu::abi::{MAX_GRAPHICS_SUBMISSIONS_IN_FLIGHT as SLOTS, RENDER_E_BACKEND, RENDER_E_BUSY};
use crate::gpu::backends::Delivery;
use crate::gpu::device::{backend_driver::Prepared, batch::Issue};

/// A direct Rust frame does not have to allocate a second pass vector.
enum Passes {
    /// Holds the submitted storage through the last GPU use.
    Ordered(Vec<Prepared>),
    /// A direct Rust frame owns exactly one destination.
    Direct(Prepared),
    /// Headless test harness uses an independent target and command buffer.
    #[cfg(test)]
    Fixture(Vec<PreparedBlock>),
}

impl Passes {
    /// Borrow the entire painter sequence without copying command owners.
    fn items(&self) -> &[Prepared] {
        match self {
            Self::Ordered(list) => list,
            Self::Direct(pass) => std::slice::from_ref(pass),
            #[cfg(test)]
            Self::Fixture(blocks) => {
                unreachable!("headless target has {} separate commands", blocks.len())
            }
        }
    }
}

/// Exactly one owner for each slot's current use. An expired generation
/// proves completion to old receipts after the persistent fence is reused.
struct Batch {
    /// Render pass used by single-color image targets.
    default_pass: vk::RenderPass,
    /// In painter order, including clear-only attachments and query owners.
    passes: Passes,
    /// Physical allocations and any staging used by this invocation.
    uploads: renderer::Uploads,
    /// Remains independently readable after the slot retires.
    capture: Option<Rc<renderer::readback::Readback>>,
    /// Observed only by weak references in receipts.
    generation: Rc<()>,
}

impl Batch {
    /// The headless fixture retains blocks through the same fence poll.
    #[cfg(test)]
    fn fixture(blocks: Vec<PreparedBlock>) -> Self {
        Self {
            default_pass: vk::RenderPass::null(),
            passes: Passes::Fixture(blocks),
            uploads: Default::default(),
            capture: None,
            generation: Rc::new(()),
        }
    }
}

/// The context may hold an acquired image or a recording command buffer
/// at any point after admission. No native call is safe from an unwind
/// handler. Forbid reuse and leave cleanup to normal device shutdown.
struct GraphicsAttempt<'a>(&'a mut VulkanContext);

impl Drop for GraphicsAttempt<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.presentation = PresentationState::Unavailable;
        }
    }
}

impl VulkanRenderer {
    /// One graphics submission, regardless of destination count.
    pub(crate) fn render_batch(
        &mut self,
        passes: Vec<Prepared>,
        outputs: &[crate::gpu::blit::PassImages<Image>],
        capture: Option<&mut crate::gpu::readback::WindowCapture<CompletionFence>>,
        delivery: Delivery,
    ) -> Issue<CompletionFence> {
        self.submit_graphics(Passes::Ordered(passes), outputs, capture, delivery, None)
    }

    /// Retire a previous generation before any new upload, acquire or fence reset.
    fn select_slot(&mut self, delivery: Delivery) -> std::result::Result<usize, RenderError> {
        self.ensure_usable().map_err(FrameError::new)?;
        self.executor.collect().map_err(FrameError::new)?;
        let first = self.context.current_frame;
        if self.executor.slots[first].is_none() {
            return Ok(first);
        }
        let other = (first + 1) % SLOTS;
        if self.executor.slots[other].is_none() {
            return Ok(other);
        }
        if delivery == Delivery::Receipt {
            return Err(RENDER_E_BUSY.into());
        }
        self.context.wait_for_frame_slot().map_err(FrameError::new)?;
        self.executor.collect().map_err(FrameError::new)?;
        if self.executor.slots[first].is_some() {
            return Err(RENDER_E_BUSY.into());
        }
        Ok(first)
    }

    /// Build all native inputs, output passes and captures without writing
    /// user payloads. The last operation alone can select the swapchain.
    fn submit_graphics(
        &mut self,
        mut passes: Passes,
        outputs: &[crate::gpu::blit::PassImages<Image>],
        capture: Option<&mut crate::gpu::readback::WindowCapture<CompletionFence>>,
        delivery: Delivery,
        commands: Option<&crate::gpu::record::PassCommands<Backend>>,
    ) -> Issue<CompletionFence> {
        let frame = match self.select_slot(delivery) {
            Ok(frame) => frame,
            Err(error) => return Issue::Rejected(error),
        };
        self.executor.begin_uploads();
        let ready = (|| -> std::result::Result<_, RenderError> {
            let last = passes.items().last().ok_or(RENDER_E_BACKEND)?;
            let window = last.target.is_none();
            let size = replay::size(last.frame_info);
            if window {
                let extent = self.context.window.extent;
                if self.context.window.reconfigure
                    || extent.width != size.width as u32
                    || extent.height != size.height as u32
                    || (matches!(passes, Passes::Direct(_)) && self.drawable_size().map_err(FrameError::new)? != size)
                {
                    return Err(FrameError::window_retry("Vulkan drawable changed before acquisition").into());
                }
            }
            let pixels = capture
                .map(|out| -> Result<_> {
                    debug_assert!(out.fence.is_none());
                    let bgra = self.context.window.swapchain_usage.contains(vk::ImageUsageFlags::TRANSFER_SRC)
                        && presentation_bgra(self.context.window.swapchain_format).ok_or("unsupported presentation capture")?;
                    let read = if bgra { out.read.blue_first() } else { out.read };
                    Ok(Rc::new(renderer::readback::Readback::new(&self.context.core, read)?))
                })
                .transpose()
                .map_err(FrameError::new)?;
            match &mut passes {
                Passes::Ordered(list) => {
                    for pass in list {
                        pass.compile(self, outputs)?;
                    }
                }
                Passes::Direct(pass) => {
                    if let Some(commands) = commands {
                        pass.commands = Some(self.prepare_pass_block(commands, pass.target.as_ref(), &[]).map_err(FrameError::from)?);
                    }
                }
                #[cfg(test)]
                Passes::Fixture(_) => unreachable!(),
            }
            for pass in passes.items() {
                let signature = match &pass.target {
                    None => self.context.signature(),
                    Some(output) => output.state.signature(),
                };
                if let Some(block) = &pass.commands {
                    self.executor.admit(block, signature).map_err(FrameError::new)?;
                }
            }
            Ok((window, pixels))
        })();
        let uploads = self.executor.end_uploads();
        let (window, capture) = match ready {
            Ok(v) => v,
            Err(e) => return Issue::Rejected(e),
        };
        let batch = Batch {
            default_pass: self.offscreen.as_ref().map_or(vk::RenderPass::null(), |o| o.render_pass),
            passes,
            uploads,
            capture,
            generation: Rc::new(()),
        };
        let fence = self.context.graphics[frame].fence;
        let mut proof = CompletionFence::slot(self.context.core.clone(), fence, Rc::downgrade(&batch.generation), batch.capture.clone());
        let attempt = GraphicsAttempt(&mut self.context);
        let context = &mut *attempt.0;
        context.current_frame = frame;
        let acquired = if window {
            match context.acquire_frame() {
                Ok(a) => Some(a),
                Err(error) => return Issue::Rejected(error.into()),
            }
        } else {
            None
        };
        let command = context.graphics[frame].command;
        if let Err(message) = context.record_command_buffer(command, acquired.as_ref(), &self.executor, &batch) {
            context.cancel_recording(command);
            return Issue::Rejected(FrameError::new(message).into());
        }
        if let Err(message) = context.reset_slot(fence) {
            context.cancel_recording(command);
            return Issue::Rejected(FrameError::new(message).into());
        }
        // A failed real queue call may still have consumed any of these
        // owners. Keep the slot occupied and deny all subsequent issue.
        self.executor.slots[frame] = Some(renderer::Submitted { fence, batch });
        if let Err(message) = context.submit_slot(self.executor.queue, command, acquired.as_ref(), fence) {
            context.presentation = PresentationState::Unavailable;
            return Issue::Failed(FrameError::new(message).into(), None);
        }
        self.executor.slots[frame].as_mut().expect("installed above").batch.uploads.publish();
        context.current_frame = (frame + 1) % SLOTS;
        if let Some(acquired) = acquired {
            let presented = context.present(acquired);
            match context.presentation.finish(presented) {
                Ok(PresentOutcome::Accepted) => {}
                Ok(PresentOutcome::Rejected) => {
                    return Issue::Failed(
                        FrameError::new("Vulkan presentation rejected an out-of-date swapchain after submission").into(),
                        Some(proof),
                    );
                }
                Err(error) => return Issue::Failed(FrameError::new(error).into(), Some(proof)),
            }
        } else if delivery == Delivery::Synchronous {
            // Wait on this generation alone. A wait error leaves the slot
            // occupied, and the caller must withhold the unpublished image.
            match crate::gpu::native::Fence::wait(&mut proof, u64::MAX) {
                Ok(true) => self.executor.slots[frame] = None,
                Ok(false) => return Issue::Failed(RENDER_E_BACKEND.into(), Some(proof)),
                Err(error) => return Issue::Failed(FrameError::new(error).into(), Some(proof)),
            }
        }
        Issue::Submitted(proof)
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
        self.executor
            .create_image(size, vk::Format::R8G8B8A8_UNORM, pixels)
            .map_err(TextureError::backend)
    }
}

impl VulkanRenderer {
    /// Disallow further submission before the final wait. Presentation,
    /// independent proofs and every submitted owner are still live here.
    pub(crate) fn shutdown(&mut self) {
        self.context.presentation = PresentationState::Unavailable;
        self.executor.shutdown();
        self.offscreen.take();
    }
}
impl Drop for VulkanRenderer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[must_use = "call finish to submit the Vulkan frame and observe errors"]
/// Vulkan frame owns pending work. Only finish acquires, submits and presents a window image.
///
/// ```compile_fail,E0603
/// use neocogi_platform::gpu::backends::vulkan::PreparedBlock;
/// ```
pub struct VulkanFrame<'a> {
    /// Direct snapshots awaiting explicit finish.
    replay: DirectPass,
    /// Owns the only authority to submit or acquire a drawable.
    backend: &'a mut VulkanRenderer,
    /// Frame constants are local to the borrowed frame.
    info: FrameInfo,
    /// Absence selects the window at finish.
    output: Option<Output>,
    /// Only tests deliberately replay already-realized signatures.
    #[cfg(test)]
    native: Option<PreparedBlock>,
}
impl VulkanFrame<'_> {
    /// Attach one test pass before acquisition.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn attach_pass(&mut self, block: &Rc<crate::gpu::record::PassCommands<Backend>>) -> std::result::Result<(), FrameError> {
        self.replay.attach(
            &self.backend.context.core,
            replay::size(self.info),
            self.output.as_ref().map(|o| &o.state.target),
            block,
        )
    }
    /// Supply a deliberately stale signature only in the native fixture.
    #[cfg(test)]
    fn execute_block(&mut self, block: &PreparedBlock) {
        self.native = Some(block.clone());
    }
}

impl RendererFrame for VulkanFrame<'_> {
    type Image = Rc<Image>;
    fn finish(self) -> std::result::Result<Option<Rc<Image>>, FrameError> {
        let commands = self.replay.commands()?;
        let image = self.output.as_ref().map(|output| output.state.image.clone());
        let pass = Prepared::direct(
            self.info,
            self.output,
            #[cfg(test)]
            self.native,
        );
        let backend = self.backend;
        let outcome = backend.submit_graphics(Passes::Direct(pass), &[], None, Delivery::Synchronous, commands);
        let retirement = backend.executor.collect().map_err(FrameError::new);
        match outcome {
            Issue::Submitted(_) => retirement.map(|()| image),
            Issue::Rejected(error) if error.status == neocogi_platform::render::abi::RENDER_E_WINDOW_RETRY => retirement.and(Err(error.into())),
            Issue::Rejected(error) | Issue::Failed(error, _) => Err(error.into()),
        }
    }
}

impl RendererBackend for VulkanRenderer {
    type Image = Rc<Image>;
    type Output = Output;
    type Frame<'a> = VulkanFrame<'a>;

    fn frame(&mut self, info: FrameInfo) -> std::result::Result<Self::Frame<'_>, FrameError> {
        self.prepare_window(replay::size(info)).map_err(FrameError::from)?;
        Ok(VulkanFrame {
            replay: Default::default(),
            backend: self,
            info,
            output: None,
            #[cfg(test)]
            native: None,
        })
    }

    /// Constructs one private target aggregate. It can be consumed exactly once before publication.
    fn create_render_texture(&mut self, size: Size) -> std::result::Result<Output, TextureError> {
        neocogi_platform::render::checked_rgba_len(size.width, size.height)?;
        self.ensure_usable().map_err(TextureError::backend)?;
        self.executor.collect().map_err(TextureError::backend)?;
        if self.offscreen.is_none() {
            self.offscreen = Some(offscreen::Offscreen::new(&self.context.core).map_err(TextureError::backend)?);
        }
        let native = renderer::Image::allocate(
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
            pass: None,
        };
        let image = self.executor.own_image(native, size);
        Ok(Output {
            state: Rc::new(OutputState {
                #[cfg(any(test, feature = "test-support"))]
                target: replay::identity::<Backend>(&self.context.core, &image),
                image,
                colors: None,
                depth_regions: Vec::new(),
                framebuffer,
            }),
        })
    }
    /// Consumes one compatible unpublished destination; completed pixels cannot be retargeted.
    fn texture_frame(&mut self, info: FrameInfo, output: Output) -> std::result::Result<VulkanFrame<'_>, FrameError> {
        self.ensure_usable().map_err(FrameError::new)?;
        let size = info.dimensions();
        let actual = <Backend as crate::gpu::native::NativeResources>::image_size(&output.state.image);
        if !crate::gpu::native::physical::Image::belongs_to(&*output.state.image, &self.context.core)
            || (size.width, size.height) != (actual.width, actual.height)
        {
            return Err(FrameError::new("invalid Vulkan output or extent"));
        }
        Ok(VulkanFrame {
            replay: Default::default(),
            backend: self,
            info,
            output: Some(output),
            #[cfg(test)]
            native: None,
        })
    }
    /// Completion collection never acquires or clears a target.
    fn maintain(&mut self) -> std::result::Result<(), FrameError> {
        self.executor.collect().map_err(FrameError::new)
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
    /// Register this unpublished output for its own fixture recording.
    #[cfg(test)]
    pub(crate) fn recording(&self, gpu: &mut crate::gpu::testing::TestDevice<Backend>) -> neocogi_com_sdk::ComArc<crate::gpu::abi::IRenderSurfaceAbi> {
        let size = <Backend as crate::gpu::native::NativeResources>::image_size(&self.state.image);
        gpu.output_surface(&self.state.target, size).unwrap()
    }

    /// Snapshot all private images in fragment location order.
    pub(crate) fn images(&self) -> crate::gpu::blit::PassImages<Image> {
        crate::gpu::blit::AttachmentSet::snapshots(self.state.colors.as_ref(), &self.state.image)
    }
}
/// Private completed/uncertain work shares the actual framebuffer/image aggregate.
struct OutputState {
    /// The logical destination distinguishes sibling outputs of equal dimensions.
    #[cfg(any(test, feature = "test-support"))]
    target: Rc<crate::gpu::target::SurfaceTarget<Backend>>,
    /// Field order destroys the framebuffer and pass before any attachment.
    framebuffer: FramebufferAllocation,
    /// Exact native pixels, retained independently of any public image or driver facade.
    image: Rc<Image>,
    /// All locations for a sparse pass, including the first image.
    colors: Option<crate::gpu::blit::AttachmentSet<Image>>,
    /// Preflight all regions before acquiring the drawable or writing mapped bytes.
    depth_regions: Vec<vk::ImageBlit>,
}
impl OutputState {
    /// One signature for compilation, admission and command encoding.
    fn signature(&self) -> renderer::Signature {
        self.colors
            .as_ref()
            .map_or(renderer::Signature::single(vk::Format::R8G8B8A8_UNORM, None), renderer::Signature::colors)
    }
    /// Sparse framebuffers own their compatible native render pass.
    fn color_pass(&self) -> Result<vk::RenderPass> {
        self.framebuffer.pass.ok_or_else(|| "missing color pass".into())
    }
    /// The private aggregate retains this handle through final native use.
    fn framebuffer(&self) -> vk::Framebuffer {
        self.framebuffer.raw
    }
}
/// OutputState retains the complete attachment set through this owner's drop.
struct FramebufferAllocation {
    /// Same device as every attached view.
    core: Rc<Core>,
    /// Destroy before the matching sparse pass.
    raw: vk::Framebuffer,
    /// Sparse framebuffers own their native render pass.
    pass: Option<vk::RenderPass>,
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
    native: Option<Rc<renderer::Image>>,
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

/// Persistent command and synchronization objects for one graphics slot.
/// The command pool owns the command. Null handles during bootstrap are
/// safe to destroy if a later allocation fails.
#[derive(Default)]
struct GraphicsSlot {
    /// Recorded only when the corresponding executor slot is vacant.
    command: vk::CommandBuffer,
    /// Covers this command's most recent queue use, independent of target.
    fence: vk::Fence,
    /// Only window submissions wait on an acquisition.
    available: vk::Semaphore,
}

/// The swapchain and its dependencies travel together when selecting a
/// window. Command storage, submission fences and acquisition semaphores
/// stay on the device, so opening windows never multiplies graphics slots.
pub(crate) struct WindowTarget {
    /// Dispatch for this device and its surface extension.
    swapchain_loader: Swapchain,
    /// Null until a complete native chain is acquired.
    swapchain: vk::SwapchainKHR,
    /// Borrowed from the chain for rendering and capture.
    swapchain_images: Vec<vk::Image>,
    /// One color view per native image.
    swapchain_image_views: Vec<vk::ImageView>,
    /// Determines pipeline compatibility and capture channel order.
    swapchain_format: vk::Format,
    /// Negotiated with the surface and physical format on each rebuild.
    swapchain_usage: vk::ImageUsageFlags,
    /// Configured pixel dimensions.
    extent: vk::Extent2D,
    /// Compatible with this generation of color and depth images.
    render_pass: vk::RenderPass,
    /// One complete attachment set per image.
    framebuffers: Vec<vk::Framebuffer>,
    /// One per swapchain image: a graphics fence cannot prove consumption by presentation.
    render_finished_semaphores: Vec<vk::Semaphore>,
    /// An out-of-date generation is replaced as soon as a nonempty drawable is available.
    reconfigure: bool,
    /// Device-local depth storage for each swapchain image.
    depth_images: Vec<ImageResource>,
    /// Owns the surface and native window past destruction of every swapchain resource.
    surface: Rc<SurfaceObserver>,
}

impl WindowTarget {
    /// Empty generation. All partial construction paths are safe to unwind.
    fn new(surface: Rc<SurfaceObserver>, swapchain_loader: Swapchain, width: u32, height: u32) -> Self {
        Self {
            swapchain_loader,
            swapchain: vk::SwapchainKHR::null(),
            swapchain_images: Vec::new(),
            swapchain_image_views: Vec::new(),
            swapchain_format: vk::Format::UNDEFINED,
            swapchain_usage: vk::ImageUsageFlags::empty(),
            extent: vk::Extent2D { width, height },
            render_pass: vk::RenderPass::null(),
            framebuffers: Vec::new(),
            render_finished_semaphores: Vec::new(),
            reconfigure: true,
            depth_images: Vec::new(),
            surface,
        }
    }

    /// Destroys resources that depend on the current swapchain and framebuffer set.
    fn cleanup_swapchain(&mut self) {
        let device = &self.surface.core.device;
        // SAFETY: initial setup has issued nothing. Rebuild and final teardown
        // wait for all queues using this window before destroying its children.
        unsafe {
            for semaphore in self.render_finished_semaphores.drain(..) {
                device.destroy_semaphore(semaphore, None);
            }
            // Only swapchain-dependent resources are destroyed here. The permanent command pool,
            // device, queues, and synchronization objects live until `Drop`.
            for &framebuffer in &self.framebuffers {
                device.destroy_framebuffer(framebuffer, None);
            }
            self.framebuffers.clear();

            for &view in &self.swapchain_image_views {
                device.destroy_image_view(view, None);
            }
            self.swapchain_image_views.clear();
            for mut depth in self.depth_images.drain(..) {
                depth.destroy(device);
            }

            if self.render_pass != vk::RenderPass::null() {
                device.destroy_render_pass(self.render_pass, None);
                self.render_pass = vk::RenderPass::null();
            }

            if self.swapchain != vk::SwapchainKHR::null() {
                self.swapchain_loader.destroy_swapchain(self.swapchain, None);
                self.swapchain = vk::SwapchainKHR::null();
            }
        }
    }
}

impl Drop for WindowTarget {
    fn drop(&mut self) {
        // A parked window can be released while another window is in use.
        // Graphics fences alone never prove presentation has finished.
        if self.swapchain != vk::SwapchainKHR::null() {
            self.surface.core.wait_idle();
            self.cleanup_swapchain();
        }
    }
}

/// Owns the graphics slots and the current presentation generation.
pub(in crate::gpu::backends::vulkan) struct VulkanContext {
    /// Native image and output owners can outlive presentation.
    core: Rc<renderer::Core>,
    device: ash::Device,
    queue_indices: QueueFamilyIndices,
    present_queue: vk::Queue,
    /// Only swapchain-dependent state changes when the user draws to another window.
    window: WindowTarget,
    depth_format: vk::Format,
    command_pool: vk::CommandPool,
    /// Provisioned once, independent of swapchain generation.
    graphics: [GraphicsSlot; SLOTS],
    current_frame: usize,
    /// Presentation readiness covers complete generations and acquired synchronization.
    presentation: PresentationState,
    /// Bounded test seam rejects actual reconstruction stages without forcing driver OOM.
    #[cfg(test)]
    rebuild_failure: Option<RebuildPoint>,
    /// A real acquire can be treated as suboptimal to exercise post-present reconstruction.
    #[cfg(test)]
    force_suboptimal: bool,

}

impl VulkanContext {
    /// Pipeline compatibility is independent of swapchain extent and descriptor generations.
    fn signature(&self) -> renderer::Signature {
        renderer::Signature::single(self.window.swapchain_format, Some(self.depth_format))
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

        let features = renderer::device_features(bootstrap.instance(), physical_device);
        let feedback = renderer::feedback::Support::probe(bootstrap.instance(), physical_device);
        let device = Self::create_logical_device(&entry, bootstrap.instance(), physical_device, &queue_indices, &features, feedback)?;
        bootstrap.device = Some(device);
        let present_queue = unsafe { bootstrap.device().get_device_queue(queue_indices.present_family, 0) };

        let depth_format = Self::find_depth_format(bootstrap.instance(), physical_device)?;
        let (instance, surface_loader, surface, device) = bootstrap.commit();
        let swapchain_loader = Swapchain::new(&instance, &device);
        let core = renderer::Core::new(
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
            present_queue,
            depth_format,
            window: WindowTarget::new(surface, swapchain_loader, width, height),
            command_pool: vk::CommandPool::null(),
            graphics: Default::default(),
            current_frame: 0,
            presentation: PresentationState::Ready,
            #[cfg(test)]
            rebuild_failure: None,
            #[cfg(test)]
            force_suboptimal: false,
        };

        ctx.command_pool = ctx.create_command_pool()?;
        let (caps, extent) = ctx.window.surface.observe()?;
        ctx.recreate_selected(caps, extent)?;
        if ctx.window.reconfigure {
            return Err("initial Vulkan drawable must be positive".into());
        }
        ctx.create_graphics_slots()?;

        Ok(ctx)
    }

    /// Pick a physical device with the complete input profile and both queue families.
    fn select_physical_device(instance: &ash::Instance, surface_loader: &Surface, surface: vk::SurfaceKHR) -> Result<(vk::PhysicalDevice, QueueFamilyIndices)> {
        let devices = unsafe { instance.enumerate_physical_devices() }.map_err(|err| format!("enumerate_physical_devices failed: {err:?}"))?;

        for device in devices {
            if !renderer::supports_inputs(instance, device) {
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
        feedback: renderer::feedback::Support,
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
        self.window.reconfigure = true;
        let (caps, extent) = self.window.surface.select()?;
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
            self.window.reconfigure = true;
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
            self.window.cleanup_swapchain();
            #[cfg(test)]
            self.rebuild_checkpoint(RebuildPoint::Teardown)?;
            self.create_swapchain(caps, extent)?;
            #[cfg(test)]
            self.rebuild_checkpoint(RebuildPoint::Swapchain)?;
            self.create_present_semaphores()?;
            self.create_image_views()?;
            self.create_depth_images()?;
            self.window.render_pass = self.create_render_pass()?;
            #[cfg(test)]
            self.rebuild_checkpoint(RebuildPoint::RenderPass)?;
            self.window.framebuffers = self.create_framebuffers()?;

            #[cfg(test)]
            self.rebuild_checkpoint(RebuildPoint::Commands)?;
            Ok(())
        })();
        if result.is_ok() {
            self.window.reconfigure = false;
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
            self.window.surface
                .loader
                .get_physical_device_surface_formats(self.window.surface.physical, self.window.surface.raw)
                .map_err(|err| self.window.surface.failure("get_surface_formats", err))?
        };

        let present_modes = unsafe {
            self.window.surface
                .loader
                .get_physical_device_surface_present_modes(self.window.surface.physical, self.window.surface.raw)
                .map_err(|err| self.window.surface.failure("get_surface_present_modes", err))?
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
            .surface(self.window.surface.raw)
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
            unsafe { self.window.swapchain_loader.create_swapchain(&create_info, None) }.map_err(|err| self.window.surface.failure("create_swapchain failed", err))?,
            |swapchain| unsafe { self.window.swapchain_loader.destroy_swapchain(swapchain, None) },
        );
        let images =
            unsafe { self.window.swapchain_loader.get_swapchain_images(*swapchain.get()) }.map_err(|err| self.window.surface.failure("get_swapchain_images", err))?;
        let previous = std::mem::replace(&mut self.window.swapchain, swapchain.into_inner());
        if previous != vk::SwapchainKHR::null() {
            unsafe { self.window.swapchain_loader.destroy_swapchain(previous, None) };
        }
        self.window.swapchain_images = images;
        self.window.swapchain_format = surface_format.format;
        {
            self.window.swapchain_usage = usage;
        }
        self.window.extent = extent;

        Ok(())
    }

    /// Creates image views for every swapchain image.
    fn create_image_views(&mut self) -> Result<()> {
        // Keep every newly created view guarded until the full image set succeeds; `collect` over
        // raw Vulkan handles would leak the successful prefix on the first error.
        let mut pending = Vec::with_capacity(self.window.swapchain_images.len());
        for &image in &self.window.swapchain_images {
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
                .format(self.window.swapchain_format)
                .components(components)
                .subresource_range(subresource_range);
            let view = unsafe { self.device.create_image_view(&view_info, None) }.map_err(|err| format!("create_image_view failed: {err:?}"))?;
            pending.push(ResourceGuard::new(view, |view| unsafe { self.device.destroy_image_view(view, None) }));
            #[cfg(test)]
            self.rebuild_checkpoint(RebuildPoint::View(pending.len() - 1))?;
        }
        let views = pending.into_iter().map(|view| view.into_inner()).collect();
        for previous in std::mem::replace(&mut self.window.swapchain_image_views, views) {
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
        let mut pending = Vec::with_capacity(self.window.swapchain_image_views.len());
        for (index, &view) in self.window.swapchain_image_views.iter().enumerate() {
            let depth_view = self.window.depth_images.get(index).map(|image| image.view()).unwrap_or(vk::ImageView::null());
            let attachments = [view, depth_view];
            let framebuffer_info = vk::FramebufferCreateInfo::default()
                .render_pass(self.window.render_pass)
                .attachments(&attachments)
                .width(self.window.extent.width)
                .height(self.window.extent.height)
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

    /// Construction only. Each successful allocation immediately belongs
    /// to the context, whose destructor handles partially initialized slots.
    fn create_graphics_slots(&mut self) -> Result<()> {
        let info = vk::CommandBufferAllocateInfo::default()
            .command_pool(self.command_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(SLOTS as u32);
        // SAFETY: This graphics pool is live, exclusively borrowed and
        // owns all returned commands including any unused on failure.
        let commands = unsafe { self.device.allocate_command_buffers(&info) }.map_err(|e| self.core.failure("allocate graphics commands", e))?;
        for (slot, command) in self.graphics.iter_mut().zip(commands) {
            slot.command = command;
            // SAFETY: The context has not yet escaped. Neither object can
            // be in use until a slot is installed for submission.
            unsafe {
                slot.available = self
                    .device
                    .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)
                    .map_err(|e| self.core.failure("create acquire semaphore", e))?;
                slot.fence = self
                    .device
                    .create_fence(&vk::FenceCreateInfo::default(), None)
                    .map_err(|e| self.core.failure("create graphics fence", e))?;
            }
        }
        Ok(())
    }

    /// Swapchain image ownership, rather than frame-slot graphics completion, protects present waits.
    fn create_present_semaphores(&mut self) -> Result<()> {
        let mut candidates = Vec::new();
        candidates.try_reserve_exact(self.window.swapchain_images.len()).map_err(|error| error.to_string())?;
        for _ in &self.window.swapchain_images {
            let raw = unsafe { self.device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) }
                .map_err(|error| format!("create presentation semaphore: {error:?}"))?;
            candidates.push(ResourceGuard::new(raw, |raw| unsafe { self.device.destroy_semaphore(raw, None) }));
            #[cfg(test)]
            self.rebuild_checkpoint(RebuildPoint::PresentSemaphore(candidates.len() - 1))?;
        }
        self.window.render_finished_semaphores = candidates.into_iter().map(ResourceGuard::into_inner).collect();
        Ok(())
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
        let fence = self.graphics[self.current_frame].fence;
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
            self.window.swapchain_loader
                .acquire_next_image(self.window.swapchain, u64::MAX, self.graphics[frame].available, vk::Fence::null())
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

    /// No queue call occurred. A selected swapchain image and signalled
    /// acquire semaphore cannot be reused after an abandoned recording.
    fn cancel_recording(&mut self, command: vk::CommandBuffer) {
        self.presentation.abandon();
        // SAFETY: slot retirement and absence of submission prove the
        // command is not pending. Reset before dropping its owners.
        if unsafe { self.device.reset_command_buffer(command, vk::CommandBufferResetFlags::empty()) }.is_err() {
            self.presentation = PresentationState::Unavailable;
        }
    }

    /// Reset only at the end of recording. Waiting for a fence always
    /// requires an occupied slot, including after a failed reset.
    fn reset_slot(&mut self, fence: vk::Fence) -> Result<()> {
        // SAFETY: no previous generation still uses this slot.
        unsafe { self.device.reset_fences(&[fence]) }.map_err(|e| self.handle_vk_error("reset_fences", e))?;
        #[cfg(test)]
        surface_tests::slot_step(surface_tests::SlotStep::Reset)?;
        Ok(())
    }

    /// Exactly one graphics call. Window semaphores are never referenced
    /// when recording only images. Each signal belongs to the image, so
    /// the graphics fence cannot authorize premature present semaphore reuse.
    fn submit_slot(&mut self, queue: vk::Queue, command: vk::CommandBuffer, acquired: Option<&AcquiredVulkanFrame>, fence: vk::Fence) -> Result<()> {
        let submit = if let Some(a) = acquired {
            vk::SubmitInfo::default()
                .wait_semaphores(std::slice::from_ref(&self.graphics[a.frame].available))
                .wait_dst_stage_mask(&[vk::PipelineStageFlags::ALL_COMMANDS])
                .signal_semaphores(std::slice::from_ref(&self.window.render_finished_semaphores[a.image_index as usize]))
        } else {
            vk::SubmitInfo::default()
        }
        .command_buffers(std::slice::from_ref(&command));
        #[cfg(feature = "test-support")]
        crate::gpu::testing::submitting();
        // SAFETY: complete command with slot owners installed, matching queue
        // family, reset fence and exclusively acquired binary semaphores.
        let result = unsafe { self.device.queue_submit(queue, &[submit], fence) };
        #[cfg(test)]
        let result = surface_tests::submit_result(result);
        result.map_err(|e| self.handle_vk_error("queue_submit", e))
    }

    /// Physical initialization is already committed. Never retry a submitted frame.
    fn present(&mut self, acquired: AcquiredVulkanFrame) -> Result<PresentOutcome> {
        let AcquiredVulkanFrame { image_index, suboptimal, .. } = acquired;
        let signal_semaphores = [self.window.render_finished_semaphores[image_index as usize]];
        let swapchains = [self.window.swapchain];
        let image_indices = [image_index];
        let present_info = vk::PresentInfoKHR::default()
            .wait_semaphores(&signal_semaphores)
            .swapchains(&swapchains)
            .image_indices(&image_indices);

        let present_result = unsafe { self.window.swapchain_loader.queue_present(self.present_queue, &present_info) };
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

        Ok(outcome)
    }

    /// Encode all tentative copies and graphics in queue order. No acquired
    /// image means every pass targets a private framebuffer.
    fn record_command_buffer(
        &self,
        command_buffer: vk::CommandBuffer,
        acquired: Option<&AcquiredVulkanFrame>,
        executor: &renderer::Executor,
        work: &Batch,
    ) -> Result<()> {
        #[cfg(test)]
        surface_tests::slot_step(surface_tests::SlotStep::Begin)?;
        // SAFETY: prior use retired. RESET_COMMAND_BUFFER permits implicit
        // reset at begin even after the swapchain generation changed.
        unsafe {
            self.device
                .begin_command_buffer(
                    command_buffer,
                    &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )
                .map_err(|e| self.core.failure("begin_command_buffer", e))?;
        }
        #[cfg(test)]
        surface_tests::slot_step(surface_tests::SlotStep::Record)?;
        work.uploads.record(command_buffer)?;
        let passes = work.passes.items();
        let images = if acquired.is_some() { &passes[..passes.len() - 1] } else { passes };
        offscreen::Offscreen::record_batch(&self.device, work.default_pass, command_buffer, executor, images)?;
        if let Some(acquired) = acquired {
            let image_index = acquired.image_index;
            let last = passes.last().ok_or("empty window sequence")?;
            let commands = last.commands.as_slice();
            let clear_values = [
                VulkanRenderer::color_to_vk_clear(last.frame_info.clear()),
                vk::ClearValue {
                    depth_stencil: vk::ClearDepthStencilValue {
                        depth: last.frame_info.clear_depth(),
                        stencil: 0,
                    },
                },
            ];
            let render_pass_info = vk::RenderPassBeginInfo::default()
                .render_pass(self.window.render_pass)
                .framebuffer(self.window.framebuffers[image_index as usize])
                .render_area(vk::Rect2D {
                    offset: vk::Offset2D { x: 0, y: 0 },
                    extent: self.window.extent,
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
                width: self.window.extent.width as i32,
                height: self.window.extent.height as i32,
            };
            for block in commands {
                executor.record(command_buffer, block, extent, extent, self.signature())?;
            }

            unsafe {
                self.device.cmd_end_render_pass(command_buffer);
                if let Some(pool) = commands.iter().find_map(PreparedBlock::query_pool) {
                    pool.feedback.finish(command_buffer);
                }
                if let Some(pixels) = &work.capture {
                    if self.window.swapchain_usage.contains(vk::ImageUsageFlags::TRANSFER_SRC) {
                        pixels.encode(command_buffer, self.window.swapchain_images[image_index as usize], true);
                    } else {
                        let source = images.last().and_then(|p| p.target.as_ref()).ok_or("missing intermediate capture source")?;
                        pixels.encode(command_buffer, source.state.image.native.raw, false);
                    }
                }
            }
        }
        // SAFETY: all passes are ended, and the command belongs to the
        // selected slot. Establish a memory dependency for future work.
        unsafe {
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
            #[cfg(test)]
            surface_tests::slot_step(surface_tests::SlotStep::End)?;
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
        self.window.surface.failure(op, err)
    }

    /// Returns whether native rendering must remain disabled for the rest of this context's life.
    fn is_unusable(&self) -> bool {
        // Actual device loss and an abandoned acquired-frame transaction are both permanent here;
        // this example deliberately chooses a simple fatal policy instead of partial sync repair.
        self.core.check().is_err() || self.window.surface.lost.get() || self.presentation.is_unavailable()
    }
    /// Recreates the per-swapchain-image depth attachments for the current extent.
    fn create_depth_images(&mut self) -> Result<()> {
        // A failed nth attachment must clean the first n-1 and leave the installed set alone.
        let mut attachments = Vec::with_capacity(self.window.swapchain_images.len());
        for _ in &self.window.swapchain_images {
            attachments.push(self.create_depth_attachment(self.window.extent)?.guarded(&self.device));
            #[cfg(test)]
            self.rebuild_checkpoint(RebuildPoint::Depth(attachments.len() - 1))?;
        }
        let attachments = attachments.into_iter().map(ResourceGuard::into_inner).collect();
        for mut previous in std::mem::replace(&mut self.window.depth_images, attachments) {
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
        let native = renderer::Image::allocate(&self.core, size, self.depth_format, vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT, aspect)?;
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
            // Construction issues no queue work. Once installed, only the
            // renderer can submit and its shutdown has already waited for
            // every graphics and presentation queue before releasing fields.
            for slot in &self.graphics {
                self.device.destroy_fence(slot.fence, None);
                self.device.destroy_semaphore(slot.available, None);
            }
            self.window.cleanup_swapchain();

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
