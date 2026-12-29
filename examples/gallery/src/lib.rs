//! An interactive gallery built exclusively against the public rendering
//! and platform contracts. Both hosts drive the same state one frame at a time.
#![deny(missing_docs)]
use neocogi_com_sdk::{com_object, ComBox, ComArc, ComRef, ComOption, ComResult, NcCopyFromBufferOffset, NcStatus, NC_E_INVALID_ARG};
use neocogi_platform_contracts::render::{abi::*, platform::*};
use std::{cell::Cell, rc::Rc, collections::VecDeque};

mod controls;
mod gpu;
mod overlay;
mod scenes;
mod work;
#[cfg(feature = "test-support")]
pub use work::Probe;
use work::{GalleryWork, Attempt, Purpose};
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
type Buffer = ComBox<IGpuBufferAbi>;
/// A single initialized generation held through record time.
type Page = ComBox<IGpuBufferPageAbi>;
type Texture = ComBox<IGpuTextureAbi>;
type Sampler = ComBox<IGpuSamplerAbi>;
type Geometry = ComBox<IGpuGeometryAbi>;
type Work = ComBox<IGpuSubmissionAbi>;

/// The host should yield between attempts when rendering is suspended.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// A new frame was accepted.
    Presented,
    /// Window minimized, in-flight limit reached or swapchain recovering.
    Idle,
    /// Close or Escape from the input queue.
    Closed,
}
impl Step {
    /// Whether an animation host should release the application.
    pub fn closed(&self) -> bool {
        *self == Self::Closed
    }
}

/// Shared application. Drops commands and scene handles before its window.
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
    /// Platform callback and single-value mailbox.
    sink: ComArc<IInputSinkAbi>,
    /// Receives one value per synchronous poll.
    event: Rc<Cell<Option<UiInput>>>,
    /// Actual backend determined during host assembly.
    backend: &'static str,
    /// Immutable device capabilities for scene selection.
    caps: ComArc<IGpuCapabilitiesAbi>,
    /// Sequence numbers never depend on animation time or pause.
    invocation: u64,
    /// Test-only request consumed after recording, before the window submission.
    #[cfg(feature = "test-support")]
    stale_window: bool,
    /// The window and device created by this exact platform.
    window: ComBox<IPlatformWindowAbi>,
}
impl Gallery {
    /// Initial request. Every subsequent frame uses the actual drawable extent.
    pub const SIZE: Size = Size { width: 1280, height: 800 };

    /// Open the controls once. Individual demonstrations allocate on selection.
    pub fn new(mut window: ComBox<IPlatformWindowAbi>, backend: &'static str, scene: Scene) -> Result<Self> {
        let mut device = window.device().into_result()?;
        let caps = device.capabilities().into_result()?;
        if caps.feature(GpuFeature::RenderBatch).into_result()? == GpuSupport::Unsupported {
            return Err(RenderError::new(RENDER_E_UNSUPPORTED, "Gallery requires ordered render batches"));
        }
        let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result()?;
        let event = Rc::new(Cell::new(None));
        let sink = ComArc::try_new(controls::Input { event: event.clone() })?;
        let overlay = overlay::Overlay::new(&mut window.encoder().into_result()?, &surface)?;
        Ok(Self {
            work: GalleryWork::default(),
            active: None,
            overlay,
            surface,
            controls: Controls::new(scene),
            sink,
            event,
            backend,
            caps,
            invocation: 0,
            #[cfg(feature = "test-support")]
            stale_window: false,
            window,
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

    /// Drain every accepted native operation, including setup-only attempts.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn finish(&mut self) -> Result<Option<(Size, Vec<u8>)>> {
        self.work.finish(&mut self.window, &mut self.active)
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
    pub fn tick_stale_window(&mut self, seconds: f32) -> Result<bool> {
        self.stale_window = true;
        let time = self.controls.time;
        let step = self.tick(seconds, false);
        let submitted = !std::mem::take(&mut self.stale_window);
        assert_eq!(step?, Step::Idle);
        assert_eq!(self.controls.time, time);
        Ok(submitted)
    }

    /// Accept a bounded input batch, animate and submit at most one frame.
    /// A requested native capture is drained by finish before rendering again.
    pub fn tick(&mut self, seconds: f32, capture: bool) -> Result<Step> {
        if !seconds.is_finite() || seconds < 0. || (cfg!(target_arch = "wasm32") && capture) {
            return Err(NC_E_INVALID_ARG.into());
        }
        self.work.progress(&mut self.window, &mut self.active)?;
        if self.controls.closed {
            return Ok(self.close_step());
        }
        match self.try_tick(seconds, capture) {
            Ok(step) => Ok(step),
            Err(error) => {
                let first = self.work.fail(error);
                // A native host can drain immediately. In the browser keep
                // scheduling ticks until the accepted prefix has retired.
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let _ = self.work.finish(&mut self.window, &mut self.active);
                    Err(first)
                }
                #[cfg(target_arch = "wasm32")]
                {
                    if self.work.empty() { Err(first) } else { Ok(Step::Idle) }
                }
            }
        }
    }
    /// Yield on close until the final reports have been consumed.
    fn close_step(&mut self) -> Step {
        self.controls.closed = true;
        if self.work.empty() { Step::Closed } else { Step::Idle }
    }
    /// Poll even if the in-flight limit prevents recording this tick.
    fn try_tick(&mut self, seconds: f32, capture: bool) -> Result<Step> {
        // Native input polling also pumps resize events. Defer hit testing
        // until the drawable reflects the whole bounded batch.
        let mut events = Vec::new();
        for _ in 0..256 {
            match self.window.poll(self.sink.as_com_ref()).into_result() {
                Ok(PollStatus::Idle) => break,
                Ok(PollStatus::Close) => return Ok(self.close_step()),
                Ok(PollStatus::Event) | Err(PLATFORM_E_INPUT_LIMIT) => {
                    if let Some(event) = self.event.take() {
                        events.push(event);
                    }
                }
                Ok(_) => return Err(NC_E_INVALID_ARG.into()),
                Err(e) => return Err(e.into()),
            }
        }
        let device = &mut *self.window;
        let size = device.device().into_result()?.synchronize_size().into_result()?;
        if size.width < 0 || size.height < 0 {
            return Err(NC_E_INVALID_ARG.into());
        }
        let layout = Layout::new(Size {
            width: size.width.max(1),
            height: size.height.max(1),
        });
        for event in events {
            self.controls.handle(event, layout);
            if self.active.as_ref().is_some_and(|(g, _)| *g != self.controls.generation) {
                self.active = None;
            }
            if self.controls.closed {
                return Ok(self.close_step());
            }
        }
        let generation = self.controls.generation;
        if size.width < 2 || size.height < 2 || self.work.blocked(generation, self.controls.scene == Scene::Picking) {
            return Ok(Step::Idle);
        }
        let attempt = self.work.reserve(generation)?;
        let previous_time = self.controls.time;

        let result = (|| -> Result<Step> {
            if self.active.is_none() {
                let exhibit = Exhibit::new(device, &self.surface, &self.caps, self.controls.scene, attempt)?;
                self.active = Some((generation, exhibit));
            }
            let (_, scene) = self.active.as_mut().ok_or(RENDER_E_STATE)?;
            if !scene.ready_to_prepare(device, &mut self.controls, attempt)? {
                return Ok(Step::Idle);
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
                scene.detail(),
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
            Ok(Step::Presented)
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
                Ok(Step::Idle)
            }
            Err(error) => Err(error),
        }
    }
}
