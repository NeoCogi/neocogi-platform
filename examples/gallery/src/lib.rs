//! An interactive gallery built exclusively against the public rendering
//! and platform contracts. Both hosts drive the same state one frame at a time.
#![deny(missing_docs)]
use neocogi_com_sdk::{com_object, ComBox, ComArc, ComRef, ComOption, ComResult, NcCopyFromBufferOffset, NcStatus, NC_E_INVALID_ARG};
use neocogi_platform_contracts::render::{abi::*, platform::*};
use neocogi_platform_contracts::render::app::{Application, CloseDecision, Update, WindowInput};
use std::{collections::VecDeque, task::Poll};

mod controls;
mod gpu;
mod overlay;
mod scenes;
mod work;
#[cfg(feature = "test-support")]
pub use work::Probe;
use work::{GalleryWork, Attempt, Purpose, Delivery};
/// Unsubmitted operations live only for one frame attempt.
type Batch = ComBox<IRenderBatchAbi>;

pub use controls::Scene;
use controls::{Controls, Layout};
/// A registered drawing target on the gallery window.
type Surface = ComArc<IRenderSurfaceAbi>;
use scenes::Exhibit;
type Result<T> = std::result::Result<T, RenderError>;
type Device = IRenderDeviceWrapper;
/// Only the currently borrowed encoder is available to resource helpers.
type Encoder<'a> = neocogi_com_sdk::ComMut<'a, IRenderEncoderAbi>;
type Window = IPlatformWindowWrapper;
type View = ComBox<IRenderViewAbi>;
type Pipeline = ComBox<IGpuPipelineAbi>;
type Buffer = ComBox<IImmutableGpuBufferAbi>;
/// A single initialized generation held through record time.
type Transient = ComBox<ITransientGpuBufferAbi>;
type Texture = ComBox<IGpuTextureAbi>;
type Sampler = ComBox<IGpuSamplerAbi>;
type Geometry = ComBox<IGpuGeometryAbi>;
type Work = ComBox<IGpuSubmissionAbi>;

/// The host should yield between attempts when rendering is suspended.
#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    /// A new frame was accepted.
    Presented,
    /// Window minimized, in-flight limit reached or swapchain recovering.
    Idle,
}

/// Detached terminal results. No scene or window authority escapes.
#[derive(Debug)]
pub struct Summary {
    /// Last selected scene.
    pub scene: Scene,
    /// Last display or completion diagnostic.
    pub detail: String,
    /// Optional final native screenshot in top-left RGBA order.
    pub image: Option<(Size, Vec<u8>)>,
}

/// Shared application. The standalone runner owns its window.
pub struct Gallery {
    /// Own every receipt through completion, even across navigation.
    work: GalleryWork,
    /// Lazily created scene and its reset identity.
    active: Option<(u64, Exhibit)>,
    /// Small UI renderer with a single shared draw.
    overlay: overlay::Overlay,
    /// Framebuffer resources for scene drawing and controls.
    surface: Surface,
    /// Current user choices.
    controls: Controls,
    /// Validate and consume a single event at a time.
    input: WindowInput,
    /// Reuse the bounded event prefix until we know the post-poll layout.
    events: Vec<UiInput>,
    /// Application-local policy, called only after the update releases the window.
    close: Box<dyn FnMut() -> CloseDecision>,
    /// Actual backend determined during host assembly.
    backend: &'static str,
    /// Immutable device capabilities for scene selection.
    caps: ComArc<IGpuCapabilitiesAbi>,
    /// Sequence numbers never depend on animation time or pause.
    invocation: u64,
    /// Test-only request consumed after recording, before the window submission.
    #[cfg(feature = "test-support")]
    stale_window: bool,
}
impl Gallery {
    /// Initial request. Every subsequent frame uses the actual drawable extent.
    pub const SIZE: Size = Size { width: 1280, height: 800 };

