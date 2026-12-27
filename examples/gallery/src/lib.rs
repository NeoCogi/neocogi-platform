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

pub use controls::Scene;
use controls::{Controls, Layout};
use gpu::Group;
use scenes::Exhibit;
type Result<T> = std::result::Result<T, RenderError>;
type Device = IRenderDeviceWrapper;
/// Only the currently borrowed encoder is available to resource helpers.
type Encoder<'a> = neocogi_com_sdk::ComMut<'a, IRenderEncoderAbi>;
type Window = IPlatformWindowWrapper;
type View = ComBox<IRenderViewAbi>;
type Pipeline = ComBox<IGpuPipelineAbi>;
type Buffer = ComBox<IGpuBufferAbi>;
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

/// One independently observable presentation and optional screenshot.
struct Frame {
    /// The receipt keeps any result slots alive until the next poll.
    work: Work,
    /// Ignore responses to a previous scene after navigation or reset.
    generation: u64,
    /// Size of this particular readback, unaffected by a later resize.
    capture: Option<Size>,
}

/// Shared application. Drops commands and scene handles before its window.
pub struct Gallery {
    /// At most two outstanding frames leave a free streamed update slot.
    frames: VecDeque<Frame>,
    /// Lazily created scene and its reset identity.
    active: Option<(u64, Exhibit)>,
    /// Small UI renderer with a single shared draw.
    overlay: overlay::Overlay,
    /// Framebuffer resources for scene drawing and controls.
    group: Group,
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
        let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result()?;
        let group = Group::new(
            &mut device,
            surface,
            RenderGroupPermissions {
                initialize_depth: false,
                import_images: true,
                allow_queries: true,
                allow_feedback: true,
                allow_transfers: true,
                ..Default::default()
            },
        )?;
        let event = Rc::new(Cell::new(None));
        let sink = ComArc::try_new(controls::Input { event: event.clone() })?;
        let overlay = overlay::Overlay::new(&mut window.encoder().into_result()?, &group)?;
        Ok(Self {
            frames: VecDeque::new(),
            active: None,
            overlay,
            group,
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

    /// Consume only finished submissions. A receipt never blocks the next input poll.
    fn retire(&mut self) -> Result<()> {
        let device = &mut *self.window;
        while let Some(frame) = self.frames.front() {
            if frame.capture.is_some() || !gpu::ready(device, &frame.work)? {
                break;
            }
            if let Some((generation, scene)) = &mut self.active
                && *generation == frame.generation
            {
                scene.completed(device, &self.group, &frame.work)?;
            }
            self.frames.pop_front();
        }
        Ok(())
    }
    /// For a finite native tour, drain the queue and optionally return the
    /// last requested canonical RGBA image. Interactive hosts use tick only.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn finish(&mut self) -> Result<Option<(Size, Vec<u8>)>> {
        let mut image = None;
        let device = &mut *self.window;
        while let Some(frame) = self.frames.front() {
            let mut completion = device.completion().into_result()?;
            if completion.wait(frame.work.as_com_ref(), 5_000_000_000).into_result()? == GpuCompletion::Pending {
                return Err(RenderError::new(RENDER_E_BUSY, "Gallery presentation timed out"));
            }
            check_outcome(
                &completion.completion_result(frame.work.as_com_ref()).into_result()?,
                "finish gallery presentation",
            )?;
            if let Some(size) = frame.capture {
                image = Some((size, gpu::readback(device, &frame.work, rgba_bytes(size)?)?));
            }
            if let Some((generation, scene)) = &mut self.active
                && *generation == frame.generation
            {
                scene.completed(device, &self.group, &frame.work)?;
            }
            self.frames.pop_front();
        }
        Ok(image)
    }
    /// Attempt a real window rejection after offscreen rendering. False means
    /// the host must yield and try again because earlier work is still pending.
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
        self.retire()?;
        // Native input polling also pumps resize events. Defer hit testing
        // until the drawable reflects the whole bounded batch.
        let mut events = Vec::new();
        for _ in 0..256 {
            match self.window.poll(self.sink.as_com_ref()).into_result() {
                Ok(PollStatus::Idle) => break,
                Ok(PollStatus::Close) => return Ok(Step::Closed),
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
            if self.controls.closed {
                return Ok(Step::Closed);
            }
        }
        if size.width < 2 || size.height < 2 || self.frames.len() >= 2 || self.frames.iter().any(|f| f.capture.is_some()) {
            return Ok(Step::Idle);
        }
        let generation = self.controls.generation;
        if self.active.as_ref().is_none_or(|(g, _)| *g != generation) {
            self.active = None;
            let exhibit = Exhibit::new(device, &self.group, &self.caps, self.controls.scene)?;
            self.active = Some((generation, exhibit));
        }
        let (_, scene) = self.active.as_mut().ok_or(RENDER_E_STATE)?;
        // One accepted ID import and the last (possibly rejected) store
        // must leave a third slot available. Keep polling input while waiting.
        if matches!(scene, Exhibit::Picking(_)) && self.frames.iter().any(|frame| frame.generation == generation) {
            return Ok(Step::Idle);
        }
        if !scene.ready_to_prepare(device, &mut self.controls)? {
            return Ok(Step::Idle);
        }
        let previous_time = self.controls.time;
        if !self.controls.paused {
            self.controls.time += seconds.min(0.1);
        }
        self.invocation = self.invocation.checked_add(1).ok_or(NC_E_INVALID_ARG)?;
        // A candidate belongs to this attempt only. Every fallible step,
        // including overlay recording, shares the same discard path.
        let attempt = (|| -> Result<Work> {
            scene.prepare(device, &self.group, &mut self.controls, layout.stage, self.invocation)?;
            self.overlay.prepare(
                &mut device.encoder().into_result()?,
                layout,
                &self.controls,
                self.backend,
                scene.detail(),
                self.caps.limits().into_result()?,
            )?;
            let stream = self.group.record(&mut *device.device().into_result()?, size, |device, view| {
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
            Ok(device
                .device()
                .into_result()?
                .submit_window_result(pass, stream.as_com_ref(), capture.then(|| gpu::rect(size)).into())
                .into_result()?)
        })();
        let work = match attempt {
            Ok(work) => work,
            Err(error) => {
                scene.discard_candidate();
                return Err(error);
            }
        };
        if let Err(error) = check_outcome(&work, "present gallery") {
            scene.discard_candidate();
            if error.status == RENDER_E_WINDOW_RETRY {
                // Offscreen work consumed this invocation, but the animation
                // must resume at the time of the last accepted frame.
                self.controls.time = previous_time;
                return Ok(Step::Idle);
            }
            return Err(error);
        }
        scene.window_accepted();
        self.frames.push_back(Frame {
            work,
            generation,
            capture: capture.then_some(size),
        });
        Ok(Step::Presented)
    }
}
