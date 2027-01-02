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
//! Native WGPU presentation, immutable images and sealed generic graphics execution.
use std::{
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use neocogi_platform::render::abi::{MAX_VERTEX_STREAMS, MAX_VERTEX_STRIDE, Size};

use neocogi_platform::render::prelude::*;
use crate::gpu::native_window::NativeWindow;
mod completion;
pub(crate) use completion::CompletionFence;
mod queries;
pub(crate) use queries::QueryPool;
mod renderer;
pub(crate) use renderer::PreparedBlock;
pub use renderer::Backend;
use crate::gpu::replay::{self, DirectPass};
/// One fixed native depth format is an executor detail, never drawing authority.
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth24Plus;

/// Physical device lifetime and authoritative terminal availability signal; no driver, queue endpoints,
/// logical registrations, native realization maps or in-flight owners are retained here.
pub struct Core {
    /// WGPU device owns the underlying native dispatch and allocation lifetime.
    device: wgpu::Device,
    /// Public shader slots from the granted device descriptor.
    bindings: crate::render::shader::BindingLimits,
    /// The chosen HAL determines which vertex supplies a flat varying.
    first_provoking: bool,
    /// Distinct color write masks require independent blend support.
    independent_blend: bool,
    /// CPU-authored depth needs a legal upload and both sampling modes.
    depth_copies: bool,
    /// Native loss or uncertain initialization submission permanently invalidates this compatible core.
    unavailable: Arc<AtomicBool>,
}
/// The GL adapter uses its native last vertex. Other native wgpu backends
/// take the first vertex of a list. Freeze this with the actual device.
fn first_provoking(backend: wgpu::Backend) -> bool {
    backend != wgpu::Backend::Gl
}

/// The four bind groups for vertex and fragment textures and uniforms
/// count alongside sparse vertex slots, including any holes. Every
/// selected format is a core wgpu encoding without an optional feature.
fn supports_vertex_input(limits: &wgpu::Limits) -> bool {
    limits.max_vertex_buffers >= MAX_VERTEX_STREAMS as u32
        && limits.max_vertex_attributes >= 16
        && limits.max_vertex_buffer_array_stride >= MAX_VERTEX_STRIDE
        && limits.max_bind_groups_plus_vertex_buffers >= 4 + MAX_VERTEX_STREAMS as u32
}

/// Reserve binding 12 and its buffer budget in both stage-local uniform
/// groups. Texture pairs occupy two successive binding indices.
fn binding_limits(l: &wgpu::Limits, backend: wgpu::Backend) -> crate::render::shader::BindingLimits {
    let profile = crate::render::shader::BindingLimits::MAX;
    // wgpu-hal 30's GLES binding map and command state each have sixteen
    // combined texture and sampler slots. They use linear pipeline indices
    // even when both stages declare disjoint bind groups. The advertised
    // per-stage device limits alone would allow indexing past both arrays.
    let pairs = if backend == wgpu::Backend::Gl { 16 / 2 } else { profile.textures };
    let per_stage = l.max_non_sampler_bindings / 2;
    let uniforms = l.max_uniform_buffers_per_shader_stage.min(per_stage).saturating_sub(1).min(profile.uniforms);
    let textures = l
        .max_samplers_per_shader_stage
        .min(l.max_sampled_textures_per_shader_stage)
        .min(l.max_bindings_per_bind_group / 2)
        .min(per_stage.saturating_sub(uniforms + 1))
        .min(pairs);
    crate::render::shader::BindingLimits { textures, uniforms }
}

impl Core {
    /// Read the granted device limits, which can be lower than the adapter maximum.
    pub(crate) fn max_texture_side(&self) -> u32 {
        self.device.limits().max_texture_dimension_2d
    }

    /// Tests without an adapter have no optional downlevel capabilities.
    #[cfg(test)]
    fn new(device: wgpu::Device) -> Rc<Self> {
        Self::with_flags(device, wgpu::DownlevelFlags::empty())
    }

    /// Takes the compatible device and the selected adapter's
    /// capabilities. The device-loss callback belongs exclusively to Core.
    fn with_flags(device: wgpu::Device, _flags: wgpu::DownlevelFlags) -> Rc<Self> {
        // Record the granted device's backend and driver for native qualification runs.
        #[cfg(any(test, feature = "test-support"))]
        if std::env::var_os("NEOCOGI_REPORT_GPU").is_some() {
            let info = device.adapter_info();
            eprintln!(
                "wgpu backend={:?} adapter={} driver={} {}",
                info.backend, info.name, info.driver, info.driver_info
            );
        }
        let unavailable = Arc::new(AtomicBool::new(false));
        let signal = unavailable.clone();
        device.set_device_lost_callback(move |_, _| signal.store(true, Ordering::Release));
        Rc::new(Self {
            first_provoking: first_provoking(device.adapter_info().backend),
            independent_blend: _flags.contains(wgpu::DownlevelFlags::INDEPENDENT_BLEND),
            depth_copies: _flags.contains(wgpu::DownlevelFlags::DEPTH_TEXTURE_AND_BUFFER_COPIES | wgpu::DownlevelFlags::COMPARISON_SAMPLERS),
            bindings: binding_limits(&device.limits(), device.adapter_info().backend),
            device,
            unavailable,
        })
    }
    /// Native loss is terminal: old Ready slots cannot be reused on a replacement device.
    fn check(&self) -> Result<(), String> {
        if self.unavailable.load(Ordering::Acquire) {
            Err("WGPU core is unavailable after device loss or uncertain submission".into())
        } else {
            Ok(())
        }
    }
    /// A failed submit may have consumed pending writes. No compatible facade can reuse old slots.
    fn fail_submission(&self) {
        self.unavailable.store(true, Ordering::Release);
    }
    /// Owns all native construction diagnostics before publishing a candidate in its version slot.
    fn scoped<T>(&self, operation: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        self.check()?;
        let scopes =
            [wgpu::ErrorFilter::OutOfMemory, wgpu::ErrorFilter::Internal, wgpu::ErrorFilter::Validation].map(|filter| self.device.push_error_scope(filter));
        let result = operation();
        let mut failure = None;
        for scope in scopes.into_iter().rev() {
            if let Some(error) = pollster::block_on(scope.pop()) {
                failure.get_or_insert_with(|| error.to_string());
            }
        }
        match (failure, result) {
            (Some(error), _) | (_, Err(error)) => Err(error),
            (None, Ok(value)) => {
                self.check()?;
                Ok(value)
            }
        }
    }
    /// Rejects unrepresentable extents before configure or attachment allocation can panic.
    fn extent(&self, width: u32, height: u32) -> Result<(), String> {
        let max = self.device.limits().max_texture_dimension_2d;
        if width == 0 || height == 0 || width > max || height > max {
            Err(format!("WGPU extent {width}x{height} exceeds supported nonzero 2D limit {max}"))
        } else {
            self.check()
        }
    }
}
/// Immutable native image. Release the view before storage and its reservation.
pub struct Image {
    /// Preserve the storage encoding when the host exports a rendered image.
    format: crate::gpu::abi::GpuTextureFormat,
    /// Sampling/output view of exactly this allocation.
    view: wgpu::TextureView,
    /// Native allocation is retained alongside its read-only view.
    _texture: wgpu::Texture,
    /// Admitted logical pixel extent.
    size: Size,

    /// Unsubmitted staged content is invalid until a fresh full upload.
    retry: std::cell::Cell<bool>,
    /// The device outlives this storage, including release after renderer shutdown.
    core: Rc<Core>,
}
/// Single-use unpublished destination; only successful finish returns its initialized immutable image.
pub struct Output {
    /// Recording against a sibling output of the same shape is invalid.
    #[cfg(any(test, feature = "test-support"))]
    target: Rc<crate::gpu::target::SurfaceTarget<Backend>>,
    /// Exact native pixels, retained independently of any public image or driver facade.
    image: Rc<Image>,
    /// An explicit non-default selection includes all occupied images.
    colors: Option<Box<crate::gpu::blit::AttachmentSet<Image>>>,
    /// Only a presentation intermediate uses the configured depth view.
    window_depth: bool,
}
impl Output {
    /// Register this unpublished output for its own fixture recording.
    #[cfg(test)]
    pub(crate) fn recording(&self, gpu: &mut crate::gpu::testing::TestDevice<Backend>) -> neocogi_com_sdk::ComArc<crate::gpu::abi::IRenderSurfaceAbi> {
        let size = <Backend as crate::gpu::native::NativeResources>::image_size(&self.image);
        gpu.output_surface(&self.target, size).unwrap()
    }

    /// Snapshot private candidates in fragment location order.
    pub(crate) fn images(&self) -> crate::gpu::blit::PassImages<Image> {
        crate::gpu::blit::AttachmentSet::snapshots(self.colors.as_deref(), &self.image)
    }
}
impl Output {
    /// The signature must agree during both pipeline preparation and replay.
    fn signature(&self) -> renderer::Signature {
        if let Some(set) = &self.colors {
            let colors = set.images.each_ref().map(|image| image.as_ref().map(|image| image._texture.format()));
            let depth = set.depth.as_ref().map(|d| d.image._texture.format());
            return renderer::Signature { colors, depth, samples: set.samples };
        }
        if self.window_depth {
            return renderer::Signature::single(self.image._texture.format(), true);
        }
        renderer::Signature::single(wgpu::TextureFormat::Rgba8Unorm, false)
    }
}
/// Exclusively acquired window or consumed unpublished image.
enum FrameTarget {
    /// Presented only after successful recording, submission and diagnostic resolution.
    Window(wgpu::SurfaceTexture),
    /// The exact attachment also follows submission completion, including zero-block clears.
    Texture(Output),
}

/// Depth texture retained beside the surface configuration that determines its dimensions.
struct DepthTarget {
    /// Owning texture; the view alone does not keep the native allocation alive.
    _texture: wgpu::Texture,
    /// View reused across item passes; every pass clears it and discards its completed depth.
    view: wgpu::TextureView,
}

/// Surface configuration is destructively mutable inside WGPU. A failed attempt cannot keep Ready.
enum Presentation {
    /// Complete admitted native surface/depth assembly.
    Ready { config: wgpu::SurfaceConfiguration, depth: DepthTarget },
    /// Previous successful settings are a retry template, never proof that native presentation exists.
    NeedsConfiguration { config: wgpu::SurfaceConfiguration },
}
impl Presentation {
    /// Format/settings remain inspectable without claiming that an acquisition is legal.
    fn config(&self) -> &wgpu::SurfaceConfiguration {
        match self {
            Self::Ready { config, .. } | Self::NeedsConfiguration { config } => config,
        }
    }
    /// Remove readiness before any native call that may destructively replace presentation storage.
    fn invalidate(&mut self) {
        *self = Self::NeedsConfiguration { config: self.config().clone() };
    }
    /// Only an acquired window frame with a complete successful configuration can use depth.
    fn depth(&self) -> Result<&DepthTarget, FrameError> {
        match self {
            Self::Ready { depth, .. } => Ok(depth),
            Self::NeedsConfiguration { .. } => Err(FrameError::new("WGPU presentation needs configuration")),
        }
    }
}

/// One native device executes UI and recorded blocks through the same executor.
pub struct WgpuRenderer {
    /// Sole native graphics execution/cache/completion owner.
    executor: renderer::Executor,
    /// Presentation, independent of shared execution and staging.
    window: WindowTarget,
    /// Adapter selection remains fixed when adding a surface.
    adapter: wgpu::Adapter,
    /// Creates additional surfaces on the same backend.
    instance: wgpu::Instance,
    /// Native resource lifetime, independent from any drawable.
    core: Rc<Core>,
    /// Fail after actual native configure to exercise destructive-error recovery, without driver OOM.
    #[cfg(test)]
    configuration_failure: bool,
    /// Inject actual native NotConfigured presentation failure after successful frame submission.
    #[cfg(test)]
    present_failure: bool,
    /// Physical dimensions of the currently selected output.
    width: u32,
    /// Physical dimensions of the currently selected output.
    height: u32,
    /// Host attachment-clear color, independent of regional recorded commands.
    clear_color: [f32; 4],
    /// Normalized window depth initialization.
    clear_depth: f32,
}

/// The surface, configuration and depth buffer travel together.
pub(crate) struct WindowTarget {
    /// Configuration and any pending recovery.
    presentation: Presentation,
    /// Keep the native owner through configuration and final surface drop.
    drawable: NativeSurface,
}

/// The order guarantees surface destruction before native handle release,
/// including adapter request and configuration failures.
struct NativeSurface {
    /// WSI surface for this exact physical generation.
    surface: wgpu::Surface<'static>,
    /// Sole reservation, including while another drawable is selected.
    native: NativeWindow,
}
/// The same format table controls admission and public presentation metadata.
fn presentation_color(format: wgpu::TextureFormat) -> Option<crate::gpu::abi::GpuTargetFormat> {
    use crate::gpu::abi::{GpuTargetFormat as T, GpuTextureFormat as F};
    Some(match format {
        wgpu::TextureFormat::Bgra8Unorm => T::Bgra8Unorm,
        wgpu::TextureFormat::Bgra8UnormSrgb => T::Bgra8Srgb,
        wgpu::TextureFormat::Rgba8Unorm => T::Texture(F::Rgba8Unorm),
        wgpu::TextureFormat::Rgba8UnormSrgb => T::Texture(F::Rgba8Srgb),
        wgpu::TextureFormat::Rgb10a2Unorm => T::Texture(F::Rgb10A2Unorm),
        wgpu::TextureFormat::Rgba16Float => T::Texture(F::Rgba16Float),
        _ => return None,
    })
}

/// Direct copies need configured surface usage and an exact four-byte format.
fn direct_capture(format: wgpu::TextureFormat, usage: wgpu::TextureUsages) -> bool {
    use wgpu::TextureFormat::*;
    usage.contains(wgpu::TextureUsages::COPY_SRC) && matches!(format, Bgra8Unorm | Bgra8UnormSrgb | Rgba8Unorm | Rgba8UnormSrgb)
}

/// Select only advertised formats while preserving the existing non-sRGB attachment policy.
/// A naming-compatible partner is not necessarily supported by the actual surface.
fn surface_format(formats: &[wgpu::TextureFormat]) -> Result<wgpu::TextureFormat, String> {
    let preferred = formats.first().copied().ok_or("surface advertises no color formats")?;
    let partner = preferred.remove_srgb_suffix();
    let mut compatible = formats.iter().copied().filter(|format| {
        if presentation_color(*format).is_none() {
            return false;
        }
        !format.is_srgb()
    });
    compatible
        .clone()
        .find(|format| *format == partner)
        .or_else(|| compatible.next())
        .ok_or_else(|| "surface advertises no format compatible with non-sRGB output".to_owned())
}

impl WgpuRenderer {
    /// Report exactly the configured surface format. The depth allocation
    /// uses wgpu's opaque Depth24Plus contract.
    pub(crate) fn presentation_info(&self, size: Size) -> Result<crate::gpu::abi::GpuTargetInfo, neocogi_com_sdk::NcStatus> {
        use crate::gpu::abi::{GpuTargetFormat as T, RENDER_E_UNSUPPORTED, RENDER_E_BACKEND};
        self.core.check().map_err(|_| RENDER_E_BACKEND)?;
        let color = presentation_color(self.window.presentation.config().format).ok_or(RENDER_E_UNSUPPORTED)?;
        let mut info = crate::gpu::resource::attachment::window_info(size, color, T::Depth24Plus, 1);
        let config = self.window.presentation.config();
        if direct_capture(config.format, config.usage) {
            info.window_capture = crate::gpu::abi::GpuSupport::Native;
        } else {
            crate::gpu::readback::window_intermediate::<Backend>(&self.core, &mut info, None);
        }
        Ok(info)
    }

    /// Every acquisition owns its diagnostics, including an unexpected native NotConfigured result.
    fn acquire_surface_frame(&mut self) -> Result<wgpu::SurfaceTexture, FrameError> {
        let status = self.acquire()?;
        match status {
            wgpu::CurrentSurfaceTexture::Success(frame) | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => Ok(frame),
            wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {
                let config = self.window.presentation.config();
                let (width, height) = (config.width, config.height);
                self.reconfigure_surface(width, height)?;
                match self.acquire()? {
                    wgpu::CurrentSurfaceTexture::Success(frame) | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => Ok(frame),
                    status => Err(FrameError::new(format!("failed to acquire WGPU frame after reconfigure: {status:?}"))),
                }
            }
            status => Err(FrameError::new(format!("failed to acquire WGPU frame: {status:?}"))),
        }
    }
    /// Scope unexpected native acquisition failures and invalidate the known-unusable assembly.
    fn acquire(&mut self) -> Result<wgpu::CurrentSurfaceTexture, FrameError> {
        match self.core.scoped(|| Ok(self.window.drawable.surface.get_current_texture())) {
            Ok(status) => Ok(status),
            Err(error) => {
                self.window.presentation.invalidate();
                Err(FrameError::new(error))
            }
        }
    }
    /// Checked size errors preserve Ready because no destructive native work has begun.
    fn configure_surface(&mut self, width: u32, height: u32) -> Result<(), FrameError> {
        self.core.extent(width, height).map_err(FrameError::new)?;
        if matches!(&self.window.presentation,Presentation::Ready{config,..} if (config.width,config.height)==(width,height)) {
            return Ok(());
        }
        self.reconfigure_surface(width, height)
    }
    /// Resize and lost-surface recovery use the same explicit Ready -> NeedsConfiguration -> Ready rule.
    fn reconfigure_surface(&mut self, width: u32, height: u32) -> Result<(), FrameError> {
        self.core.extent(width, height).map_err(FrameError::new)?;
        let mut config = self.window.presentation.config().clone();
        config.width = width;
        config.height = height;
        self.window.presentation.invalidate();
        let depth = Self::configure_target(&self.core, &self.window.drawable.surface, &config).map_err(FrameError::new)?;
        #[cfg(test)]
        if std::mem::take(&mut self.configuration_failure) {
            return Err(FrameError::new("injected failure after native configure"));
        }
        self.window.presentation = Presentation::Ready { config, depth };
        Ok(())
    }

    /// One fallible target transaction is shared by construction, resize and lost-surface recovery.
    fn configure_target(core: &Core, surface: &wgpu::Surface<'_>, config: &wgpu::SurfaceConfiguration) -> Result<DepthTarget, String> {
        core.extent(config.width, config.height)?;
        core.scoped(|| {
            let depth = Self::create_depth_target(core, config.width, config.height)?;
            surface.configure(&core.device, config);
            Ok(depth)
        })
    }

    /// Checked depth allocation also serves headless native pass tests without a surface.
    fn create_depth_target(core: &Core, width: u32, height: u32) -> Result<DepthTarget, String> {
        core.extent(width, height)?;
        core.scoped(|| {
            let texture = core.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("neocogi.depth"),
                size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            Ok(DepthTarget { _texture: texture, view })
        })
    }

    /// Creates one native device, presentation target and common graphics executor.
    ///
    /// The retained display and window outlive every presentation resource.
    pub(crate) fn from_window(window: NativeWindow, width: u32, height: u32) -> Result<Self, String> {
        let instance = wgpu::Instance::default();
        let drawable = Self::native_surface(&instance, window)?;

        // Pick one adapter/device pair up front; the examples do not hot-switch adapters.
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&drawable.surface),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .map_err(|err| format!("failed to request wgpu adapter: {err}"))?;

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("neocogi.wgpu.device"),
            required_features: adapter.features() & (wgpu::Features::TEXTURE_COMPRESSION_ETC2 | wgpu::Features::DEPTH32FLOAT_STENCIL8),
            required_limits: wgpu::Limits {
                min_uniform_buffer_offset_alignment: crate::gpu::UNIFORM_ALIGNMENT,
                max_vertex_buffers: MAX_VERTEX_STREAMS as u32,
                max_vertex_attributes: 16,
                max_vertex_buffer_array_stride: MAX_VERTEX_STRIDE,
                max_bind_groups_plus_vertex_buffers: 4 + MAX_VERTEX_STREAMS as u32,
                max_uniform_buffers_per_shader_stage: adapter.limits().max_uniform_buffers_per_shader_stage.min(13),
                ..wgpu::Limits::default()
            },
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        }))
        .map_err(|err| format!("failed to request wgpu device: {err}"))?;

        if !supports_vertex_input(&device.limits()) {
            return Err("insufficient wgpu vertex input limits".into());
        }
        let core = Core::with_flags(device, adapter.get_downlevel_capabilities().flags);
        let window = Self::window_target(&core, &adapter, drawable, width, height)?;
        let executor = renderer::Executor::new(core.clone(), queue);
        let renderer = Self {
            window,
            instance,
            adapter,
            core,
            #[cfg(test)]
            configuration_failure: false,
            #[cfg(test)]
            present_failure: false,
            width,
            height,
            clear_color: [0., 0., 0., 1.],
            clear_depth: 1.,
            executor,
        };
        Ok(renderer)
    }

    /// Acquire the surface before selecting or checking an adapter.
    fn native_surface(instance: &wgpu::Instance, window: NativeWindow) -> Result<NativeSurface, String> {
        let (raw_display_handle, raw_window_handle) = window.handles();

        // SAFETY: the retained generation keeps both raw handles alive on all construction paths. On
        // success it moves into NativeSurface, outliving the stored 'static surface.
        let surface = unsafe {
            instance
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                    raw_display_handle: Some(raw_display_handle),
                    raw_window_handle,
                })
                .map_err(|err| format!("failed to create wgpu surface: {err}"))?
        };
        Ok(NativeSurface { surface, native: window })
    }

    /// Validate configuration before replacing any existing target.
    fn window_target(core: &Core, adapter: &wgpu::Adapter, drawable: NativeSurface, width: u32, height: u32) -> Result<WindowTarget, String> {
        let surface = &drawable.surface;
        core.extent(width, height)?;
        // Surface configuration defines the swapchain textures wgpu will present into.
        let mut config = surface
            .get_default_config(adapter, width.max(1), height.max(1))
            .ok_or_else(|| "surface is not supported by adapter".to_string())?;
        // Retain the output transfer policy using a format the surface actually offers.
        let capabilities = surface.get_capabilities(adapter);
        config.format = surface_format(&capabilities.formats)?;
        if direct_capture(config.format, capabilities.usages) {
            config.usage |= wgpu::TextureUsages::COPY_SRC;
        }
        let depth_target = Self::configure_target(core, surface, &config)?;
        Ok(WindowTarget {
            drawable,
            presentation: Presentation::Ready { config, depth: depth_target },
        })
    }

    /// Attach a compatible drawable to the existing adapter, queue and device.
    pub(crate) fn open_window(&self, window: NativeWindow, size: Size) -> Result<WindowTarget, String> {
        if size.width <= 0 || size.height <= 0 {
            return Err("initial wgpu extent must be positive".into());
        }
        let drawable = Self::native_surface(&self.instance, window)?;
        Self::window_target(&self.core, &self.adapter, drawable, size.width as u32, size.height as u32)
    }

    /// Retain configuration and depth across switches between differently sized windows.
    pub(crate) fn replace_window(&mut self, next: WindowTarget) -> WindowTarget {
        std::mem::replace(&mut self.window, next)
    }


    /// Shared physical lifetime has no input, renderer, submissions or channel receiver authority.
    #[cfg(test)]
    pub(crate) fn core(&self) -> Rc<Core> {
        self.core.clone()
    }
    /// Borrow the physical owner without adding a second core to the device.
    pub(crate) fn core_ref(&self) -> &Rc<Core> {
        &self.core
    }
    /// Reconfigure the physical surface without a transfer source usage.
    #[cfg(test)]
    pub(crate) fn force_render_only(&mut self) {
        let mut config = self.window.presentation.config().clone();
        config.usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
        self.window.presentation.invalidate();
        let depth = Self::configure_target(&self.core, &self.window.drawable.surface, &config).unwrap();
        self.window.presentation = Presentation::Ready { config, depth };
    }

    /// Keep the configured opaque depth view even when rendering color
    /// into a readable texture. Configuration never acquires a surface image.
    pub(crate) fn create_window_target(&mut self, frame: FrameInfo, format: crate::gpu::abi::GpuTextureFormat) -> Result<Output, String> {
        let size = frame.dimensions();
        self.configure_surface(size.width as u32, size.height as u32).map_err(|e| e.to_string())?;
        let image = self.executor.color_image(Size { width: size.width, height: size.height }, format, 1)?;
        Ok(Output {
            #[cfg(any(test, feature = "test-support"))]
            target: replay::identity::<Backend>(&image.core, &image),
            image,
            colors: None,
            window_depth: true,
        })
    }

    /// Prepare one native image in each selected format before submission.
    pub(crate) fn create_attachments(&mut self, size: Size, init: crate::gpu::blit::PassInit<Image>) -> Result<Output, String> {
        let (image, set) = crate::gpu::blit::AttachmentSet::new(init, |format, samples| self.executor.color_image(size, format, samples))?;
        Ok(Output {
            #[cfg(any(test, feature = "test-support"))]
            target: replay::identity::<Backend>(&image.core, &image),
            image,
            colors: Some(Box::new(set)),
            window_depth: false,
        })
    }

    /// Pipeline cache keys include every active and missing location.
    /// Prepare without consulting any completed public attachment.
    pub(crate) fn prepare_pass_block(
        &mut self,
        block: &crate::gpu::record::PassCommands<Backend>,
        output: Option<&Output>,
        outputs: &[crate::gpu::blit::PassImages<Image>],
    ) -> Result<PreparedBlock, String> {
        let signature = match output {
            Some(output) => output.signature(),
            None => renderer::Signature::single(self.window.presentation.config().format, true),
        };
        self.executor.prepare_inputs(block, signature, outputs)
    }

    /// Drain callbacks before releasing any presentation or resource dependencies.
    pub(crate) fn shutdown(&mut self) {
        self.executor.shutdown();
    }
    /// Reserve capacity before publishing a new buffer or geometry.
    pub(crate) fn reserve_linear(&mut self, source: &crate::gpu::resource::BufferVersion<Backend>) -> std::result::Result<(), String> {
        self.executor.reserve_buffer(source)
    }
    /// Test only. Defer collection of completed graphics submissions.
    #[cfg(test)]
    pub(crate) fn hold_graphics(&mut self, hold: bool) {
        self.executor.hold_graphics = hold;
    }
    /// The COM endpoint checks the RGBA size and input length. The upload owns staging through completion.
    pub(crate) fn upload_rgba(&mut self, size: Size, pixels: Option<&[u8]>) -> Result<Rc<Image>, String> {
        self.executor.image(size, wgpu::TextureFormat::Rgba8Unorm, pixels, false)
    }
    /// Read once at the public error boundary. Every fresh operation clears it.
    pub(crate) fn take_upload_status(&mut self) -> Option<neocogi_com_sdk::NcStatus> {
        self.executor.upload_status.take()
    }
    /// Exclusively observe native writes during a standalone transfer.
    pub(crate) fn upload_state(&mut self) -> &mut crate::gpu::native::IssueState {
        &mut self.executor.upload_state
    }
    /// Stage a request-local aligned interval and retain it until mapping completes.
    pub(crate) fn read_linear(&mut self, source: &crate::gpu::resource::BufferVersion<Backend>, offset: usize, len: usize) -> Result<CompletionFence, String> {
        self.executor.read_linear(source, offset, len)
    }
    /// Imported images complete their native error transaction before resource publication.
    pub fn prepare_texture(&mut self, texture: std::rc::Rc<crate::gpu::resource::TextureVersion<Backend>>) -> Result<(), String> {
        self.executor.prepare_texture(texture)
    }

    /// Keep the selected target metadata for encoding.
    fn begin(&mut self, width: i32, height: i32, clear: [f32; 4]) {
        self.width = width as u32;
        self.height = height as u32;
        self.clear_color = clear;
    }
    /// Direct replay shares the batch executor. Validate and stage every
    /// occurrence first, then acquire and submit the copies and draws together.
    fn finish(&mut self, output: Option<Output>, replay: &DirectPass) -> Result<Option<Rc<Image>>, FrameError> {
        let pass = replay.commands()?;
        self.executor.begin_batch(crate::gpu::backends::Delivery::Synchronous)?;
        let mut attachments = Vec::new();
        let encoded = (|| -> Result<_, FrameError> {
            attachments = crate::gpu::resource::batch::reserve(14).map_err(crate::gpu::abi::RenderError::from)?;
            let mut blocks = Vec::new();
            if let Some(pass) = pass {
                blocks = crate::gpu::resource::batch::reserve(1).map_err(crate::gpu::abi::RenderError::from)?;
                blocks.push(self.prepare_pass_block(pass, output.as_ref(), &[])?);
            }
            let target = match output {
                Some(output) => FrameTarget::Texture(output),
                None => {
                    let actual = self.window.drawable.native.size().map_err(crate::gpu::abi::RenderError::from)?;
                    if (actual.width, actual.height) != (self.width as i32, self.height as i32) {
                        return Err(FrameError::window_retry("WGPU drawable changed before acquisition"));
                    }
                    FrameTarget::Window(self.acquire_surface_frame()?)
                }
            };
            let command = self.core.scoped(|| {
                let mut encoder = self.core.device.create_command_encoder(&Default::default());
                self.record_target(&target, &blocks, &mut encoder, &mut attachments)
                    .map_err(|error| error.to_string())?;
                Ok(encoder.finish())
            })?;
            Ok((target, command, blocks))
        })();
        let (target, command, blocks) = match encoded {
            Err(error) => {
                self.executor.cancel_batch();
                if let Some(status) = self.take_upload_status() {
                    return Err(crate::gpu::abi::RenderError::new(status, error.to_string()).into());
                }
                return Err(error);
            }
            Ok(parts) => parts,
        };
        self.executor.end_batch(Some(command), blocks, attachments)?.ok_or("missing WGPU submission")?;
        match target {
            FrameTarget::Window(frame) => {
                self.present(frame)?;
                Ok(None)
            }
            FrameTarget::Texture(output) => Ok(Some(output.image)),
        }
    }

    /// Present only after recording/submission scopes succeeded, then own presentation diagnostics too.
    fn present(&mut self, frame: wgpu::SurfaceTexture) -> Result<(), FrameError> {
        #[cfg(test)]
        if std::mem::take(&mut self.present_failure) {
            // WGPU removes presentation before rejecting an existing acquired output. Deliberately
            // reach that native prefix to exercise real present-error propagation, not a fake Result.
            let config = self.window.presentation.config().clone();
            let rejected = self.core.scoped(|| {
                self.window.drawable.surface.configure(&self.core.device, &config);
                Ok(())
            });
            assert!(rejected.is_err(), "fixture requires an acquired output");
        }
        let result = self.core.scoped(|| {
            self.executor.queue.present(frame);
            Ok(())
        });
        if result.is_err() {
            self.window.presentation.invalidate();
        }
        result.map_err(FrameError::new)
    }

    /// Encode one ordered pass. Its source copies precede its render pass,
    /// and query resolution precedes the next pass in the same encoder.
    fn record_target(
        &self,
        target: &FrameTarget,
        commands: &[PreparedBlock],
        encoder: &mut wgpu::CommandEncoder,
        attachments: &mut Vec<Rc<Image>>,
    ) -> Result<(), FrameError> {
        let signature = match target {
            FrameTarget::Window(frame) => renderer::Signature::single(frame.texture.format(), true),
            FrameTarget::Texture(output) => output.signature(),
        };
        for block in commands {
            self.executor.admit(block, signature)?;
        }
        let view = match target {
            FrameTarget::Window(frame) => frame.texture.create_view(&Default::default()),
            FrameTarget::Texture(output) => output.image.view.clone(),
        };
        let depth;

        // Keep source copies and destination views aligned by location.
        // The render pass and every pipeline must have identical holes.
        let mut colors: [Option<wgpu::RenderPassColorAttachment<'_>>; 4] = Default::default();
        let mut span = 1;
        match target {
            FrameTarget::Texture(Output { colors: Some(set), .. }) => {
                span = 0;
                depth = set.depth.as_ref().map(|d| {
                    let image = &d.image;
                    attachments.push(image.clone());
                    if let Some(source) = &d.init.previous {
                        encoder.copy_texture_to_texture(source._texture.as_image_copy(), image._texture.as_image_copy(), source._texture.size());
                        attachments.push(source.clone());
                    }
                    let stencil = image._texture.format().has_stencil_aspect().then_some(if d.init.load.stencil {
                        wgpu::LoadOp::Load
                    } else {
                        wgpu::LoadOp::Clear(u32::from(d.init.stencil))
                    });
                    let load = if d.init.load.depth {
                        wgpu::LoadOp::Load
                    } else {
                        wgpu::LoadOp::Clear(d.init.clear)
                    };
                    (image.view.clone(), load, stencil)
                });
                for (slot, (image, init)) in set.images.iter().zip(&set.init).enumerate() {
                    let (Some(image), Some(init)) = (image, init) else { continue };
                    attachments.push(image.clone());
                    if let Some(source) = &init.previous {
                        encoder.copy_texture_to_texture(source._texture.as_image_copy(), image._texture.as_image_copy(), source._texture.size());
                        attachments.push(source.clone());
                    }
                    // f64 represents every 32-bit integer exactly.
                    use crate::gpu::abi::GpuClearColor as C;
                    let clear = match init.clear {
                        C::Float(v) => v.map(f64::from),
                        C::Sint(v) => v.map(f64::from),
                        C::Uint(v) => v.map(f64::from),
                    };
                    let mut color = color_attachment(&image.view, clear, init.previous.is_some());
                    if let Some(ms) = &set.multisampled[slot] {
                        attachments.push(ms.clone());
                        color.view = &ms.view;
                        color.resolve_target = Some(&image.view);
                        color.ops.store = wgpu::StoreOp::Discard;
                    }
                    colors[slot] = Some(color);
                    span = slot + 1;
                }
            }
            FrameTarget::Texture(output) => {
                {
                    depth = if output.window_depth {
                        Some((self.window.presentation.depth()?.view.clone(), wgpu::LoadOp::Clear(self.clear_depth), None))
                    } else {
                        None
                    };
                }
                attachments.push(output.image.clone());
                colors[0] = Some(color_attachment(&view, self.clear_color.map(f64::from), false));
            }
            FrameTarget::Window(_) => {
                depth = Some((self.window.presentation.depth()?.view.clone(), wgpu::LoadOp::Clear(self.clear_depth), None));
                colors[0] = Some(color_attachment(&view, self.clear_color.map(f64::from), false));
            }
        }
        Self::record_commands(&self.executor, commands, [self.width, self.height], encoder, &colors[..span], depth)?;
        Ok(())
    }

    /// Compile and stage all pass inputs before acquisition. Copy commands
    /// and every render pass then share one ordered queue submission.
    pub(crate) fn render_batch(
        &mut self,
        mut passes: Vec<crate::gpu::device::backend_driver::Prepared>,
        outputs: &[crate::gpu::blit::PassImages<Image>],
        capture: Option<&mut crate::gpu::readback::WindowCapture<CompletionFence>>,
        delivery: crate::gpu::backends::Delivery,
    ) -> crate::gpu::device::batch::Issue<CompletionFence> {
        use crate::gpu::device::batch::Issue;
        let mut attachments = Vec::new();
        let mut blocks = Vec::new();
        let start = (|| -> Result<_, crate::gpu::abi::RenderError> {
            self.executor.begin_batch(delivery)?;
            let last = passes.last().ok_or_else(|| FrameError::new("empty render batch"))?;
            let size = last.frame_info.dimensions();

            attachments = crate::gpu::resource::batch::reserve(14 * passes.len())?;
            blocks = crate::gpu::resource::batch::reserve(passes.len())?;
            if last.target.is_none() {
                self.configure_surface(size.width as u32, size.height as u32)?;
            }
            let copy = capture.map(|out| self.prepare_capture(out)).transpose().map_err(FrameError::new)?;
            let window = last.target.is_none();
            for pass in &mut passes {
                pass.compile(self, outputs)?;
            }
            if copy.is_some() {
                self.executor.reserve_uploads(1).map_err(FrameError::new)?;
            }
            let window = if window { Some(self.acquire_surface_frame()?) } else { None };
            Ok((window, copy))
        })();
        let (mut window, copy) = match start {
            Err(mut e) => {
                self.executor.cancel_batch();
                if let Some(status) = self.take_upload_status() {
                    e.status = status;
                }
                return Issue::Rejected(e);
            }
            Ok(pair) => pair,
        };
        let core = self.core.clone();
        let mut present = None;
        let encoded = core.scoped(|| {
            let mut encoder = core.device.create_command_encoder(&Default::default());
            let mut copied = false;
            for pass in passes.drain(..) {
                let size = pass.frame_info.dimensions();
                self.begin(size.width, size.height, pass.frame_info.clear());
                self.clear_depth = pass.frame_info.clear_depth();
                let target = match pass.target {
                    None => FrameTarget::Window(window.take().ok_or("missing acquired output")?),
                    Some(output) => FrameTarget::Texture(output),
                };
                self.record_target(&target, pass.commands.as_slice(), &mut encoder, &mut attachments)
                    .map_err(|e| e.to_string())?;
                blocks.extend(pass.commands);
                if let Some(request) = &copy
                    && !copied
                {
                    let texture = match &target {
                        FrameTarget::Window(frame) => Some(&frame.texture),
                        FrameTarget::Texture(output) if output.window_depth => Some(&output.image._texture),
                        _ => None,
                    };
                    if let Some(source) = texture {
                        request.record(&mut encoder, source);
                        copied = true;
                    }
                }
                if let FrameTarget::Window(frame) = target {
                    present = Some(frame);
                }
            }
            if copy.is_some() && !copied {
                return Err("missing capture source".into());
            }
            Ok(encoder.finish())
        });
        let command = match encoded.and_then(|command| {
            if let Some(request) = &copy {
                self.executor.hold_read(request)?;
            }
            Ok(command)
        }) {
            Ok(command) => command,
            Err(error) => {
                self.executor.cancel_batch();
                return Issue::Rejected(FrameError::new(error).into());
            }
        };
        let index = match self.executor.end_batch(Some(command), blocks, attachments) {
            Ok(Some(index)) => index,
            Ok(None) => return Issue::Rejected(FrameError::new("missing encoded batch").into()),
            Err(error) if !self.executor.upload_state.attempted() => return Issue::Rejected(FrameError::new(error).into()),
            Err(error) => return Issue::Failed(FrameError::new(error).into(), None),
        };
        let fence = match copy {
            Some(request) => request.map(core, index),
            None => CompletionFence::submitted(core, index),
        };
        if let Some(frame) = present
            && let Err(error) = self.present(frame)
        {
            return Issue::Failed(error.into(), Some(fence));
        }
        Issue::Submitted(fence)
    }

    /// One pass preserves depth and painter order; each block establishes complete native state.
    fn record_commands(
        executor: &renderer::Executor,
        commands: &[PreparedBlock],
        [width, height]: [u32; 2],
        encoder: &mut wgpu::CommandEncoder,
        colors: &[Option<wgpu::RenderPassColorAttachment<'_>>],
        depth: Option<PassDepth>,
    ) -> Result<(), FrameError> {
        let queries = commands.iter().find_map(PreparedBlock::query_pool);
        // One pass preserves depth between draws and ordered views. Client regional clears
        // initialize only their own roots; they never become attachment-wide load operations.
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("neocogi.ui.render_pass"),
                color_attachments: colors,
                depth_stencil_attachment: if let Some((ref view, load, stencil)) = depth {
                    Some(wgpu::RenderPassDepthStencilAttachment {
                        view,
                        depth_ops: Some(wgpu::Operations {
                            load,
                            // Generic views share depth within the pass; only regional commands reset it.
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: stencil.map(|load| wgpu::Operations { load, store: wgpu::StoreOp::Store }),
                    })
                } else {
                    None
                },
                timestamp_writes: None,
                occlusion_query_set: queries.map(|pool| &pool.set),

                multiview_mask: None,
            });
            pass.set_scissor_rect(0, 0, width, height);
            let size = Size {
                width: width as i32,
                height: height as i32,
            };
            for command in commands {
                executor.record(&mut pass, command, size, size).map_err(FrameError::new)?;
            }
            // The GL backend can use a framebuffer blit at end of pass.
            // Neither a clipped final draw nor rasterizer discard may
            // restrict that resolve to the last command's scissor.
            if colors.iter().flatten().any(|color| color.resolve_target.is_some()) {
                pass.set_scissor_rect(0, 0, width, height);
            }
        }
        if let Some(pool) = queries {
            pool.resolve(encoder);
        }
        Ok(())
    }
}