    /// Open the controls once. Individual demonstrations allocate on selection.
    pub fn new(window: &mut Window, backend: &'static str, scene: Scene, close: impl FnMut() -> CloseDecision + 'static) -> Result<Self> {
        let mut device = window.device().into_result()?;
        let caps = device.capabilities().into_result()?;
        if caps.feature(GpuFeature::RenderBatch).into_result()? == GpuSupport::Unsupported {
            return Err(RenderError::new(RENDER_E_UNSUPPORTED, "Gallery requires ordered render batches"));
        }
        let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result()?;
        let overlay = overlay::Overlay::new(&mut window.encoder().into_result()?, &surface)?;
        Ok(Self {
            work: GalleryWork::default(),
            active: None,
            overlay,
            surface,
            controls: Controls::new(scene),
            input: WindowInput::new()?,
            events: Vec::new(),
            close: Box::new(close),
            backend,
            caps,
            invocation: 0,
            #[cfg(feature = "test-support")]
            stale_window: false,
        })
    }
    /// Keyboard, pointer and deterministic native tour selection share this path.
    pub fn select(&mut self, scene: Scene) {
        self.controls.select(scene);
        // No callback may access the old scene, even if finish is next.
        self.active = None;
    }
    /// Start in the second mode, equivalent to the Enter shortcut.
    pub fn set_alternate(&mut self, alternate: bool) {
        self.controls.alternate = alternate;
    }
    /// Queue one click in normalized image coordinates, from the top left.
    pub fn pick(&mut self, uv: [f32; 2]) -> Result<()> {
        if self.scene() != Scene::Picking || !uv.into_iter().all(|v| (0.0..1.0).contains(&v)) {
            return Err(NC_E_INVALID_ARG.into());
        }
        self.controls.pick = Some(uv);
        Ok(())
    }
    /// Name of the active demonstration.
    pub fn scene(&self) -> Scene {
        self.controls.scene
    }
    /// Human-readable details including the current fallback, if any.
    pub fn detail(&self) -> &str {
        self.active.as_ref().map_or("", |(_, s)| s.detail())
    }

