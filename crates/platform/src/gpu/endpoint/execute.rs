//! Native GPU execution remains local to this plugin; only construction differs between selected backends.
use super::*;
use neocogi_platform::render::{Color, FrameError, FrameInfo, RendererBackend, RendererFrame, prelude::Dimensioni};

#[cfg(feature = "glow")]
pub(crate) use neocogi_platform::gpu::backends::glow::{Backend, Core, GLRenderer as Renderer};
#[cfg(feature = "vulkan")]
pub(crate) use neocogi_platform::gpu::backends::vulkan::{Backend, VulkanRenderer as Renderer};
#[cfg(feature = "vulkan")]
pub(crate) use neocogi_platform::gpu::backends::vulkan::SurfaceObserver as Drawable;
#[cfg(feature = "wgpu")]
pub(crate) use neocogi_platform::gpu::backends::wgpu::{Backend, WgpuRenderer as Renderer};
#[cfg(feature = "webgl")]
pub(crate) use neocogi_platform::gpu::backends::webgl::{Backend, Core, WebGlCanvasRenderer as Renderer};
/// WebGL observes the drawing buffer through the physical context owner.
#[cfg(target_arch = "wasm32")]
pub(crate) type Drawable = Core;
/// Native immutable image selected with its statically typed resource family.
pub(crate) type Image = <Renderer as RendererBackend>::Image;
/// Consumed private output target; cannot be reused after publication.
type Output = <Renderer as RendererBackend>::Output;
/// Browser objects stay in the statically assembled platform implementation.
#[cfg(target_arch = "wasm32")]
pub(crate) type Window = web_sys::HtmlCanvasElement;

/// Concrete native owner. Its field order destroys all UI/application GPU resources before the surface.
pub(crate) struct Gpu {
    /// UI and generic application graphics execute on this single concrete backend.
    renderer: Renderer,
    /// Uses the selected GL context for test-only readback and measurements.
    #[cfg(all(any(test, feature = "test-support"), feature = "glow"))]
    gl: std::rc::Rc<glow::Context>,
    /// Test-only readback captures completed GPU output before the window swap.
    #[cfg(all(any(test, feature = "test-support"), feature = "glow"))]
    last_pixels: Vec<u8>,
    /// Native observation is retained alongside the execution context.
    #[cfg(any(feature = "glow", feature = "wgpu"))]
    pub(super) drawable: ComArc<IDrawableAbi>,
    /// Browser canvas stays live while its context is active.
    #[cfg(target_arch = "wasm32")]
    window: Window,
}