/// Load only an image initialized by a preceding full copy. Other colors
/// receive the exact typed clear, including transparent DontCare.
fn color_attachment(view: &wgpu::TextureView, clear: [f64; 4], load: bool) -> wgpu::RenderPassColorAttachment<'_> {
    let [r, g, b, a] = clear;
    wgpu::RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: wgpu::Operations {
            load: if load {
                wgpu::LoadOp::Load
            } else {
                wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a })
            },
            store: wgpu::StoreOp::Store,
        },
    }
}

/// Exclusive target. Only finish acquires, submits or presents.
///
/// ```compile_fail,E0603
/// use neocogi_platform::gpu::backends::wgpu::PreparedBlock;
/// ```
#[must_use = "call finish to submit the WGPU frame and observe errors"]
pub struct WgpuFrame<'a> {
    /// Exclusive current-thread backend ownership.
    backend: &'a mut WgpuRenderer,
    /// None denotes a window whose surface image has not yet been acquired.
    output: Option<Output>,
    /// Direct logical owners pending explicit finish.
    replay: DirectPass,
}
impl WgpuFrame<'_> {
    /// Admit an exact logical destination without acquiring or uploading.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn attach_pass(&mut self, block: &Rc<crate::gpu::record::PassCommands<Backend>>) -> Result<(), FrameError> {
        let size = Size {
            width: self.backend.width as i32,
            height: self.backend.height as i32,
        };
        self.replay
            .attach(&self.backend.core, size, self.output.as_ref().map(|output| &output.target), block)
    }
}
impl RendererFrame for WgpuFrame<'_> {
    type Image = Rc<Image>;
    /// Submit the whole selected target and observe all native error scopes before presentation.
    fn finish(mut self) -> Result<Option<Rc<Image>>, FrameError> {
        self.backend.finish(self.output.take(), &self.replay)
    }
}
impl Drop for WgpuFrame<'_> {
    /// Observe earlier work on abandonment without submitting the captured blocks.
    fn drop(&mut self) {
        self.output.take();
        let _ = self.backend.executor.collect();
    }
}
impl RendererBackend for WgpuRenderer {
    type Image = Rc<Image>;
    type Output = Output;
    type Frame<'a> = WgpuFrame<'a>;
    fn frame(&mut self, info: FrameInfo) -> Result<Self::Frame<'_>, FrameError> {
        self.executor.collect().map_err(FrameError::new)?;
        let dimensions = replay::size(info);
        self.configure_surface(dimensions.width as u32, dimensions.height as u32)?;
        self.begin(dimensions.width, dimensions.height, info.clear());
        self.clear_depth = info.clear_depth();
        Ok(WgpuFrame {
            backend: self,
            output: None,
            replay: DirectPass::default(),
        })
    }

    /// Allocates a private single-use destination without an unnecessary CPU zero image.
    fn create_render_texture(&mut self, size: Size) -> Result<Output, TextureError> {
        neocogi_platform::render::checked_rgba_len(size.width, size.height)?;
        self.executor
            .image(size, wgpu::TextureFormat::Rgba8Unorm, None, true)
            .map(|image| Output {
                #[cfg(any(test, feature = "test-support"))]
                target: replay::identity::<Backend>(&image.core, &image),
                image,
                colors: None,
                window_depth: false,
            })
            .map_err(TextureError::backend)
    }
    /// Consumes only a compatible destination; a completed image cannot be passed here again.
    fn texture_frame(&mut self, info: FrameInfo, output: Output) -> Result<WgpuFrame<'_>, FrameError> {
        let size = replay::size(info);
        if !Rc::ptr_eq(&self.core, &output.image.core) || (size.width, size.height) != (output.image.size.width, output.image.size.height) {
            return Err(FrameError::new("invalid WGPU output"));
        }
        self.executor.collect().map_err(FrameError::new)?;
        self.begin(size.width, size.height, info.clear());
        self.clear_depth = info.clear_depth();
        Ok(WgpuFrame {
            backend: self,
            output: Some(output),
            replay: DirectPass::default(),
        })
    }
    /// Completion and retirement never acquire, clear or present a target.
    fn maintain(&mut self) -> Result<(), FrameError> {
        self.executor.collect().map_err(FrameError::new)
    }
    /// Absent ordinary contents have WGPU's guaranteed defined zero initialization.
    fn create_texture(&mut self, size: Size, pixels: Option<&[u8]>) -> Result<Rc<Image>, TextureError> {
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
        self.executor
            .image(size, wgpu::TextureFormat::Rgba8Unorm, pixels, false)
            .map_err(TextureError::backend)
    }
}

#[cfg(test)]
mod tests;

/// The packed image is copied as a unit, then each aspect is loaded or
/// cleared independently. The optional stencil load is absent on windows.
type PassDepth = (wgpu::TextureView, wgpu::LoadOp<f32>, Option<wgpu::LoadOp<u32>>);
