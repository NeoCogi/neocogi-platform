//! Application-owned triangle recording shared by the executable and native consumer regressions.
use neocogi_com_sdk::{ComResult, ComBox, ComArc, NcCopyFromBufferOffset, NcStatus, com_object};
use neocogi_platform_examples::sdk::render::abi::*;
use neocogi_platform_examples::sdk::render::platform::*;
use neocogi_platform_examples::sdk::render::app::{Application, QuitDecision, ApplicationRunner, Step, Update, HostBorrow, WindowInput};

/// Initial OS window request; actual drawable pixels may differ through scaling or later resize.
pub const INITIAL_SIZE: Size = Size { width: 320, height: 240 };

#[com_object(persist = false, interfaces(IRenderStream))]
/// Retains one sealed contribution until the synchronous renderer call finishes.
struct Stream {
    /// The application exclusively owns the immutable command block.
    block: ComBox<IRenderViewBlockAbi>,
}
impl IRenderStream for Stream {
    /// Return a reference to the stream's only sealed block at index zero.
    fn view(&self, _: u64, index: u32) -> ComResult<neocogi_com_sdk::ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        if index == 0 {
            ComResult::Ok(self.block.as_com_ref())
        } else {
            ComResult::Err(neocogi_com_sdk::NC_E_INVALID_ARG)
        }
    }
}

/// Keep rendering responsive even if a producer never becomes idle.
const POLL_BUDGET: usize = 256;

/// Print the accepted count for both normal completion and early user closure.
pub fn run(host: ComBox<IApplicationHostAbi>, frames: u32) -> Result<(), RenderError> {
    let actual = render_frames(host, frames)?;
    println!("Rendered {actual} platform frames.");
    Ok(())
}

/// Draws into the initial window using the same public COM path for linked and shared-library assembly.
/// The caller retains application bootstrap ownership; this function owns the surface and sealed work.
/// Query physical pixels before each recording, using that one value for both view bounds and submission.
/// Zero dimensions suspend the loop without counting a frame. Negative dimensions are invalid.
/// Close ends the run successfully with the number of accepted submissions.
pub fn render_frames(host: ComBox<IApplicationHostAbi>, frames: u32) -> Result<u32, RenderError> {
    let mut runner = ApplicationRunner::new(host, Triangle::new)?;
    loop {
        match runner.tick(|app, host| app.update(host, frames))? {
            Step::Closed(count) => return Ok(count),
            Step::Running | Step::Cancelled => {}
            Step::Idle | Step::Draining => std::thread::yield_now(),
        }
    }
}

/// Application resources are released before the runner's host.
struct Triangle {
    /// Input and presentation stay live until the application exits.
    window: ComBox<IPlatformWindowAbi>,
    /// Validated events have no effect on this example.
    input: WindowInput,
    /// Destination and pipeline belong to this run.
    surface: ComArc<IRenderSurfaceAbi>,
    /// Shared between all recordings.
    pipeline: ComBox<IGpuPipelineAbi>,
    /// Only accepted frames count toward completion.
    rendered: u32,
}

impl Application for Triangle {
    type Output = u32;

    fn on_quit_requested(&mut self) -> Result<QuitDecision, RenderError> {
        Ok(QuitDecision::Accept)
    }

    fn shutdown(&mut self, _: HostBorrow<'_>) -> Result<u32, RenderError> {
        Ok(self.rendered)
    }
}

impl Triangle {
    /// Create all fixed resources using the same device as subsequent updates.
    fn new(host: &mut IApplicationHostWrapper) -> Result<Self, RenderError> {
        use neocogi_platform_examples::sdk::render::source::{Bytes, PipelineDesc};
        let window = host.take_initial_window().into_result()?;
        let surface = window.surface().into_result()?;
        let mut device = host.device().into_result()?;
        let source = Bytes::source(neocogi_platform_examples::shaders::TRIANGLE.as_bytes().to_vec());
        let vertex = device.create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))?;
        let fragment = device.create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))?;
        let description = PipelineDesc::default().source()?;
        let pipeline = device
            .create_pipeline(surface.as_com_ref(), description.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
            .into_result()?;

        Ok(Self {
            window,
            input: WindowInput::new()?,
            surface,
            pipeline,
            rendered: 0,
        })
    }

    /// Stop polling as soon as a close is delivered, before querying size.
    fn update(&mut self, host: &mut IApplicationHostWrapper, frames: u32) -> Result<Update, RenderError> {
        if self.rendered == frames {
            return Ok(Update::Complete);
        }
        for _ in 0..POLL_BUDGET {
            let (status, _) = self.input.poll(&self.window)?;
            if status == PollStatus::Close {
                return Ok(Update::RequestQuit);
            }
            if status == PollStatus::Idle {
                break;
            }
        }
        let mut device = host.device().into_result()?;
        let size = device.synchronize_size(self.surface.as_com_ref()).into_result()?;
        if size.width < 0 || size.height < 0 {
            return Err(neocogi_com_sdk::NC_E_INVALID_ARG.into());
        }
        if size.width == 0 || size.height == 0 {
            // Suspension submits no native frame and receives no presentation pacing.
            std::thread::sleep(std::time::Duration::from_millis(16));
            return Ok(Update::Continue);
        }
        let mut frame = device.begin_frame().into_result()?;
        let recording = (|| -> Result<_, NcStatus> {
            let bounds = Rect {
                x: 0,
                y: 0,
                width: size.width,
                height: size.height,
            };
            let mut view = device
                .begin_view(frame.as_com_mut(), self.surface.as_com_ref(), RenderViewRoot { local: bounds, target: bounds })
                .into_result()?;
            device.bind_pipeline(view.as_com_mut(), self.pipeline.as_com_ref()).into_result()?;
            device.draw(view.as_com_mut(), 3, 1, 0).into_result()?;
            device.end_view(view.as_com_mut()).into_result()?;
            let stream: ComArc<IRenderStreamAbi> = ComArc::try_new(Stream {
                block: device.take_block(frame.as_com_mut()).into_result()?,
            })?;
            device.end_frame(frame.as_com_mut()).into_result()?;
            Ok(stream)
        })();
        let stream = recording.inspect_err(|_| {
            let _ = device.abort_frame(frame.as_com_mut());
        })?;
        match device.render_window(
            self.surface.as_com_ref(),
            RenderInfo {
                size,
                clear: 0xff181818,
                invocation: u64::from(self.rendered) + 1,
                block_count: 1,
            },
            stream.as_com_ref(),
        ) {
            Ok(()) => self.rendered += 1,
            Err(error) if error.status == RENDER_E_WINDOW_RETRY => std::thread::sleep(std::time::Duration::from_millis(16)),
            Err(error) => return Err(error),
        }
        Ok(if self.rendered == frames { Update::Complete } else { Update::Continue })
    }
}