impl Gpu {
    /// Test-only cost sample separates native preparation from completed execution;
    /// it bypasses acceptance readback and presentation and adds no deployed telemetry.
    #[cfg(all(any(test, feature = "test-support"), feature = "glow", not(target_arch = "wasm32")))]
    pub(crate) fn measure(&mut self, blocks: &[std::rc::Rc<neocogi_platform::gpu::record::Block<Backend>>], sample: crate::platform::testing::Sample) {
        use glow::HasContext;
        use std::time::Instant;
        let crate::platform::testing::Sample {
            setup_ns,
            record_ns,
            mixed,
            commands,
            draws,
            buffers,
            textures,
            pipelines,
        } = sample;
        self.current().unwrap();
        // SAFETY: The live owning GL context is selected throughout this measurement.
        let adapter = unsafe { self.gl.get_parameter_string(glow::RENDERER) };
        let setup_calls = crate::platform::testing::calls::take();
        let mut cold = (0, 0);
        let mut cold_calls = crate::platform::testing::calls::Calls::default();
        let mut warm = (0, 0);
        for frame in 0..=100 {
            let start = Instant::now();
            let prepared = blocks
                .iter()
                .map(|block| self.renderer.prepare_block(block, false).unwrap())
                .collect::<Vec<_>>();
            let preparation = start.elapsed().as_nanos();
            let start = Instant::now();
            let mut target = self
                .renderer
                .frame(FrameInfo::try_new(Dimensioni::new(64, 64), Color { r: 0, g: 0, b: 0, a: 255 }).unwrap())
                .unwrap();
            for block in &prepared {
                target.execute_block(block);
            }
            target.finish().unwrap();
            // SAFETY: Finish completes commands from this test's current context.
            unsafe {
                self.gl.finish();
            }
            let execution = start.elapsed().as_nanos();
            if frame == 0 {
                cold = (preparation, execution);
                cold_calls = crate::platform::testing::calls::take();
            } else {
                warm.0 += preparation;
                warm.1 += execution;
            }
        }
        let warm_calls = crate::platform::testing::calls::take();
        println!("native_calls setup={setup_calls:?} cold={cold_calls:?} warm_total={warm_calls:?}");
        println!(
            "native_cost workload={} adapter={adapter:?} size=64x64 setup_ns={setup_ns} ui_record_ns={record_ns} commands={commands} draws={draws} buffer_versions={buffers} texture_versions={textures} pipeline_versions={pipelines} cold_prepare_ns={} cold_completed_execute_ns={} warm_frames=100 warm_prepare_ns={} warm_completed_execute_ns={} reused_immutable_versions=true",
            if mixed { "ui+application" } else { "ui" },
            cold.0,
            cold.1,
            warm.0 / 100,
            warm.1 / 100
        );
    }
    /// Create execution state from a trusted presentation generation.
    ///
    /// # Safety
    /// The owner must supply matching live handles or dedicated GLES
    /// dispatch and keep them valid through its last release on this thread.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) unsafe fn open(drawable: ComArc<IDrawableAbi>, request: DrawableRequest) -> Result<Self, String> {
        let actual = drawable.pixel_size().into_result().map_err(|s| s.to_string())?;
        if actual.width <= 0 || actual.height <= 0 {
            return Err("initial drawable extent must be positive".into());
        }
        #[cfg(feature = "glow")]
        {
            let DrawableRequest::Gles3 { depth_bits } = request else {
                return Err("incompatible GLES profile".into());
            };
            // SAFETY: the trusted adapter owns this dedicated context and all
            // dispatch entries for the lifetime of the returned projection.
            let core = unsafe { Core::acquire(&drawable, depth_bits) }?;
            #[cfg(any(test, feature = "test-support"))]
            let gl = core.dispatch().clone();
            let renderer = Renderer::new(core, actual.width as u32, actual.height as u32)?;
            Ok(Self {
                renderer,
                #[cfg(any(test, feature = "test-support"))]
                gl,
                drawable,
                #[cfg(any(test, feature = "test-support"))]
                last_pixels: Vec::new(),
            })
        }
        #[cfg(not(feature = "glow"))]
        {
            #[cfg(feature = "vulkan")]
            if request != DrawableRequest::VulkanWindow {
                return Err("Vulkan window required".into());
            }
            #[cfg(feature = "wgpu")]
            if !matches!(request, DrawableRequest::NativeWindow { .. }) {
                return Err("native window required".into());
            }
            // SAFETY: the caller guarantees the exact pair is live for
            // the whole generation. The renderer retains this owner.
            let window = unsafe { crate::gpu::native_window::NativeWindow::acquire(drawable.clone()) }.map_err(|s| s.to_string())?;
            let renderer = Renderer::from_window(window, actual.width as u32, actual.height as u32)?;
            Ok(Self {
                renderer,
                #[cfg(feature = "wgpu")]
                drawable,
            })
        }
    }
    /// Creates the browser renderer using the same common graphics execution path.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn from_canvas(window: Window) -> Result<Self, String> {
        use wasm_bindgen::JsCast;
        let webgl = window
            .get_context("webgl2")
            .map_err(|error| format!("{error:?}"))?
            .ok_or("WebGL 2 is unavailable")?
            .dyn_into::<web_sys::WebGl2RenderingContext>()
            .map_err(|_| "canvas context is not WebGL 2")?;
        let core = Core::from_canvas(window.clone(), webgl)?;
        let actual = core.drawable_size()?;
        let renderer = Renderer::new(core, actual.width as u32, actual.height as u32)?;
        Ok(Self { renderer, window })
    }
    /// Copy only the shared canvas reference for CSS synchronization.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn window(&self) -> Window {
        self.window.clone()
    }
    /// Vulkan metadata continues to observe the real surface while renderer state is detached.
    #[cfg(feature = "vulkan")]
    pub(crate) fn drawable(&self) -> Rc<Drawable> {
        self.renderer.surface_observer()
    }
    /// Selects this GL context before any native resource operation; explicit APIs need no global selection.
    fn current(&self) -> Result<(), String> {
        #[cfg(any(feature = "glow", feature = "webgl"))]
        self.renderer.make_current()?;
        Ok(())
    }

    /// Runs completion/retirement maintenance on the selected device before CPU quota admission.
    pub(crate) fn maintain(&mut self) -> Result<(), String> {
        self.current()?;
        self.renderer.maintain().map_err(|error| error.to_string())
    }
    /// Shares physical device lifetime without retaining this driver or its queues.
    pub(crate) fn core(&self) -> std::rc::Rc<<Backend as neocogi_platform::gpu::native::NativeResources>::Core> {
        self.renderer.core()
    }
    /// Atlas replacement uses the common immutable image realization before publishing UI metadata.
    pub(crate) fn prepare_texture(&mut self, texture: std::rc::Rc<neocogi_platform::gpu::resource::TextureVersion<Backend>>) -> Result<(), String> {
        self.current()?;
        self.renderer.prepare_texture(texture)
    }
    /// Executes only validated owned commands; no foreign method is invoked while a frame is acquired.
    pub(crate) fn render(&mut self, info: RenderInfo, prepared: &Prepared) -> Result<(), RenderError> {
        #[cfg(feature = "vulkan")]
        self.renderer.prepare_window(info.size)?;
        self.render_target(info, prepared, None).map(|_| ())
    }

    /// A fresh destination is consumed before a completed immutable image can be published.
    pub(crate) fn render_surface(&mut self, info: RenderInfo, prepared: &Prepared) -> Result<Image, RenderError> {
        self.current().map_err(FrameError::new)?;
        let output = self
            .renderer
            .create_render_texture(info.size)
            .map_err(|error| FrameError::new(error.to_string()))?;
        self.render_target(info, prepared, Some(output))?
            .ok_or_else(|| RenderError::from(FrameError::new("offscreen frame returned no image")))
    }

    /// Shares validated command execution while keeping target acquisition and presentation explicit.
    fn render_target(&mut self, info: RenderInfo, prepared: &Prepared, target: Option<Output>) -> Result<Option<Image>, RenderError> {
        self.current().map_err(FrameError::new)?;
        let [r, g, b, a] = info.clear.to_le_bytes();
        let dimensions = Dimensioni::new(info.size.width, info.size.height);
        let frame_info = FrameInfo::try_new(dimensions, Color { r, g, b, a }).map_err(|error| FrameError::new(error.to_string()))?;
        // Resource compilation/upload finishes before any target acquire or attachment clear.
        let blocks = prepared
            .blocks()
            .iter()
            .map(|block| self.renderer.prepare_block(block, target.is_some()))
            .collect::<Result<Vec<_>, String>>()
            .map_err(FrameError::new)?;
        #[cfg(all(not(target_arch = "wasm32"), feature = "glow"))]
        let offscreen = target.is_some();
        let mut frame = match target {
            #[cfg(feature = "vulkan")]
            None => self.renderer.prepared_window_frame(frame_info),
            #[cfg(not(feature = "vulkan"))]
            None => self.renderer.frame(frame_info),
            Some(output) => self.renderer.texture_frame(frame_info, output),
        }?;
        for block in &blocks {
            frame.execute_block(block);
        }
        // Drop abandons; consuming finish alone submits. Vulkan/WGPU also present inside their finish.
        let completed = frame.finish()?;
        #[cfg(any(feature = "glow", feature = "webgl"))]
        {
            #[cfg(all(any(test, feature = "test-support"), feature = "glow"))]
            if !offscreen {
                use glow::HasContext;
                self.last_pixels.resize(info.size.width as usize * info.size.height as usize * 4, 0);
                // SAFETY: The complete RGBA output is allocated, and the live native context remains current.
                unsafe {
                    self.gl.read_pixels(
                        0,
                        0,
                        info.size.width,
                        info.size.height,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelPackData::Slice(Some(&mut self.last_pixels)),
                    );
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            if !offscreen {
                self.renderer.core().present().map_err(FrameError::new)?;
            }
        }
        Ok(completed)
    }
    /// Completed GPU output is available only to native acceptance tests, never through a production ABI.
    #[cfg(all(any(test, feature = "test-support"), feature = "glow"))]
    pub(crate) fn last_pixels(&self) -> &[u8] {
        &self.last_pixels
    }
    /// Creates an immutable initialized image whose native backing owns its retirement sender.
    pub(crate) fn create_texture(&mut self, size: Size, pixels: Option<&[u8]>) -> Result<Image, String> {
        self.current()?;
        self.renderer.create_texture(size, pixels).map_err(|error| error.to_string())
    }
}

impl Drop for Gpu {
    /// Selects the owning context before field destruction; destruction never submits or presents.
    fn drop(&mut self) {
        let _ = self.current();
    }
}