    /// Observe intermediate tour and capture results while future frames are still allowed.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn finish(&mut self, window: &mut Window) -> Result<Option<(Size, Vec<u8>)>> {
        self.work.finish(window, &mut self.active)
    }

    /// Configure a deterministic observation fault around real GPU work.
    #[cfg(feature = "test-support")]
    pub fn set_probe(&mut self, probe: Probe) {
        self.work.probe = probe;
    }

    /// Count attempts still owned by the application without polling.
    #[cfg(feature = "test-support")]
    pub fn outstanding_attempts(&self) -> usize {
        self.work.outstanding()
    }

    /// Receipts still waiting for terminal observation, including setup.
    #[cfg(feature = "test-support")]
    pub fn outstanding_reports(&self) -> usize {
        self.work.reports()
    }

    /// Force a stale final extent after recording the offscreen prefix.
    /// False means a previous operation must complete before attempting this frame.
    #[cfg(feature = "test-support")]
    pub fn tick_stale_window(&mut self, window: &mut Window, seconds: f32) -> Result<bool> {
        self.stale_window = true;
        let time = self.controls.time;
        let step = self.update(window, seconds, false);
        let submitted = !std::mem::take(&mut self.stale_window);
        assert_eq!(step?, Update::Continue(Frame::Idle));
        assert_eq!(self.controls.time, time);
        Ok(submitted)
    }

    /// Process ordered input even while suspended or GPU-busy. A veto
    /// resumes at the next event. A close never advances the scene clock.
    pub fn update(&mut self, device: &mut Window, seconds: f32, capture: bool) -> Result<Update<Frame>> {
        if !seconds.is_finite() || seconds < 0. || (cfg!(target_arch = "wasm32") && capture) {
            return Err(NC_E_INVALID_ARG.into());
        }
        // Polling may pump resize events. Apply the buffered prefix with
        // the post-poll layout before requesting a decision.
        self.events.clear();
        let mut close = false;
        for _ in 0..256 {
            let (status, event) = self.input.poll(device)?;
            if let Some(event) = event {
                close = controls::requests_close(event);
                self.events.try_reserve(1).map_err(|_| neocogi_com_sdk::NC_E_OUT_OF_MEMORY)?;
                self.events.push(event);
            }
            if status == PollStatus::Close || close {
                close = true;
                break;
            }
            if status == PollStatus::Idle {
                break;
            }
        }
        if close && self.events.is_empty() {
            return Ok(Update::RequestClose);
        }
        let size = device.device().into_result()?.synchronize_size().into_result()?;
        if size.width < 0 || size.height < 0 {
            return Err(NC_E_INVALID_ARG.into());
        }
        let layout = Layout::new(Size {
            width: size.width.max(1),
            height: size.height.max(1),
        });
        for event in self.events.drain(..) {
            self.controls.handle(event, layout);
            if self.active.as_ref().is_some_and(|(g, _)| *g != self.controls.generation) {
                self.active = None;
            }
        }
        if close {
            return Ok(Update::RequestClose);
        }
        self.work.progress(device, &mut self.active)?;
        self.render(device, size, layout, seconds, capture).map(Update::Continue)
    }

    /// Submit at most one visible frame, tracking setup and readback separately.
    fn render(&mut self, device: &mut Window, size: Size, layout: Layout, seconds: f32, capture: bool) -> Result<Frame> {
        let generation = self.controls.generation;
        if size.width < 2 || size.height < 2 || self.work.blocked(generation, self.controls.scene == Scene::Picking) {
            return Ok(Frame::Idle);
        }
        let attempt = self.work.reserve(generation)?;
        let previous_time = self.controls.time;

        let result = (|| -> Result<Frame> {
            if self.active.is_none() {
                let exhibit = Exhibit::new(device, &self.surface, &self.caps, self.controls.scene, attempt)?;
                self.active = Some((generation, exhibit));
            }
            let (_, scene) = self.active.as_mut().ok_or(RENDER_E_STATE)?;
            if !scene.ready_to_prepare(device, &mut self.controls, attempt)? {
                return Ok(Frame::Idle);
            }
            if !self.controls.paused {
                self.controls.time += seconds.min(0.1);
            }
            self.invocation = self.invocation.checked_add(1).ok_or(NC_E_INVALID_ARG)?;
            let mut batch = device.device().into_result()?.create_batch().into_result()?;
            scene.prepare(device, &mut self.controls, layout.stage, self.invocation, &mut batch)?;
            self.overlay.prepare(
                &mut device.encoder().into_result()?,
                layout,
                &self.controls,
                self.backend,
                scene,
                self.caps.limits().into_result()?,
            )?;
            let stream = gpu::record(&mut device.device().into_result()?, self.surface.as_com_ref(), size, |device, view| {
                device.push_view(view.as_com_mut(), layout.stage).into_result()?;
                scene.draw(device, view, &self.controls)?;
                device.pop(view.as_com_mut()).into_result()?;
                self.overlay.draw(device, view)
            })?;
            #[cfg(feature = "test-support")]
            let size = if std::mem::take(&mut self.stale_window) {
                Size { width: size.width - 1, ..size }
            } else {
                size
            };
            let pass = GpuPassInfo::window(size, self.invocation, 1, [0.006, 0.009, 0.016, 1.]);
            let ordinal = device
                .device()
                .into_result()?
                .add_window_pass(batch.as_com_mut(), pass, stream.as_com_ref(), capture.then(|| gpu::rect(size)).into())
                .into_result()?;
            attempt.submit(
                Purpose::Present {
                    pass: ordinal,
                    capture: capture.then_some(size),
                },
                || Ok(device.device().into_result()?.submit_batch_result(batch.as_com_mut()).into_result()?),
            )?;

            scene.window_accepted(device)?;
            Ok(Frame::Presented)
        })();
        // An unfinished constructor that already issued setup must never be
        // replayed. A completed one stays resident after a rejected frame.
        let retryable = attempt.can_retry() && (self.active.is_some() || attempt.empty());
        self.work.discard_empty();
        match result {
            Ok(step) => Ok(step),
            Err(error) if retryable && matches!(error.status, RENDER_E_BUSY | RENDER_E_WINDOW_RETRY) => {
                self.controls.time = previous_time;
                if error.status == RENDER_E_BUSY {
                    device.device().into_result()?.maintain()?;
                }
                Ok(Frame::Idle)
            }
            Err(error) => Err(error),
        }
    }
}

impl Application for Gallery {
    type Output = Summary;

    fn on_close_requested(&mut self) -> CloseDecision {
        (self.close)()
    }

    fn drain(&mut self, window: &mut Window) -> Result<Poll<()>> {
        self.work.retire(window, &mut self.active)
    }

    fn shutdown(&mut self) -> Result<Summary> {
        Ok(Summary {
            scene: self.scene(),
            detail: self.detail().to_owned(),
            image: self.work.take_capture(),
        })
    }
}
