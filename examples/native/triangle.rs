//! Application-owned triangle recording shared by the executable and native consumer regressions.
use neocogi_com_sdk::{ComResult, ComBox, ComArc, NcCopyFromBufferOffset, NcStatus, com_object};
use neocogi_platform_examples::sdk::render::abi::*;
use neocogi_platform_examples::sdk::render::platform::IPlatformWindowAbi;

/// Initial OS window request; actual drawable pixels may differ through scaling or later resize.
pub const INITIAL_SIZE: Size = Size { width: 320, height: 240 };

#[com_object(persist = false, interfaces(IRenderStream))]
/// Retains one sealed contribution until the synchronous renderer call finishes.
struct Stream {
    /// The application exclusively owns the immutable command block.
    block: ComBox<IRenderViewBlockAbi>,
}
impl IRenderStream for Stream {
    /// Lends the sealed block only for its valid contribution index.
    fn view(&self, _: u64, index: u32) -> ComResult<neocogi_com_sdk::ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        if index == 0 {
            ComResult::Ok(self.block.as_com_ref())
        } else {
            ComResult::Err(neocogi_com_sdk::NC_E_INVALID_ARG)
        }
    }
}

/// Draws into an existing window using the same public COM path for linked and shared-library assembly.
/// The caller retains application bootstrap ownership; this function owns the resource group and sealed work.
/// Query physical pixels before each recording, using that one value for both view bounds and submission.
/// Zero dimensions suspend without consuming a requested frame; negative dimensions reject as invalid metadata.
pub fn render_frames(window: ComArc<IPlatformWindowAbi>, frames: u32) -> Result<(), RenderError> {
    use neocogi_platform_examples::sdk::render::source::{Bytes, PipelineDesc};
    let renderer: ComArc<IRendererAbi> = window.query()?;
    let groups: ComArc<IRenderResourceGroupFactoryAbi> = window.query()?;
    // Select the existing window framebuffer. This creates no second frame or attachment; the
    // window renderer below still owns acquisition, the whole-frame clear and presentation.
    let surface = window
        .query::<IRenderSurfaceFactoryAbi>()?
        .create_surface(RenderSurfaceDesc::Framebuffer)
        .into_result()?;
    let domain = groups
        .create_group(RenderGroupLimits::default(), surface.as_com_ref(), RenderGroupPermissions::default())
        .into_result()?;
    let resources = domain.resources().into_result()?;
    let host = window.graphics_host().into_result()?;
    let broker = host.recording_broker().into_result()?;
    let source = Bytes::source(neocogi_platform_examples::shaders::TRIANGLE.as_bytes().to_vec());
    let vertex = resources.create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))?;
    let fragment = resources.create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))?;
    let description = PipelineDesc::default().source()?;
    let pipeline = resources
        .create_pipeline(description.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
        .into_result()?;
    let mut rendered = 0;
    while rendered < frames {
        let size = window.size().into_result()?;
        if size.width < 0 || size.height < 0 {
            return Err(neocogi_com_sdk::NC_E_INVALID_ARG.into());
        }
        if size.width == 0 || size.height == 0 {
            // Suspension submits no native frame and receives no presentation pacing.
            std::thread::sleep(std::time::Duration::from_millis(16));
            continue;
        }
        let mut frame = broker.begin_frame().into_result()?;
        let bounds = Rect {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
        };
        let mut session = frame
            .begin_view(RenderViewRoot { local: bounds, target: bounds }, resources.as_com_ref())
            .into_result()?;
        let mut view = session.view().into_result()?;
        view.bind_pipeline(pipeline.as_com_ref()).into_result()?;
        view.draw(3, 1, 0).into_result()?;
        view.finish().into_result()?;
        let stream: ComArc<IRenderStreamAbi> = ComArc::try_new(Stream {
            block: session.take_block().into_result()?,
        })?;
        frame.finish().into_result()?;
        match renderer.render(
            RenderInfo {
                size,
                clear: 0xff181818,
                invocation: u64::from(rendered) + 1,
                block_count: 1,
            },
            stream.as_com_ref(),
        ) {
            Ok(()) => rendered += 1,
            Err(error) if error.status == RENDER_E_WINDOW_RETRY => std::thread::sleep(std::time::Duration::from_millis(16)),
            Err(error) => return Err(error),
        }
    }
    Ok(())
}
