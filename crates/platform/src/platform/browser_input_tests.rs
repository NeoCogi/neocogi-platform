//! Browser-executed DOM regressions exported from the wasm library test artifact.
//!
//! The final neocogi-browser-tests cdylib owns the public JavaScript export and
//! single host. `cargo xtask test-browser` builds it, generates matching bindings,
//! serves the checked-in page and requires actual browser PASS.

use super::*;
use crate::platform::{PlatformObject, identity, testing};
use neocogi_com_sdk::{ComResult, ComArc, NC_E_INVALID_ARG, com_object};
use neocogi_platform::render::abi::*;
use std::cell::Cell;
use wasm_bindgen::prelude::*;

use neocogi_platform::gpu::testing::{derivatives, sampled};

#[path = "browser_feedback_tests.rs"]
mod feedback_tests;
#[path = "browser_geometry_tests.rs"]
mod geometry_tests;

#[com_object(persist = false, interfaces(IRenderStream))]
/// Browser-owned sealed contributions exercise the same generated COM path as native applications.
struct SurfaceBlocks {
    /// Exclusive owners remain alive through each synchronous image/window submission.
    blocks: Vec<neocogi_com_sdk::ComBox<IRenderViewBlockAbi>>,
}
impl IRenderStream for SurfaceBlocks {
    /// Borrows a sealed contribution without transferring its owner to the renderer.
    fn view(&self, _: u64, index: u32) -> ComResult<neocogi_com_sdk::ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        self.blocks
            .get(index as usize)
            .map(neocogi_com_sdk::ComBox::as_com_ref)
            .ok_or(NC_E_INVALID_ARG)
            .into()
    }
}

/// Records a regional color clear with depth disabled; no automatic depth command may be required.
fn surface_clear_block(host: &mut IRenderDeviceWrapper, surface: &neocogi_com_sdk::ComArc<IRenderSurfaceAbi>) -> neocogi_com_sdk::ComBox<IRenderViewBlockAbi> {
    let bounds = Rect { x: 0, y: 0, width: 4, height: 4 };
    let mut frame = host.begin_frame().into_result().unwrap();
    let resources = surface.clone();
    let mut view = host
        .begin_view(frame.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: bounds, target: bounds })
        .into_result()
        .unwrap();
    host.clear_color(view.as_com_mut(), 0xff0000ff).into_result().unwrap();
    host.end_view(view.as_com_mut()).into_result().unwrap();
    let block = host.take_block(frame.as_com_mut()).into_result().unwrap();
    host.end_frame(frame.as_com_mut()).into_result().unwrap();
    block
}

/// Wraps one regional clear block for a normal synchronous submission.
fn surface_clear(host: &mut IRenderDeviceWrapper, surface: &neocogi_com_sdk::ComArc<IRenderSurfaceAbi>) -> ComArc<IRenderStreamAbi> {
    ComArc::new(SurfaceBlocks {
        blocks: vec![surface_clear_block(host, surface)],
    })
}

/// The default bindings and external objects are both absent from glow's
/// object table. Check them after issue and again after async resolution.
async fn browser_pixel_readback() {
    use web_sys::WebGl2RenderingContext as Gl;
    let size = Size { width: 8, height: 8 };
    let mut object = PlatformObject::new().window("WebGL pixel readback", size).unwrap();
    let device = &mut object.device;
    let gl = object.parts.window.get_context("webgl2").unwrap().unwrap().dyn_into::<Gl>().unwrap();
    let image = device.create_surface(RenderSurfaceDesc::Image(size)).into_result().unwrap();
    let stream: ComArc<IRenderStreamAbi> = ComArc::new(SurfaceBlocks { blocks: Vec::new() });
    device
        .render_image(
            image.as_com_ref(),
            RenderInfo {
                size,
                clear: 0xff0000ff,
                invocation: 1,
                block_count: 0,
            },
            stream.as_com_ref(),
        )
        .unwrap();
    // Exercise a standalone fence through the browser's single-threaded
    // path. It orders the later readbacks without any blocking CPU wait.
    let fence = {
        let mut queue = device.query_mut::<IRenderCompletionAbi>().unwrap();
        let fence = queue.fence_result().into_result().unwrap();
        assert_eq!(fence.status().into_result(), Ok(neocogi_com_sdk::NC_OK.code()));
        let work = fence.as_com_ref();
        queue.wait_gpu(work).into_result().unwrap();
        assert_eq!(queue.wait(work, 1).into_result(), Err(RENDER_E_UNSUPPORTED));
        assert!(matches!(
            queue.wait(work, 0).into_result(),
            Ok(GpuCompletion::Pending | GpuCompletion::Complete)
        ));
        drop(queue.fence_result().into_result().unwrap());
        fence
    };
    for foreign in [false, true] {
        let buffer = foreign.then(|| gl.create_buffer().unwrap());
        let framebuffer = foreign.then(|| gl.create_framebuffer().unwrap());
        gl.bind_buffer(Gl::PIXEL_PACK_BUFFER, buffer.as_ref());
        gl.bind_framebuffer(Gl::READ_FRAMEBUFFER, framebuffer.as_ref());
        let check = || {
            assert_eq!(
                gl.get_parameter(Gl::PIXEL_PACK_BUFFER_BINDING).unwrap(),
                buffer.clone().map(JsValue::from).unwrap_or(JsValue::NULL)
            );
            assert_eq!(
                gl.get_parameter(Gl::READ_FRAMEBUFFER_BINDING).unwrap(),
                framebuffer.clone().map(JsValue::from).unwrap_or(JsValue::NULL)
            );
            assert_eq!(gl.get_error(), Gl::NO_ERROR);
        };
        let receipt = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .read_pixels_result(
                image.as_com_ref(),
                GpuAttachmentPoint::Color(0),
                Rect { x: 1, y: 2, width: 1, height: 1 },
                GpuImageLayout::tightly_packed(4, 1).unwrap(),
            )
            .into_result()
            .unwrap();
        assert_eq!(receipt.status().into_result(), Ok(neocogi_com_sdk::NC_OK.code()));
        check();
        let mut completion = device.query_mut::<IRenderCompletionAbi>().unwrap();
        for attempt in 0..200 {
            match completion.poll(receipt.as_com_ref()).into_result().unwrap() {
                GpuCompletion::Complete => break,
                GpuCompletion::Pending if attempt < 199 => {
                    wasm_bindgen_futures::JsFuture::from(next_test_task()).await.unwrap();
                }
                status => panic!("WebGL pixel readback did not complete: {status:?}"),
            }
        }
        assert_eq!(completion.poll(fence.as_com_ref()).into_result(), Ok(GpuCompletion::Complete));
        let result = completion.completion_result(fence.as_com_ref()).into_result().unwrap();
        assert_eq!(result.status().into_result(), Ok(neocogi_com_sdk::NC_OK.code()));
        let mut out = neocogi_com_sdk::NcOutputBuffer::new();
        completion.readback(receipt.as_com_ref(), out.output(0, 4)).into_result().unwrap();
        assert_eq!(out.as_slice(), &[255, 0, 0, 255]);
        check();
        gl.delete_framebuffer(framebuffer.as_ref());
        gl.delete_buffer(buffer.as_ref());
    }
}

/// Actual WebGL COM submission distinguishes framebuffer views from exact image targets.
/// Pixel readback verifies that a view's regional clear preserves the rest of the parent frame.
async fn browser_surface_targets() {
    use glow::HasContext;
    let size = Size { width: 8, height: 8 };
    let platform = PlatformObject::new();
    let mut object = platform.window("browser target contract", size).unwrap();
    let device = &mut object.device;
    object.parts.window.style().set_css_text("width:8px;height:8px");
    // SAFETY: this fixture called the built-in constructor in this binary.
    let probe = unsafe { testing::NativeProbe::observe(device) };
    let gl = probe.local(device.as_com_mut()).unwrap().physical().dispatch().clone();
    let window = object.parts.extent.clone();
    let presentation_surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let drawable = device.synchronize_size(presentation_surface.as_com_ref()).into_result().unwrap();
    assert!(window.query::<IRenderDeviceAbi>().is_err());
    let framebuffer = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    assert_eq!(device.surface_size(framebuffer.as_com_ref(),).into_result().unwrap(), drawable);
    assert!(framebuffer.query::<IRenderDeviceAbi>().is_err());

    let image = device.create_surface(RenderSurfaceDesc::Image(size)).into_result().unwrap();

    let image_stream = surface_clear(device, &image);
    let info = RenderInfo {
        size,
        clear: 0xff00ff00,
        invocation: 1,
        block_count: 1,
    };
    device
        .render_image(image.as_com_ref(), info, image_stream.as_com_ref())
        .map_err(|error| error.status)
        .unwrap();
    let old = device.completed_image(image.as_com_ref()).into_result().unwrap();
    let other = device.create_surface(RenderSurfaceDesc::Image(size)).into_result().unwrap();
    assert_eq!(
        device
            .render_image(other.as_com_ref(), info, image_stream.as_com_ref())
            .map_err(|error| error.status),
        Err(RENDER_E_OWNER)
    );
    assert!(matches!(
        device.completed_image(other.as_com_ref(),),
        ComResult::Err(neocogi_com_sdk::NC_E_NOT_FOUND)
    ));
    assert_eq!(
        device
            .render_window(presentation_surface.as_com_ref(), RenderInfo { size: drawable, ..info }, image_stream.as_com_ref())
            .map_err(|error| error.status),
        Err(RENDER_E_OWNER)
    );
    let clear = surface_clear(device, &framebuffer);
    device
        .render_window(presentation_surface.as_com_ref(), RenderInfo { size: drawable, ..info }, clear.as_com_ref())
        .map_err(|error| error.status)
        .unwrap();
    let mut inside = [0u8; 4];
    let mut outside = [0u8; 4];
    // SAFETY: The live window retains this WebGL context and framebuffer; both outputs are initialized
    // RGBA storage, and coordinates are within the size just accepted by the production renderer.
    unsafe {
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
        gl.read_pixels(
            1,
            drawable.height - 2,
            1,
            1,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut inside)),
        );
        gl.read_pixels(
            drawable.width - 1,
            0,
            1,
            1,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut outside)),
        );
        assert_eq!(gl.get_error(), glow::NO_ERROR);
    }
    assert_eq!(inside, [255, 0, 0, 255]);
    assert_eq!(outside, [0, 255, 0, 255]);
    let empty: ComArc<IRenderStreamAbi> = ComArc::new(SurfaceBlocks { blocks: vec![] });
    // Both earlier submissions are still pending in this browser task.
    // Saturation cannot publish a new image or wait on the browser thread.
    let next = RenderInfo { block_count: 0, clear: 0xff00ffff, ..info };
    assert_eq!(device.render_image(image.as_com_ref(), next, empty.as_com_ref()).unwrap_err().status, RENDER_E_BUSY);
    assert_eq!(identity(&old), identity(&device.completed_image(image.as_com_ref()).into_result().unwrap()));
    let busy = device.submit_window_result(presentation_surface.as_com_ref(), GpuPassInfo::window(drawable, 3, 0, [0.; 4]), empty.as_com_ref(), neocogi_com_sdk::ComOption::None).into_result().unwrap();
    assert_eq!(busy.status().into_result(), Ok(RENDER_E_BUSY.code()));
    assert_eq!(busy.accepted().into_result(), Ok(false));
    submit_when_ready(|| device.render_image(image.as_com_ref(), next, empty.as_com_ref())).await;
    assert_ne!(identity(&old), identity(&device.completed_image(image.as_com_ref(),).into_result().unwrap()));
    let imported = device.import_texture(old.as_com_ref()).unwrap();
    device.prepare_texture(imported.as_com_ref()).unwrap();
}

/// The Chromium software adapter clamps a tall drawing buffer below its
/// requested attributes. Check admission and input against that actual allocation.
fn clamped_drawing_buffer_uses_physical_coordinates() {
    use glow::HasContext;
    let mut object = PlatformObject::new().window("clamped drawing buffer", Size { width: 64, height: 64 }).unwrap();
    let device = &mut object.device;
    let canvas = object.parts.window.clone();
    let text = object.parts.input.text.clone();
    // SAFETY: this fixture called the built-in constructor in this binary.
    let probe = unsafe { testing::NativeProbe::observe(device) };
    let core = probe.local(device.as_com_mut()).unwrap().physical().clone();
    let gl = core.dispatch();
    let mut limits = [0; 2];
    // SAFETY: This test reads the viewport limits of the live owning context.
    unsafe { gl.get_parameter_i32_slice(glow::MAX_VIEWPORT_DIMS, &mut limits) };
    let content_height = limits[1] + 8;
    canvas
        .style()
        .set_css_text(&format!("width:64px;height:{content_height}px;border:3px solid black;padding:9px"));

    let actual = core.drawable_size().unwrap();
    let presentation_surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let size = device.synchronize_size(presentation_surface.as_com_ref()).into_result().unwrap();
    assert_eq!(size, core.drawable_size().unwrap());
    assert_ne!(size, actual);
    let requested = Size {
        width: canvas.width() as i32,
        height: canvas.height() as i32,
    };
    assert!(requested.height > size.height);
    let fb = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    assert_eq!(device.surface_size(fb.as_com_ref()).into_result().unwrap(), size);

    let stream: ComArc<IRenderStreamAbi> = ComArc::new(SurfaceBlocks { blocks: Vec::new() });
    let info = RenderInfo {
        size,
        clear: 0xffff0000,
        invocation: 1,
        block_count: 0,
    };
    assert_eq!(
        device
            .render_window(presentation_surface.as_com_ref(), RenderInfo { size: requested, ..info }, stream.as_com_ref())
            .unwrap_err()
            .status,
        RENDER_E_WINDOW_RETRY
    );
    device.render_window(presentation_surface.as_com_ref(), info, stream.as_com_ref()).unwrap();
    let mut top = [0; 4];
    // SAFETY: The renderer just cleared this live drawing buffer. The actual
    // top row is inside its reported extent and fits this one-pixel output.
    unsafe {
        gl.read_pixels(
            0,
            size.height - 1,
            1,
            1,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut top)),
        );
        assert_eq!(gl.get_error(), glow::NO_ERROR);
    }
    assert_eq!(top, [0, 0, 255, 255]);

    let observations = Rc::new(RefCell::new(Vec::new()));
    let sink = ComArc::<IInputSinkAbi>::new(ShortcutSink { received: observations.clone() });
    let mut host = object.publish().unwrap();
    let peer = host.take_initial_window().into_result().unwrap();
    while peer.poll(sink.as_com_ref()).into_result().unwrap() == PollStatus::Event {}
    observations.borrow_mut().clear();
    let bounds = canvas.get_bounding_client_rect();
    let pointer_y = (bounds.top() + bounds.height() * 0.75).round();
    let content_top = bounds.top() + 12.0;
    let scale = f64::from(size.height) / f64::from(content_height);
    exercise(canvas.unchecked_ref(), "scaled-drawable");
    while peer.poll(sink.as_com_ref()).into_result().unwrap() == PollStatus::Event {}
    assert!(matches!(observations.borrow().as_slice(), [
        (UiInput::Pointer(Point { y, .. }), _), (UiInput::Scroll(Point { x: 0, y: scroll }), _),
    ] if *y == ((pointer_y - content_top) * scale).round() as i32 && *scroll == size.height));

    canvas.focus().unwrap();
    let height = size.height / 2;
    peer.text_input(TextInputArea::Area(Rect { x: 0, y: 0, width: 1, height }))
        .into_result()
        .unwrap();
    let applied = text.style().get_property_value("height").unwrap();
    let applied = applied.trim_end_matches("px").parse::<f64>().unwrap();
    assert!((applied - f64::from(height) / scale).abs() < 0.02);
    let top = text.style().get_property_value("top").unwrap();
    assert!((top.trim_end_matches("px").parse::<f64>().unwrap() - content_top).abs() < 0.02);
}

#[com_object(persist = false, interfaces(IRenderStream))]
/// Real stream callback that loses its own drawable after renderer state is detached.
struct LosingStream {
    /// Context created for the same window whose submission is invoking this callback.
    context: web_sys::WebGl2RenderingContext,
    /// One sealed contribution, returned after the loss to reach final admission.
    block: neocogi_com_sdk::ComBox<IRenderViewBlockAbi>,
}

impl IRenderStream for LosingStream {
    /// Lose the live context while still supplying the authenticated contribution.
    fn view(&self, _: u64, index: u32) -> ComResult<neocogi_com_sdk::ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        assert_eq!(index, 0);
        lose_test_context(&self.context);
        assert!(self.context.is_context_lost());
        ComResult::Ok(self.block.as_com_ref())
    }
}

/// Context loss reaches both final admission and preflight as an owned renderer error.
fn drawable_loss_keeps_render_diagnostics() {
    let mut object = PlatformObject::new().window("lost drawing buffer", Size { width: 8, height: 8 }).unwrap();
    let device = &mut object.device;
    object.parts.window.style().set_css_text("width:8px;height:8px");
    let context = object
        .parts
        .window
        .get_context("webgl2")
        .unwrap()
        .unwrap()
        .dyn_into::<web_sys::WebGl2RenderingContext>()
        .unwrap();
    let window = object.parts.extent.clone();
    let presentation_surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let size = device.synchronize_size(presentation_surface.as_com_ref()).into_result().unwrap();
    let framebuffer = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();

    let block = surface_clear_block(device, &framebuffer);
    let stream: ComArc<IRenderStreamAbi> = ComArc::new(LosingStream { context, block });
    let info = RenderInfo {
        size,
        invocation: 1,
        clear: 0,
        block_count: 1,
    };
    let post_callback = device.render_window(presentation_surface.as_com_ref(), info, stream.as_com_ref()).unwrap_err();
    assert_eq!(window.size(), ComResult::Err(RENDER_E_BACKEND));
    assert_eq!(device.surface_size(framebuffer.as_com_ref(),), ComResult::Err(RENDER_E_BACKEND));
    let preflight = device.render_window(presentation_surface.as_com_ref(), RenderInfo { invocation: 2, ..info }, stream.as_com_ref()).unwrap_err();
    assert_eq!(post_callback.status, RENDER_E_BACKEND);
    assert_eq!(preflight.status, RENDER_E_BACKEND);
    assert!(post_callback.message.contains("WebGL context was lost; recreate the driver and its resources"));
    assert_eq!(post_callback.message, preflight.message);
}

/// A native restoration between SDK calls ends the old COM driver's authority.
async fn restoration_requires_a_fresh_driver() {
    let mut object = PlatformObject::new().window("WebGL generation", Size { width: 8, height: 8 }).unwrap();
    let device = &mut object.device;
    let canvas = object.parts.window.clone();
    canvas.style().set_css_text("width:8px;height:8px");
    let window = object.parts.extent.clone();
    let framebuffer = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let original = device.driver_identity().into_result().unwrap();
    let stream: ComArc<IRenderStreamAbi> = ComArc::new(SurfaceBlocks { blocks: Vec::new() });
    let presentation_surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let info = RenderInfo {
        invocation: 1,
        size: device.synchronize_size(presentation_surface.as_com_ref()).into_result().unwrap(),
        clear: 0xff123456,
        block_count: 0,
    };
    // Restore before the first submission. No Platform method can observe the intermediate loss.
    wasm_bindgen_futures::JsFuture::from(restore_test_context(&canvas, false)).await.unwrap();
    let attributes = (canvas.width(), canvas.height());
    canvas.style().set_css_text("width:11px;height:13px");
    let failure = device.render_window(presentation_surface.as_com_ref(), RenderInfo { invocation: 2, ..info }, stream.as_com_ref()).unwrap_err();
    assert_eq!(failure.status, RENDER_E_BACKEND);
    assert!(failure.message.contains("WebGL context was lost"));
    assert_eq!((canvas.width(), canvas.height()), attributes, "the stale renderer must not reset the canvas");
    assert_eq!(window.size(), ComResult::Err(RENDER_E_BACKEND));
    assert_eq!(device.surface_size(framebuffer.as_com_ref(),), ComResult::Err(RENDER_E_BACKEND));
    assert_eq!(identity(&original), identity(&device.driver_identity().into_result().unwrap()));
    assert_eq!((canvas.width(), canvas.height()), attributes, "the stale window must not resize the canvas");

    let busy = crate::platform::window::attach_canvas(&PlatformObject::new(), &canvas)
        .unwrap()
        .take_device()
        .into_result()
        .err();
    assert_eq!(busy, Some(PLATFORM_E_BUSY));
    drop(object);
    assert!(!canvas.is_connected());
    assert_eq!(window.size().into_result().err(), Some(neocogi_com_sdk::NC_E_DROPPED));
    // Losing execution and unmounting the canvas cannot detach an escaped
    // surface from its original context. Reuse follows its final release.
    let mut blocked = crate::platform::window::attach_canvas(&PlatformObject::new(), &canvas).unwrap();
    assert_eq!(blocked.take_device().into_result().err(), Some(PLATFORM_E_BUSY));
    drop((framebuffer, presentation_surface));
    web_sys::window().unwrap().document().unwrap().body().unwrap().append_child(&canvas).unwrap();
    let mut replacement = crate::platform::window::attach_canvas(&PlatformObject::new(), &canvas)
        .unwrap()
        .take_device()
        .into_result()
        .unwrap();
    assert_ne!(identity(&original), identity(&replacement.driver_identity().into_result().unwrap()));
    let presentation_surface = replacement.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let size = replacement.synchronize_size(presentation_surface.as_com_ref()).into_result().unwrap();
    replacement.render_window(presentation_surface.as_com_ref(), RenderInfo { size, ..info }, stream.as_com_ref()).unwrap();
    drop(replacement);
    canvas.remove();
}

/// Explicit finish preserves a primary error while latching loss during a real sync observation.
async fn explicit_finish_latches_webgl_loss() {
    use crate::gpu::backends::glow::{Core, GLRenderer};
    use crate::render::{
        FrameInfo, RendererBackend, RendererFrame,
        prelude::{Dimensioni, color},
    };

    let document = web_sys::window().unwrap().document().unwrap();
    let canvas = document.create_element("canvas").unwrap().dyn_into::<HtmlCanvasElement>().unwrap();
    canvas.set_width(8);
    canvas.set_height(8);
    let native = canvas
        .get_context("webgl2")
        .unwrap()
        .unwrap()
        .dyn_into::<web_sys::WebGl2RenderingContext>()
        .unwrap();
    let original = Core::from_canvas(canvas.clone(), native.clone()).unwrap();
    let mut renderer = GLRenderer::new(original.clone(), 8, 8).unwrap();
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::glow::Backend>::new(original.clone()).unwrap();
    let surface = gpu.framebuffer().unwrap();
    let case = derivatives::cases().into_iter().next().unwrap();
    let owner = derivatives::block(&mut gpu, &surface, &case.source);
    let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    let size = Size { width: 8, height: 8 };
    let info = FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 0, 0, 255)).unwrap();
    let output = renderer.create_render_texture(size).unwrap();
    watch_frame_dispatch(&native);
    let mut frame = renderer.texture_frame(info, output).unwrap();
    let primary = frame.draw_block(&snapshot).unwrap_err();
    assert_eq!(primary.status(), RENDER_E_OWNER);
    assert_eq!(frame.finish().err(), Some(primary));
    assert_eq!(frame_dispatch(&native, false), 0, "a wrong target cannot clear, draw or fence");

    // Enter the private post-admission path, then fail after the valid clear.
    let output = renderer.create_render_texture(size).unwrap();
    let mut issued = renderer.begin_output(info, output).unwrap();
    issued.inject_primary_error();
    let restored = restore_test_context(&canvas, true);
    assert_eq!(issued.finish().err().unwrap().to_string(), "earlier draw error");
    assert!(native.is_context_lost(), "explicit finish must have reached the sync wait");
    assert_eq!(frame_dispatch(&native, true), 1, "expected one real client wait");
    let dispatches = frame_dispatch(&native, false);
    assert!(dispatches >= 3, "expected clear, fence and wait");
    assert!(renderer.maintain().is_err());
    assert_eq!(frame_dispatch(&native, false), dispatches, "no dispatch after terminal loss");
    wasm_bindgen_futures::JsFuture::from(restored).await.unwrap();
    let loss = original.current().unwrap_err();
    assert!(
        loss.contains("0x9242"),
        "finish must preserve the native loss diagnostic before the event: {loss}"
    );

    assert!(Core::from_canvas(canvas.clone(), native.clone()).is_err());
    let old = std::rc::Rc::downgrade(&original);
    drop((owner, surface, gpu, renderer, original));
    assert!(old.upgrade().is_some());
    assert!(Core::from_canvas(canvas.clone(), native.clone()).is_err());
    drop(snapshot);
    unwatch_frame_dispatch(&native);
    assert!(old.upgrade().is_none());
    let replacement = Core::from_canvas(canvas, native).unwrap();
    let mut renderer = GLRenderer::new(replacement, 8, 8).unwrap();
    let output = renderer.create_render_texture(size).unwrap();
    assert!(renderer.texture_frame(info, output).unwrap().finish().unwrap().is_some());
}

#[com_object(persist = false, interfaces(IGpuDataSource))]
/// Supplies valid static contents and loses the browser context in the final header callback.
struct LosingBufferSource {
    /// Only this exact test window's browser context is changed.
    context: web_sys::WebGl2RenderingContext,
    /// Counts the initial header and the consistency check at the end of the bulk read.
    headers: Rc<Cell<u32>>,
}
impl IGpuDataSource for LosingBufferSource {
    fn byte_count(&self) -> ComResult<u64, NcStatus> {
        let previous = self.headers.replace(self.headers.get() + 1);
        if previous == 1 {
            lose_test_context(&self.context);
            assert!(self.context.is_context_lost());
        }
        ComResult::Ok(4)
    }
    fn read(&self, mut output: neocogi_com_sdk::NcOutputWriter<'_, u8>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            assert_eq!(output.offset(), 0);
            output.extend_from_slice(&[1, 2, 3, 4])
        })
    }
}

/// Buffer creation and import reject observed loss before publication.
fn buffer_publication_requires_live_storage() {
    let size = Size { width: 1, height: 1 };
    let mut object = PlatformObject::new()
        .window("WebGL buffer publication", size)
        .unwrap();
    let device = &mut object.device;
    let context = object
        .parts
        .window
        .get_context("webgl2")
        .unwrap()
        .unwrap()
        .dyn_into::<web_sys::WebGl2RenderingContext>()
        .unwrap();

    let image = device.create_image(size, InitialGpuData::None).unwrap();
    let headers = Rc::new(Cell::new(0));
    let source: ComArc<IGpuDataSourceAbi> = ComArc::new(LosingBufferSource { context, headers: headers.clone() });
    let desc = GpuBufferDesc {
        byte_len: 4,
        usage: GpuBufferUsage::VERTEX,
    };
    assert!(matches!(
        device.create_immutable_buffer(desc, source.as_com_ref()),
        ComResult::Err(RENDER_E_BACKEND)
    ));
    assert_eq!(headers.get(), 2, "the final header caused context loss");
    assert!(matches!(
        device.create_immutable_buffer(desc, source.as_com_ref()),
        ComResult::Err(RENDER_E_BACKEND)
    ));
    assert_eq!(headers.get(), 2, "known loss stops before calling the source");
    assert!(matches!(
        device.create_writable_buffer(desc),
        ComResult::Err(RENDER_E_BACKEND)
    ));
    assert!(matches!(
        device.create_writable_buffer(desc),
        ComResult::Err(RENDER_E_BACKEND)
    ));
    assert!(matches!(
        device.create_writable_buffer(GpuBufferDesc {
                byte_len: 0,
                usage: GpuBufferUsage::VERTEX,
            }),
        ComResult::Err(neocogi_com_sdk::NC_E_OUT_OF_RANGE)
    ));
    let failure = device.import_texture(image.as_com_ref()).err().unwrap();
    assert_eq!(failure.status, RENDER_E_BACKEND);
    assert!(failure.message.contains("WebGL context was lost"));
}

#[wasm_bindgen(inline_js = r#"
export function watch_append(gl) {
    const create = gl.createBuffer;
    let buffer;
    let count = 0;
    gl.createBuffer = function() {
        ++count;
        return buffer = create.call(this);
    };
    return (len, done) => {
        if (done) delete gl.createBuffer;
        if (count !== 1) throw new Error("append store count " + count);
        const previous = gl.getParameter(gl.COPY_READ_BUFFER_BINDING);
        gl.bindBuffer(gl.COPY_READ_BUFFER, buffer);
        const bytes = new Uint8Array(Math.ceil(len / 16) * 16);
        gl.getBufferSubData(gl.COPY_READ_BUFFER, 0, bytes);
        gl.bindBuffer(gl.COPY_READ_BUFFER, previous);
        if (bytes.some((v, i) => v !== (i < len ? 7 : 0))) throw new Error("stale append data");
    };
}
"#)]
extern "C" {
    /// Count real WebGL allocations and inspect each initialized prefix and std140 tail.
    fn watch_append(gl: &web_sys::WebGl2RenderingContext) -> js_sys::Function;
}

/// Mutable native slots must ignore application unpack addressing on every reuse.
async fn browser_texture_refresh(
    gpu: &mut crate::gpu::testing::TestDevice<crate::gpu::backends::webgl::Backend>,
    resources: &ComArc<IRenderSurfaceAbi>,
    renderer: &mut crate::gpu::backends::glow::GLRenderer,
    gl: &glow::Context,
    native: &web_sys::WebGl2RenderingContext,
) {
    use glow::HasContext;
    use crate::render::{
        FrameInfo, RendererBackend, RendererFrame,
        prelude::{Dimensioni, color},
    };
    use web_sys::WebGl2RenderingContext as WebGl;
    // The page owns these objects outside glow's name tables. Upload must
    // restore their exact JavaScript identities on the original unit.
    let unpack = native.create_buffer().unwrap();
    let foreign = native.create_texture().unwrap();
    let state = [
        (WebGl::UNPACK_ALIGNMENT, 8, 4),
        (WebGl::UNPACK_ROW_LENGTH, 3, 0),
        (WebGl::UNPACK_IMAGE_HEIGHT, 5, 0),
        (WebGl::UNPACK_SKIP_PIXELS, 1, 0),
        (WebGl::UNPACK_SKIP_ROWS, 1, 0),
        (WebGl::UNPACK_SKIP_IMAGES, 1, 0),
    ];
    for update in [GpuTextureUpdate::Dynamic, GpuTextureUpdate::Streamed] {
        let desc = GpuTextureDesc::sampled_2d(Size { width: 2, height: 2 }, GpuTextureFormat::Rgba8Unorm, update);
        let mut buffer = gpu.create_texture(desc, neocogi_com_sdk::ComOption::None).into_result().unwrap();
        const PINNED: usize = 4;
        let mut names = Vec::new();
        let mut retained_versions = Vec::new();
        for fill in 1..=8u8 {
            // Unequal rows and partial alpha detect accidental flip/premultiplication as well as bad strides.
            let bytes = [fill, 47, 83, 128, 11, 31, fill, 255, 17, fill, 71, 255, 99, 51, 23, 128];
            // Four captured versions must never prevent the next edit.
            crate::gpu::testing::write_pixels(gpu, buffer.as_com_mut(), Rect { x: 0, y: 0, width: 2, height: 2 }, &bytes).unwrap();
            // A four-byte unpack buffer cannot supply a complete 2x2 image.
            // Upload must temporarily isolate it and the nondefault strides.
            native.active_texture(WebGl::TEXTURE3);
            native.bind_texture(WebGl::TEXTURE_2D, Some(&foreign));
            native.bind_buffer(WebGl::PIXEL_UNPACK_BUFFER, Some(&unpack));
            native.buffer_data_with_i32(WebGl::PIXEL_UNPACK_BUFFER, 4, WebGl::STATIC_DRAW);
            for (parameter, value, _) in state {
                native.pixel_storei(parameter, value);
            }
            native.pixel_storei(WebGl::UNPACK_FLIP_Y_WEBGL, 1);
            native.pixel_storei(WebGl::UNPACK_PREMULTIPLY_ALPHA_WEBGL, 1);
            native.pixel_storei(WebGl::UNPACK_COLORSPACE_CONVERSION_WEBGL, WebGl::BROWSER_DEFAULT_WEBGL as i32);
            assert_eq!(unsafe { gl.get_error() }, glow::NO_ERROR);
            let version = gpu.texture_snapshot(buffer.as_com_ref()).unwrap();
            renderer.prepare_texture(version.clone()).unwrap();
            let parameter = |name| native.get_parameter(name).unwrap();
            assert_eq!(parameter(WebGl::ACTIVE_TEXTURE), JsValue::from(WebGl::TEXTURE3));
            assert_eq!(parameter(WebGl::TEXTURE_BINDING_2D), JsValue::from(foreign.clone()));
            assert_eq!(parameter(WebGl::PIXEL_UNPACK_BUFFER_BINDING), JsValue::from(unpack.clone()));
            for (name, value, _) in state {
                assert_eq!(parameter(name), JsValue::from(value));
            }
            assert_eq!(parameter(WebGl::UNPACK_FLIP_Y_WEBGL), JsValue::TRUE);
            assert_eq!(parameter(WebGl::UNPACK_PREMULTIPLY_ALPHA_WEBGL), JsValue::TRUE);
            assert_eq!(
                parameter(WebGl::UNPACK_COLORSPACE_CONVERSION_WEBGL),
                JsValue::from(WebGl::BROWSER_DEFAULT_WEBGL)
            );
            let root = Rect { x: 0, y: 0, width: 8, height: 8 };
            let owner = sampled::buffer_block(gpu, resources, root, buffer.as_com_ref());
            let block = gpu.block_snapshot(owner.as_com_ref()).unwrap();
            graphics_slot(renderer).await;
            let mut frame = renderer.frame(FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 0, 0, 255)).unwrap()).unwrap();
            frame.draw_block(&block).unwrap();
            frame.finish().unwrap();
            renderer.make_current().unwrap();
            // SAFETY: the actual sampled draw has bound this initialized texture. The temporary
            // read attachment borrows its live allocation and reads exactly its 2x2 RGBA contents.
            unsafe {
                let texture = gl.get_parameter_texture(glow::TEXTURE_BINDING_2D).unwrap();
                if names.len() < PINNED {
                    assert!(!names.contains(&texture));
                    names.push(texture);
                    retained_versions.push(version.clone());
                } else {
                    assert_eq!(names.last(), Some(&texture), "an idle head can refresh in place");
                }
                let framebuffer = gl.create_framebuffer().unwrap();
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(framebuffer));
                gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(texture), 0);
                assert_eq!(gl.check_framebuffer_status(glow::READ_FRAMEBUFFER), glow::FRAMEBUFFER_COMPLETE);
                let mut pixels = [0; 16];
                gl.read_pixels(0, 0, 2, 2, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut pixels)));
                assert_eq!(gl.get_error(), glow::NO_ERROR);
                assert_eq!(pixels, bytes, "update={update:?}, upload={fill}");
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
                gl.delete_framebuffer(framebuffer);
            }
            drop((owner, block));
            if retained_versions.len() == PINNED {
                retained_versions.clear();
            }
            if names.len() == PINNED {
                // WebGL only exposes signalled fences after returning to the event loop.
                // Wait for actual retirement before testing in-place reuse of the head.
                for _ in 0..200 {
                    wasm_bindgen_futures::JsFuture::from(next_test_task()).await.unwrap();
                    renderer.maintain().unwrap();
                    if version.native.idle() {
                        break;
                    }
                }
                assert!(version.native.idle());
            }
        }
    }
    // Subsequent fixtures share this context. Remove the page's state.
    native.delete_buffer(Some(&unpack));
    native.delete_texture(Some(&foreign));
    native.active_texture(WebGl::TEXTURE0);
    for (name, _, default) in state {
        native.pixel_storei(name, default);
    }
    native.pixel_storei(WebGl::UNPACK_FLIP_Y_WEBGL, 0);
    native.pixel_storei(WebGl::UNPACK_PREMULTIPLY_ALPHA_WEBGL, 0);
}

/// Direct pixel tests submit many small frames in a single async fixture.
/// Yield only when the shared two-slot queue has no room for the next.
async fn graphics_slot(renderer: &mut crate::gpu::backends::glow::GLRenderer) {
    submit_when_ready(|| renderer.check_graphics_slot()).await;
}

/// These fixtures can retry admission with their original blocks. After
/// success the same browser task must still be able to read window pixels.
pub(in crate::platform) async fn submit_when_ready(mut submit: impl FnMut() -> Result<(), RenderError>) {
    for attempt in 0..200 {
        match submit() {
            Ok(()) => return,
            Err(error) if attempt < 199 && error.status == RENDER_E_BUSY => {
                wasm_bindgen_futures::JsFuture::from(next_test_task()).await.unwrap();
            }
            Err(error) => panic!("WebGL graphics submission failed: {error}"),
        }
    }
}

/// Exercises actual browser WebGL target adaptation and the delegated safe upload boundary.
async fn canonical_browser_derivatives() {
    use neocogi_platform::render::abi::GpuTextureFormat;
    use neocogi_platform::render::{FrameInfo, RendererBackend};
    use neocogi_platform::render::prelude::{Dimensioni, color};
    let document = web_sys::window().unwrap().document().unwrap();
    let canvas = document.create_element("canvas").unwrap().dyn_into::<HtmlCanvasElement>().unwrap();
    canvas.set_width(8);
    canvas.set_height(8);
    let native = canvas
        .get_context("webgl2")
        .unwrap()
        .unwrap()
        .dyn_into::<web_sys::WebGl2RenderingContext>()
        .unwrap();
    let core = neocogi_platform::gpu::backends::webgl::Core::from_canvas(canvas, native.clone()).unwrap();
    let gl = core.dispatch().clone();
    let mut renderer = neocogi_platform::gpu::backends::glow::GLRenderer::new(core, 8, 8).unwrap();
    let size = Size { width: 1, height: 1 };
    for len in [0, 1, 3, 5] {
        assert!(matches!(
            renderer.create_texture(size, Some(&vec![0; len])),
            Err(neocogi_platform::render::TextureError::Image { .. })
        ));
    }
    renderer.create_texture(size, Some(&[0; 4])).unwrap();
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::glow::Backend>::new(renderer.core()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    // Observe actual completion before asking the next append to reuse the same name.
    let check = watch_append(&native);
    for len in [32, 17, 4000] {
        let input = crate::gpu::testing::upload(&mut gpu, GpuBufferUsage::UNIFORM, &vec![7; len]).unwrap();
        let version = gpu.input_snapshot(input.as_com_ref()).unwrap();
        renderer.upload_test_append(&version).unwrap();
        renderer.maintain().unwrap();
        for _ in 0..200 {
            if version.native.idle() {
                break;
            }
            wasm_bindgen_futures::JsFuture::from(next_test_task()).await.unwrap();
            renderer.maintain().unwrap();
        }
        assert!(version.native.idle());
        check.call2(&JsValue::NULL, &JsValue::from(len as u32), &JsValue::from(len == 4000)).unwrap();
    }
    browser_texture_refresh(&mut gpu, &resources, &mut renderer, &gl, &native).await;
    use crate::gpu::testing::uniforms;
    for (owner, expected) in uniforms::separate_stages(&mut gpu, &resources) {
        graphics_slot(&mut renderer).await;
        assert_eq!(uniforms::center_pixel(&mut gpu, &mut renderer, owner.as_com_ref()), expected);
    }
    // Strict WebGL validates the complete native std140 block, unlike lenient native drivers.
    // Exercise the real compiler, COM buffer/pipeline/recording and actual renderer path.
    for update in [false, true] {
        for members in 1..=8 {
            for offset in [0, 256] {
                let fixture = crate::gpu::testing::uniforms::fixture(&mut gpu, &resources, members, offset, update);
                graphics_slot(&mut renderer).await;
                let pixel = uniforms::center_pixel(&mut gpu, &mut renderer, fixture.block.as_com_ref());
                assert_eq!(pixel, [255, 0, 0, 255], "members={members}, offset={offset}, update={update:?}");
            }
        }
    }
    let size = Size { width: 8, height: 8 };
    for case in derivatives::cases() {
        for offscreen in [false, true] {
            let output = offscreen.then(|| renderer.create_render_texture(size).unwrap());
            let surface = output.as_ref().map(|output| output.recording(&mut gpu));
            let owner = derivatives::block(&mut gpu, surface.as_ref().unwrap_or(&resources), &case.source);
            let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
            let info = FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 0, 0, 255)).unwrap();
            graphics_slot(&mut renderer).await;
            let mut frame = match output {
                Some(output) => renderer.texture_frame(info, output).unwrap(),
                None => renderer.frame(info).unwrap(),
            };
            frame.draw_block(&snapshot).unwrap();
            let pixel = frame.finish_read::<4>(4, 4, 1, 1);
            assert!(
                (i32::from(pixel[0]) - i32::from(case.red)).abs() <= 1,
                "{} offscreen={offscreen}: {pixel:?}",
                case.name
            );
        }
    }
    // Read the completed RGBA image so zero bounds results include alpha.
    let render = |renderer: &mut crate::gpu::backends::glow::GLRenderer,
                  gpu: &mut crate::gpu::testing::TestDevice<crate::gpu::backends::webgl::Backend>,
                  output: crate::gpu::backends::glow::Output,
                  owner: neocogi_com_sdk::ComBox<IRenderViewBlockAbi>,
                  green| {
        let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
        let mut frame = renderer
            .texture_frame(FrameInfo::try_new(Dimensioni::new(8, 8), color(0, green, 0, 255)).unwrap(), output)
            .unwrap();
        frame.draw_block(&snapshot).unwrap();
        frame.finish_read::<256>(0, 0, 8, 8)
    };
    for case in crate::gpu::testing::optimization::cases() {
        let output = renderer.create_render_texture(size).unwrap();
        let resources = output.recording(&mut gpu);
        let owner = crate::gpu::testing::optimization::block(&mut gpu, &resources, &case);
        graphics_slot(&mut renderer).await;
        crate::gpu::testing::optimization::assert_pixels(&case, &render(&mut renderer, &mut gpu, output, owner, 0));
    }
    {
        let output = renderer.create_render_texture(size).unwrap();
        let resources = output.recording(&mut gpu);
        let owner = sampled::primitive_block(&mut gpu, &resources, false);
        graphics_slot(&mut renderer).await;
        sampled::assert_primitive_pixels(&render(&mut renderer, &mut gpu, output, owner, 255), false);
        let output = renderer.create_render_texture(size).unwrap();
        let resources = output.recording(&mut gpu);
        if let Some(owner) = sampled::point_block(&mut gpu, &resources) {
            graphics_slot(&mut renderer).await;
            sampled::assert_point_pixels(&render(&mut renderer, &mut gpu, output, owner, 0), false);
        }
    }
    // Real ES300 image reads exercise the same guarded compiler artifacts as native GL.
    for mut case in sampled::load_cases(&mut gpu) {
        for draw in 0..case.draws() {
            let output = renderer.create_render_texture(size).unwrap();
            let resources = output.recording(&mut gpu);
            // WebGL fences become observable in a later browser task.
            // Keep both Dynamic slots protected until maintenance retires them.
            let mut attempts = 0;
            let owner = loop {
                attempts += 1;
                match sampled::load_block(&mut gpu, &resources, &mut case, draw) {
                    Ok(owner) => break owner,
                    Err(crate::render::abi::RENDER_E_BUSY) if attempts < 200 => {
                        wasm_bindgen_futures::JsFuture::from(next_test_task()).await.unwrap();
                        renderer.maintain().unwrap();
                    }
                    Err(error) => panic!("texture draw {draw} could not upload its mip: {error}"),
                }
            };
            let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
            graphics_slot(&mut renderer).await;
            let mut frame = renderer
                .texture_frame(FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 0, 0, 255)).unwrap(), output)
                .unwrap();
            frame.draw_block(&snapshot).unwrap();
            let actual = frame.finish_read::<4>(4, 4, 1, 1);
            case.assert_pixel(&actual, false);
        }
    }
    // Upload and defined-zero storage cross the same actual WebGL fetch boundary.
    let outputs = [(); 4].map(|_| renderer.create_render_texture(size).unwrap());
    let surfaces = outputs.each_ref().map(|output| output.recording(&mut gpu));
    let resources = surfaces[0].clone();
    let white = sampled::block(
        &mut gpu,
        &resources,
        Rect { x: 0, y: 0, width: 8, height: 8 },
        Size { width: 1, height: 1 },
        &[255; 4],
    );
    let solid: sampled::StorageCase = (white, |pixels| assert!(pixels.as_chunks::<4>().0.iter().all(|v| *v == [255; 4])));
    let cases = sampled::storage_cases_on(&mut gpu, [&surfaces[1], &surfaces[2], &surfaces[3]]);
    for ((owner, check_pixels), output) in std::iter::once(solid).chain(cases).zip(outputs) {
        graphics_slot(&mut renderer).await;
        check_pixels(&render(&mut renderer, &mut gpu, output, owner, 255));
    }
    let mut image = gpu
        .create_texture(
            GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Dynamic),
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let version = gpu.texture_snapshot(image.as_com_ref()).unwrap();
    renderer.prepare_texture(version.clone()).unwrap();
    lose_test_context(&native);
    let late = renderer.core().check_error("WebGL diagnostic").unwrap_err();
    assert!(late.contains("0x9242"), "{late}");
    assert_eq!(renderer.make_current(), Err(late), "the first diagnosis survives later health checks");
    assert!(renderer.prepare_texture(version).is_err(), "a Ready image cannot bypass terminal context loss");
    assert_eq!(
        crate::gpu::testing::write_pixels(&mut gpu, image.as_com_mut(), Rect { x: 0, y: 0, width: 1, height: 1 }, &[0; 4]),
        Err(neocogi_platform::render::abi::RENDER_E_BACKEND),
        "uploads must observe actual WebGL loss"
    );
}

// Synthetic DOM events exercise translation deterministically. Pointer capture itself requires
// trusted browser input, so this fixture stubs only that platform primitive, not the Rust routing.
#[wasm_bindgen(inline_js = r#"
// Capture the element even when reservation fails before appendChild.
// The callback is synchronous. Restore inherited and own methods exactly.
export function failed_mount(run, failAppend) {
    const body = document.body;
    const count = body.querySelectorAll("canvas").length;
    const create = document.createElement;
    const append = body.appendChild;
    const savedCreate = Object.getOwnPropertyDescriptor(document, "createElement");
    const savedAppend = Object.getOwnPropertyDescriptor(body, "appendChild");
    let canvas;
    try {
        document.createElement = function(...args) {
            const element = create.apply(this, args);
            if (!canvas && element instanceof HTMLCanvasElement) canvas = element;
            return element;
        };
        if (failAppend) {
            body.appendChild = function(...args) {
                if (args[0] === canvas) throw "fixture append failure";
                return append.apply(this, args);
            };
        }
        run();
    } finally {
        if (savedCreate) Object.defineProperty(document, "createElement", savedCreate);
        else delete document.createElement;
        if (savedAppend) Object.defineProperty(body, "appendChild", savedAppend);
        else delete body.appendChild;
    }
    if (!canvas || body.querySelectorAll("canvas").length !== count)
        throw new Error("expected one failed creation with no mounted canvas");
    return canvas;
}

// These hooks only run synchronously during the create/drop pair below.
// Restore both inherited DOM methods even when a test assertion traps.
export function watch_mount(run, check) {
    const body = document.body;
    const append = body.appendChild;
    const remove = Element.prototype.remove;
    let mounted;
    try {
        body.appendChild = function(node) {
            const result = append.call(this, node);
            if (node instanceof HTMLCanvasElement) {
                mounted = node;
                check(node);
            }
            return result;
        };
        Element.prototype.remove = function() {
            if (this === mounted) check(this);
            return remove.call(this);
        };
        run();
    } finally {
        delete body.appendChild;
        Element.prototype.remove = remove;
    }
}
// Enter the owner synchronously while the observer is inside a JS property
// getter. Use an instance override so other canvases are never affected.
export function close_during_extent(canvas, lose, close, read) {
    const gl = canvas.getContext("webgl2");
    const width = gl.drawingBufferWidth;
    let calls = 0;
    const original = Object.getOwnPropertyDescriptor(gl, "drawingBufferWidth");
    const finish = Object.getOwnPropertyDescriptor(gl, "finish");
    try {
        gl.finish = () => { throw new Error("WebGL shutdown must not block"); };
        Object.defineProperty(gl, "drawingBufferWidth", {configurable: true, get() {
            delete gl.drawingBufferWidth;
            calls++;
            if (lose) lose_test_context(gl);
            close();
            return width;
        }});
        read();
        if (calls !== 1) throw new Error("expected one synchronous extent callback");
    } finally {
        delete gl.drawingBufferWidth;
        delete gl.finish;
        if (original) Object.defineProperty(gl, "drawingBufferWidth", original);
        if (finish) Object.defineProperty(gl, "finish", finish);
    }
}
export function lose_test_context(context) {
    const extension = context.getExtension("WEBGL_lose_context");
    if (!extension) throw new Error("WebGL loss extension unavailable");
    extension.loseContext();
}
const frameProbes = new WeakMap();
export function watch_frame_dispatch(context) {
    const methods = ["clear", "clearBufferfv", "drawArrays", "drawElements", "drawArraysInstanced",
        "drawElementsInstanced", "fenceSync", "clientWaitSync", "bufferSubData", "texSubImage2D"];
    const probe = {methods, calls: 0, waits: 0};
    frameProbes.set(context, probe);
    for (const name of methods) {
        const original = context[name];
        context[name] = function(...args) {
            probe.calls++;
            if (name === "clientWaitSync") probe.waits++;
            return original.apply(this, args);
        };
    }
}
export function frame_dispatch(context, waits) {
    const probe = frameProbes.get(context);
    return waits ? probe.waits : probe.calls;
}
export function unwatch_frame_dispatch(context) {
    for (const name of frameProbes.get(context).methods) delete context[name];
    frameProbes.delete(context);
}
export function restore_test_context(canvas, atWait) {
    const context = canvas.getContext("webgl2");
    const extension = context.getExtension("WEBGL_lose_context");
    return new Promise((resolve, reject) => {
        if (!extension) {
            reject(new Error("WebGL loss extension unavailable"));
            return;
        }
        const timeout = setTimeout(() => reject(new Error("WebGL restoration timed out")), 5000);
        canvas.addEventListener("webglcontextlost", event => {
            event.preventDefault();
            setTimeout(() => extension.restoreContext(), 100);
        }, {once: true});
        canvas.addEventListener("webglcontextrestored", () => {
            clearTimeout(timeout);
            if (canvas.getContext("webgl2") === context && !context.isContextLost()) {
                resolve();
            } else {
                reject(new Error("WebGL lost context was not restored"));
            }
        }, {once: true});
        if (atWait) {
            const wait = context.clientWaitSync;
            context.clientWaitSync = function(...args) {
                context.clientWaitSync = wait;
                extension.loseContext();
                return wait.apply(this, args);
            };
        } else {
            extension.loseContext();
        }
    });
}
export function record_panic(text) {
    document.getElementById('result').dataset.panic = text;
}
export function next_test_task() {
    return new Promise(resolve => setTimeout(resolve, 0));
}
export function exercise_shortcut(target, key, code, location, modifiers) {
    const init = {key, code, location, altKey:!!(modifiers & 1), ctrlKey:!!(modifiers & 2),
        shiftKey:!!(modifiers & 4), metaKey:!!(modifiers & 8)};
    target.dispatchEvent(new KeyboardEvent('keydown', {...init, repeat:false}));
    target.dispatchEvent(new KeyboardEvent('keydown', {...init, repeat:true}));
    target.dispatchEvent(new KeyboardEvent('keyup', init));
}
export function keyboard_test_event(target, key, code, flags) {
    const event = new KeyboardEvent(flags & 1 ? 'keyup' : 'keydown', {
        key, code, repeat:!!(flags & 2), shiftKey:!!(flags & 4),
        isComposing:!!(flags & 8), cancelable:true,
    });
    target.dispatchEvent(event);
    return event.defaultPrevented;
}
export function boundary_text(target, mode, limit) {
    if (mode === 'late-composition-input') {
        target.value = 'discarded composition';
        const input = new InputEvent('input');
        // Chromium can normalize an older browser's input type in the constructor.
        Object.defineProperty(input, 'inputType', {value:'insertFromComposition'});
        target.dispatchEvent(input);
        return;
    }
    if (mode === 'preedit') {
        target.dispatchEvent(new CompositionEvent('compositionstart'));
        target.value = '🦀'.repeat(limit / 4);
        target.dispatchEvent(new InputEvent('input', {isComposing:true}));
        return;
    }
    if (mode === 'commit') {
        target.dispatchEvent(new CompositionEvent('compositionend'));
        target.dispatchEvent(new InputEvent('input'));
        return;
    }
    target.value = mode === 'ascii-over' ? 'a'.repeat(limit + 1) :
        mode === 'utf8-over' ? '🦀'.repeat(limit / 4) + 'a' : mode;
    target.dispatchEvent(new InputEvent('input', {inputType:'insertFromPaste'}));
}
export function exercise(target, name) {
    if (name === 'compose-start') {
        target.dispatchEvent(new CompositionEvent('compositionstart'));
        target.value = '日本';
        target.dispatchEvent(new InputEvent('input', {isComposing:true}));
        target.dispatchEvent(new KeyboardEvent('keydown', {key:'Enter', isComposing:true}));
    } else if (name === 'compose-end') {
        target.dispatchEvent(new CompositionEvent('compositionend', {data:'日本'}));
        target.dispatchEvent(new InputEvent('input', {data:'日本'}));
    } else if (name === 'paste') {
        target.value = 'é\n pasted';
        target.dispatchEvent(new InputEvent('input', {inputType:'insertFromPaste'}));
    } else if (name === 'tab') {
        target.dispatchEvent(new KeyboardEvent('keydown', {key:'Tab'}));
        target.dispatchEvent(new KeyboardEvent('keyup', {key:'Tab'}));
    } else if (name === 'key') {
        target.dispatchEvent(new KeyboardEvent('keydown', {key:'F'}));
    } else if (name === 'blur') {
        target.dispatchEvent(new FocusEvent('blur'));
    } else if (name === 'half-wheel') {
        target.dispatchEvent(new WheelEvent('wheel', {deltaY:0.5, deltaMode:0}));
    } else if (name === 'wheel') {
        target.dispatchEvent(new WheelEvent('wheel', {deltaY:0.5, deltaMode:0}));
        target.dispatchEvent(new WheelEvent('wheel', {deltaY:0.5, deltaMode:0}));
    } else if (name === 'scaled-drawable') {
        const bounds = target.getBoundingClientRect();
        target.dispatchEvent(new PointerEvent('pointermove', {isPrimary:true, clientY:Math.round(bounds.top + bounds.height * 0.75)}));
        target.dispatchEvent(new WheelEvent('wheel', {deltaY:1, deltaMode:2}));
    } else if (name === 'down') {
        target.setPointerCapture = () => {};
        target.dispatchEvent(new PointerEvent('pointerdown', {pointerId:7, isPrimary:true, buttons:1, clientX:10, clientY:10}));
    } else if (name === 'chord') {
        target.dispatchEvent(new PointerEvent('pointermove', {pointerId:7, isPrimary:true, buttons:3}));
    } else if (name === 'up') {
        target.dispatchEvent(new PointerEvent('pointerup', {pointerId:7, isPrimary:true, buttons:0}));
        target.dispatchEvent(new PointerEvent('lostpointercapture', {pointerId:7, isPrimary:true}));
    } else if (name === 'leave') {
        target.dispatchEvent(new PointerEvent('pointerleave', {pointerId:7, isPrimary:true, buttons:1}));
    } else if (name === 'foreign-leave') {
        target.dispatchEvent(new PointerEvent('pointerleave', {pointerId:8, isPrimary:true, pointerType:'pen'}));
    } else if (name === 'cancel') {
        target.dispatchEvent(new PointerEvent('pointercancel', {pointerId:7, isPrimary:true}));
    }
}
"#)]
extern "C" {
    /// Count actual clears, draws, uploads and sync calls on this throwaway context.
    fn watch_frame_dispatch(context: &web_sys::WebGl2RenderingContext);
    /// Return either all watched calls or the sync observations alone.
    fn frame_dispatch(context: &web_sys::WebGl2RenderingContext, waits: bool) -> u32;
    /// Restore methods before asking for a new driver.
    fn unwatch_frame_dispatch(context: &web_sys::WebGl2RenderingContext);
    /// Keeps the Rust panic diagnostic in the dumped DOM even when wasm traps without unwinding.
    fn record_panic(text: &str);
    /// Observe a failing creation from the first DOM call, optionally rejecting insertion.
    fn failed_mount(run: &js_sys::Function, fail_append: bool) -> HtmlCanvasElement;
    /// Try a second graphics attachment on either side of the driver's lifetime.
    fn watch_mount(run: &js_sys::Function, check: &js_sys::Function);
    /// Release the owner while reading its extent, optionally losing the
    /// original generation before invoking the nested destructor.
    fn close_during_extent(canvas: &HtmlCanvasElement, lose: bool, close: &js_sys::Function, read: &js_sys::Function);
    /// Triggers actual WebGL context loss after an image has reached its prepared state.
    fn lose_test_context(context: &web_sys::WebGl2RenderingContext);
    /// Completes native loss and restoration on separate browser tasks.
    fn restore_test_context(canvas: &HtmlCanvasElement, at_wait: bool) -> js_sys::Promise;
    /// Dispatches one deterministic DOM sequence against the actual installed Rust listeners.
    fn exercise(target: &EventTarget, name: &str);
    /// Dispatches press/repeat/release with an explicit logical key, physical location and modifiers.
    fn exercise_shortcut(target: &EventTarget, key: &str, code: &str, location: u32, modifiers: u8);
    /// Dispatches one key. Flags represent release, repeat, Shift and IME composition.
    fn keyboard_test_event(target: &EventTarget, key: &str, code: &str, flags: u8) -> bool;
    /// Drives either actual textarea composition or full-value paste events using browser strings.
    fn boundary_text(target: &EventTarget, mode: &str, limit: u32);
    /// Let WebGL report completion in a subsequent browser task.
    fn next_test_task() -> js_sys::Promise;
}

#[com_object(persist = false, interfaces(IInputSink))]
/// Copies synchronous COM delivery without retaining the window or any event-buffer borrow.
struct ShortcutSink {
    /// COM requires a shared receiver; each short observation borrow ends before polling resumes.
    received: Rc<RefCell<Vec<(UiInput, String)>>>,
}
impl IInputSink for ShortcutSink {
    /// Preserves the complete canonical event and exact text argument for comparison after dispatch.
    fn input(&self, event: UiInput, text: NcCopyFromBufferOffset<'_, u8>) -> ComResult<(), NcStatus> {
        self.received
            .borrow_mut()
            .push((event, std::str::from_utf8(text.as_slice()).unwrap().to_owned()));
        ComResult::Ok(())
    }
}

/// Ordinary and keypad operators/Enter cross production DOM listeners and public window COM polling.
/// Synthetic location/code values cover logical normalization, not trusted physical keyboard input.
fn browser_shortcuts_through_com() {
    let root: ComArc<PlatformAbi> = ComArc::new(PlatformObject::new());
    let mut invalid = root
        .create_host_result(NcCopyFromBufferOffset::new(0, b"bad\0title"), Size { width: 8, height: 8 })
        .into_result()
        .unwrap();
    assert_eq!(invalid.take_host().into_result().err(), Some(NC_E_INVALID_ARG));
    let create = || {
        let root: ComArc<PlatformAbi> = ComArc::new(PlatformObject::new());
        root.create_host_result(NcCopyFromBufferOffset::new(0, b"browser shortcut contract"), Size { width: 8, height: 8 })
            .into_result()
            .unwrap()
    };
    let document = web_sys::window().unwrap().document().unwrap();
    let mounted = || document.query_selector("canvas[aria-label='browser shortcut contract']").unwrap();
    let unused = create();
    check_outcome(&unused, "open").unwrap();
    assert!(mounted().is_some());
    drop(unused);
    assert!(mounted().is_none());
    let mut report = create();
    let mut host = report.take_host().into_result().unwrap();
    let window = host.take_initial_window().into_result().unwrap();
    assert_eq!(
        host.create_window(NcCopyFromBufferOffset::new(0, b"peer"), Size { width: 8, height: 8 })
            .err()
            .unwrap()
            .status,
        RENDER_E_UNSUPPORTED
    );
    assert_eq!(report.take_host().into_result().err(), Some(RENDER_E_STATE));
    drop(report);
    let canvas = mounted().unwrap().dyn_into::<HtmlCanvasElement>().unwrap();
    canvas.style().set_css_text("width:8px;height:8px");
    let clipboard = window.clipboard().into_result().unwrap();
    let mut device = host.device().into_result().unwrap();
    let presentation_surface = window.surface().into_result().unwrap();
    let extent = device.extent(presentation_surface.as_com_ref()).into_result().unwrap();
    let size = device.synchronize_size(presentation_surface.as_com_ref()).into_result().unwrap();
    assert_eq!(extent.size().into_result().unwrap(), size);
    let image = device.create_image(Size { width: 1, height: 1 }, InitialGpuData::None).unwrap();
    let target = window.surface().into_result().unwrap();

    let stream = surface_clear(&mut device, &target);
    // Keep a real submission alive across destruction even when this
    // browser's default framebuffer does not support capture.
    let info = host.targets().into_result().unwrap().target_info(target.as_com_ref()).into_result().unwrap();
    let capture = if info.window_capture == GpuSupport::Unsupported {
        neocogi_com_sdk::ComOption::None
    } else {
        neocogi_com_sdk::ComOption::Some(Rect { x: 1, y: 1, width: 1, height: 1 })
    };
    let receipt = host
        .device()
        .into_result()
        .unwrap()
        .submit_window_result(presentation_surface.as_com_ref(), GpuPassInfo::window(size, 1, 1, [0., 1., 0., 1.]), stream.as_com_ref(), capture)
        .into_result()
        .unwrap();
    check_outcome(&receipt, "draw").unwrap();
    // Inspect the live default framebuffer in the same browser task, before
    // compositing can discard the drawing buffer. The regional clear is red.
    use web_sys::WebGl2RenderingContext as Gl;
    let gl = canvas.get_context("webgl2").unwrap().unwrap().dyn_into::<Gl>().unwrap();
    let mut pixel = [0u8; 4];
    gl.read_pixels_with_opt_u8_array(1, size.height - 2, 1, 1, Gl::RGBA, Gl::UNSIGNED_BYTE, Some(&mut pixel))
        .unwrap();
    assert_eq!(gl.get_error(), Gl::NO_ERROR);
    assert_eq!(pixel, [255, 0, 0, 255]);
    drop(gl);
    let frame = host.host().into_result().unwrap().begin_frame().into_result().unwrap();
    let received = Rc::new(RefCell::new(Vec::new()));
    let sink: ComArc<IInputSinkAbi> = ComArc::new(ShortcutSink { received: received.clone() });
    for modifiers in 0u8..16 {
        for (text, code, location, key) in [
            ("+", "NumpadAdd", 3, KeyCode::Character(u32::from('+'))),
            ("+", "Equal", 0, KeyCode::Character(u32::from('+'))),
            ("-", "NumpadSubtract", 3, KeyCode::Character(u32::from('-'))),
            ("-", "Minus", 0, KeyCode::Character(u32::from('-'))),
            ("*", "NumpadMultiply", 3, KeyCode::Character(u32::from('*'))),
            ("*", "Digit8", 0, KeyCode::Character(u32::from('*'))),
            ("/", "NumpadDivide", 3, KeyCode::Character(u32::from('/'))),
            ("/", "Slash", 0, KeyCode::Character(u32::from('/'))),
            ("Enter", "NumpadEnter", 3, KeyCode::Enter),
            ("Enter", "Enter", 0, KeyCode::Enter),
        ] {
            exercise_shortcut(canvas.unchecked_ref(), text, code, location, modifiers);
            let actions = [KeyAction::Pressed { repeat: false }, KeyAction::Pressed { repeat: true }, KeyAction::Released];
            for _ in actions {
                assert_eq!(window.poll(sink.as_com_ref()), ComResult::Ok(PollStatus::Event));
            }
            assert_eq!(window.poll(sink.as_com_ref()), ComResult::Ok(PollStatus::Idle));
            let expected = actions.map(|action| (UiInput::Key(KeyStroke { key, action, modifiers }), String::new()));
            assert_eq!(received.borrow().as_slice(), expected, "{code}, modifiers {modifiers}");
            received.borrow_mut().clear();
        }
    }
    drop(sink);
    assert_eq!(Rc::strong_count(&received), 1, "polling does not retain the borrowed sink");
    drop((window, host));
    assert!(!canvas.is_connected());
    assert_eq!(extent.size().into_result().err(), Some(neocogi_com_sdk::NC_E_DROPPED));
    assert_eq!(image.size().into_result().unwrap(), Size { width: 1, height: 1 });
    check_outcome(&receipt, "draw").unwrap();
    drop((clipboard, image, frame, stream, target));
}

/// Full UTF-8 payloads reach the COM sink once. Either size refusal keeps its FIFO slot.
fn browser_text_commit_limit_through_com() {
    let object = PlatformObject::new().window("text commit admission", Size { width: 8, height: 8 }).unwrap();
    let text = object.parts.input.text.clone();
    let mut host = object.publish().unwrap();
    let window = host.take_initial_window().into_result().unwrap();
    window
        .text_input(TextInputArea::Area(Rect { x: 0, y: 0, width: 1, height: 1 }))
        .into_result()
        .unwrap();
    let received = Rc::new(RefCell::new(Vec::new()));
    let sink = ComArc::<IInputSinkAbi>::new(ShortcutSink { received: received.clone() });
    while window.poll(sink.as_com_ref()).into_result().unwrap() == PollStatus::Event {}
    received.borrow_mut().clear();
    let dispatch = |mode| boundary_text(text.unchecked_ref(), mode, MAX_TEXT_INPUT_BYTES as u32);
    dispatch("preedit");
    assert_eq!(window.poll(sink.as_com_ref()), ComResult::Ok(PollStatus::Idle));
    dispatch("commit");
    dispatch("ascii-over");
    dispatch("é between");
    dispatch("utf8-over");
    dispatch("after");
    for (expected, deliveries) in [
        (Ok(PollStatus::Event), 1),
        (Err(PLATFORM_E_INPUT_LIMIT), 1),
        (Ok(PollStatus::Event), 2),
        (Err(PLATFORM_E_INPUT_LIMIT), 2),
        (Ok(PollStatus::Event), 3),
        (Ok(PollStatus::Idle), 3),
    ] {
        assert_eq!(window.poll(sink.as_com_ref()).into_result(), expected);
        assert_eq!(received.borrow().len(), deliveries);
    }
    let received = received.borrow();
    assert!(received.iter().all(|(event, _)| *event == UiInput::Text));
    assert_eq!(received[0].1.len(), MAX_TEXT_INPUT_BYTES);
    assert!(received[0].1.chars().all(|scalar| scalar == '🦀'));
    assert_eq!(received[1].1, "é between");
    assert_eq!(received[2].1, "after");
    assert!(text.value().is_empty());
}

#[com_object(persist = false, interfaces(IInputSink))]
/// Reenters DOM input at the cancellation callback, then rejects that attempted delivery.
struct OverflowSink {
    window: Rc<neocogi_com_sdk::ComBox<IPlatformWindowAbi>>,
    ordinary: ComArc<IInputSinkAbi>,
    canvas: HtmlCanvasElement,
}
impl IInputSink for OverflowSink {
    fn input(&self, event: UiInput, text: NcCopyFromBufferOffset<'_, u8>) -> ComResult<(), NcStatus> {
        assert_eq!(event, UiInput::Cancel);
        assert!(text.as_slice().is_empty());
        keyboard_test_event(self.canvas.unchecked_ref(), "n", "KeyN", 0);
        assert_eq!(self.window.poll(self.ordinary.as_com_ref()), ComResult::Err(PLATFORM_E_BUSY));
        ComResult::Err(NC_E_INVALID_ARG)
    }
}

/// Reserves one cancellation on aggregate byte loss and resumes DOM/COM delivery in order.
fn browser_text_backlog_recovers_through_com() {
    let platform = PlatformObject::new();
    let object = platform.window("bounded browser input", Size { width: 8, height: 8 }).unwrap();
    let sibling = platform.window("unaffected browser input", Size { width: 8, height: 8 }).unwrap();
    let sibling_canvas = sibling.parts.window.clone();
    let mut sibling_host = sibling.publish().unwrap();
    let sibling = sibling_host.take_initial_window().into_result().unwrap();
    let text = object.parts.input.text.clone();
    let canvas = object.parts.window.clone();
    let mut host = object.publish().unwrap();
    let window = Rc::new(host.take_initial_window().into_result().unwrap());
    window
        .text_input(TextInputArea::Area(Rect { x: 0, y: 0, width: 1, height: 1 }))
        .into_result()
        .unwrap();
    let received = Rc::new(RefCell::new(Vec::new()));
    let sink = ComArc::<IInputSinkAbi>::new(ShortcutSink { received: received.clone() });
    while window.poll(sink.as_com_ref()).into_result().unwrap() == PollStatus::Event {}
    while sibling.poll(sink.as_com_ref()).into_result().unwrap() == PollStatus::Event {}
    received.borrow_mut().clear();

    exercise(canvas.unchecked_ref(), "down");
    while window.poll(sink.as_com_ref()).into_result().unwrap() == PollStatus::Event {}
    assert!(matches!(received.borrow().last(), Some((UiInput::Down { .. }, _))));
    received.borrow_mut().clear();
    exercise(canvas.unchecked_ref(), "half-wheel");
    assert_eq!(window.poll(sink.as_com_ref()), ComResult::Ok(PollStatus::Idle));
    let dispatch = |mode| boundary_text(text.unchecked_ref(), mode, MAX_TEXT_INPUT_BYTES as u32);
    for _ in 0..2 {
        dispatch("preedit");
        dispatch("commit");
    }
    dispatch("aggregate overflow");
    assert_eq!(window.poll(sink.as_com_ref()), ComResult::Ok(PollStatus::Event));
    assert!(
        keyboard_test_event(text.unchecked_ref(), "z", "KeyZ", 0),
        "a full route rejects the attempted down"
    );
    dispatch("drop until cancel");
    exercise(text.unchecked_ref(), "compose-start");
    assert_eq!(window.poll(sink.as_com_ref()), ComResult::Ok(PollStatus::Event));
    {
        let events = received.borrow();
        assert_eq!(events.len(), 2);
        assert!(events.iter().all(|(event, text)| *event == UiInput::Text && text.len() == MAX_TEXT_INPUT_BYTES));
    }

    let cancellation = ComArc::<IInputSinkAbi>::new(OverflowSink {
        window: window.clone(),
        ordinary: sink.clone(),
        canvas: canvas.clone(),
    });
    assert_eq!(window.poll(cancellation.as_com_ref()), ComResult::Err(NC_E_INVALID_ARG));
    let sibling_events = Rc::new(RefCell::new(Vec::new()));
    let sibling_sink = ComArc::<IInputSinkAbi>::new(ShortcutSink { received: sibling_events.clone() });
    // Focusing the main editor can enqueue a normal blur on its sibling.
    while sibling.poll(sibling_sink.as_com_ref()).into_result().unwrap() == PollStatus::Event {}
    sibling_events.borrow_mut().clear();
    keyboard_test_event(sibling_canvas.unchecked_ref(), "q", "", 2);
    while sibling.poll(sibling_sink.as_com_ref()).into_result().unwrap() == PollStatus::Event {}
    let sibling_events = sibling_events.borrow();
    assert!(
        matches!(sibling_events.as_slice(), [(UiInput::Key(stroke), _)]
            if stroke.key == KeyCode::Character(u32::from('q')) && stroke.action == KeyAction::Pressed { repeat: true }),
        "unexpected sibling events after primary overflow: {sibling_events:?}"
    );
    assert_eq!(window.poll(sink.as_com_ref()), ComResult::Ok(PollStatus::Event));
    assert_eq!(window.poll(sink.as_com_ref()), ComResult::Ok(PollStatus::Idle));
    assert!(matches!(received.borrow().last(), Some((UiInput::Key(stroke), _)) if stroke.key == KeyCode::Character(u32::from('n'))));
    received.borrow_mut().clear();

    dispatch("late-composition-input");
    text.set_value("stale composition");
    exercise(text.unchecked_ref(), "compose-end");
    dispatch("late-composition-input");
    let key = |logical, physical, flags| keyboard_test_event(text.unchecked_ref(), logical, physical, flags);
    assert!(key("x", "KeyX", 2), "stale repeats must suppress DOM text insertion");
    assert!(key("z", "KeyZ", 2), "an unadmitted press cannot authorize a repeat");
    assert!(!key("n", "KeyN", 2), "fresh repeats must retain editable defaults");
    exercise(canvas.unchecked_ref(), "half-wheel");
    exercise(canvas.unchecked_ref(), "chord");
    while window.poll(sink.as_com_ref()).into_result().unwrap() == PollStatus::Event {}
    assert!(
        matches!(
            received.borrow().as_slice(),
            [(UiInput::Key(stroke), _), (UiInput::Pointer(_), _)] if stroke.key == KeyCode::Character(u32::from('n'))
        ),
        "unexpected events after overflow recovery: {:?}",
        *received.borrow()
    );
    received.borrow_mut().clear();

    assert!(!key("!", "Digit1", 4));
    assert!(!key("1", "Digit1", 2), "the same physical key repeats after Shift is released");
    assert!(key("1", "Numpad1", 2), "a logical alias cannot authorize a repeat");
    key("Dead", "Digit1", 1);
    assert!(key("1", "Digit1", 2), "an unmappable release ends freshness");
    assert!(!key("a", "KeyA", 0));
    key("a", "KeyA", 1 | 8);
    assert!(key("a", "KeyA", 2), "a release suppressed during composition ends freshness");
    let overlong = "X".repeat(65);
    for (character, anonymous) in [("b", ""), ("c", "Unidentified"), ("d", &overlong)] {
        assert!(!key(character, anonymous, 0));
        assert!(key(character, anonymous, 2));
    }
    while window.poll(sink.as_com_ref()).into_result().unwrap() == PollStatus::Event {}
    let strokes = std::mem::take(&mut *received.borrow_mut());
    assert_eq!(strokes.len(), 6);
    for ((event, _), (character, repeat, modifiers)) in strokes.iter().zip([
        ('!', false, 4),
        ('1', true, 0),
        ('a', false, 0),
        ('b', false, 0),
        ('c', false, 0),
        ('d', false, 0),
    ]) {
        assert_eq!(
            *event,
            UiInput::Key(KeyStroke {
                key: KeyCode::Character(u32::from(character)),
                action: KeyAction::Pressed { repeat },
                modifiers
            })
        );
    }
    assert!(!key("e", "KeyE", 0));
    exercise(text.unchecked_ref(), "blur");
    assert!(!key("e", "KeyE", 2), "ordinary focus cancellation leaves the overflow policy unchanged");
    key("e", "KeyE", 1);
    assert!(key("e", "KeyE", 2), "a mapped physical release ends repeat eligibility");
    while window.poll(sink.as_com_ref()).into_result().unwrap() == PollStatus::Event {}
    let strokes = std::mem::take(&mut *received.borrow_mut());
    let e = |action| {
        (
            UiInput::Key(KeyStroke {
                key: KeyCode::Character(u32::from('e')),
                action,
                modifiers: 0,
            }),
            String::new(),
        )
    };
    assert_eq!(
        strokes,
        [
            e(KeyAction::Pressed { repeat: false }),
            (UiInput::Cancel, String::new()),
            e(KeyAction::Pressed { repeat: true }),
            e(KeyAction::Released),
        ]
    );
    exercise(canvas.unchecked_ref(), "down");
    exercise(canvas.unchecked_ref(), "up");
    dispatch("preedit");
    dispatch("commit");
    while window.poll(sink.as_com_ref()).into_result().unwrap() == PollStatus::Event {}
    let events = received.borrow();
    assert!(events.iter().any(|(event, _)| matches!(event, UiInput::Down { .. })));
    assert!(events.iter().any(|(event, _)| matches!(event, UiInput::Up { .. })));
    assert!(matches!(events.last(), Some((UiInput::Text, text)) if text.len() == MAX_TEXT_INPUT_BYTES));
    dispatch("late-composition-input");
    assert!(text.value().is_empty(), "ignored tagged input must leave no value for the next commit");
}

/// Exercise both failure boundaries through generated COM. Reclaim the exact
/// element to detect a leaked reservation even when it never entered the DOM.
fn canvas_creation_failures() {
    use crate::platform::{FAIL_ALLOCATION, WindowAllocation, window};
    use neocogi_com_sdk::{ComStringExt, NC_E_OUT_OF_MEMORY};
    use WindowAllocation::{CanvasTarget, Owner, Report};

    let root: ComArc<PlatformAbi> = ComArc::new(PlatformObject::new());
    let create = move || {
        root.create_host_result(NcCopyFromBufferOffset::new(0, b"canvas allocation"), Size { width: 8, height: 8 })
            .into_result()
    };
    for fault in [Some(CanvasTarget), None, Some(Owner), Some(Report)] {
        let attempt = create.clone();
        let run = Closure::wrap(Box::new(move || {
            assert!(FAIL_ALLOCATION.get().is_none());
            FAIL_ALLOCATION.set(fault);
            let outcome = attempt();
            assert!(FAIL_ALLOCATION.get().is_none());
            let (status, detail) = match fault {
                Some(CanvasTarget) => (NC_E_OUT_OF_MEMORY, "reserve canvas"),
                None => (PLATFORM_E_BACKEND, "fixture append failure"),
                Some(Owner | Report) => {
                    assert_eq!(outcome.err(), Some(NC_E_OUT_OF_MEMORY));
                    return;
                }
            };
            let mut report = outcome.unwrap();
            assert_eq!(report.status().into_result().unwrap(), status.code());
            let message = report.message().into_result().unwrap().to_string().unwrap();
            assert!(message.contains("create application host") && message.contains(detail), "{message}");
            for _ in 0..2 {
                assert_eq!(report.take_host().into_result().err(), Some(status));
            }
            assert_eq!(report.status().into_result().unwrap(), status.code());
            assert_eq!(report.message().into_result().unwrap().to_string().unwrap(), message);
        }) as Box<dyn FnMut()>);
        let canvas = failed_mount(run.as_ref().unchecked_ref(), fault.is_none());
        assert!(canvas.parent_node().is_none());
        drop(window::target(&canvas).unwrap());

        if fault == Some(CanvasTarget) {
            // A supplied canvas has no full-window report at this boundary.
            FAIL_ALLOCATION.set(Some(CanvasTarget));
            assert_eq!(
                window::attach_canvas(&PlatformObject::new(), &canvas).err(),
                Some(NC_E_OUT_OF_MEMORY)
            );
            assert!(FAIL_ALLOCATION.get().is_none());
            drop(window::target(&canvas).unwrap());
        }
    }
    let mut retry = create().unwrap();
    drop(retry.take_host().into_result().unwrap());
}

/// Closing inside a drawing-buffer getter revokes the observer, including
/// when nested shutdown latches loss on this very same physical binding.
fn extent_close_reentry() {
    for lose in [false, true] {
        let mut window = PlatformObject::new().window("close inside size", Size { width: 8, height: 8 }).unwrap();
        let canvas = window.parts.window.clone();
        let presentation_surface = window.device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
        let extent = window.device.extent(presentation_surface.as_com_ref()).into_result().unwrap();
        // Only the observer escapes. A surface would pin the physical
        // generation across the immediate reacquisition assertion below.
        drop(presentation_surface);
        let mut owner = Some(window);
        let close = Closure::<dyn FnMut()>::own_assert_unwind_safe(move || drop(owner.take().expect("one close")));
        let read = Closure::<dyn FnMut()>::own_assert_unwind_safe(move || {
            assert_eq!(extent.size().into_result().err(), Some(neocogi_com_sdk::NC_E_DROPPED));
        });
        close_during_extent(&canvas, lose, close.as_ref().unchecked_ref(), read.as_ref().unchecked_ref());
        assert!(!canvas.is_connected());
        drop(crate::platform::window::target(&canvas).unwrap());
    }
}

/// Runs WebGL target/ownership checks and DOM composition, paste, keyboard, wheel, pointer and teardown assertions.
pub async fn run_platform_input_tests() {
    std::panic::set_hook(Box::new(|info| record_panic(&info.to_string())));
    for (native, expected) in [
        ("F1", Some(KeyCode::Function(1))),
        ("F24", Some(KeyCode::Function(24))),
        ("F25", None),
        ("F0", None),
        ("🦀", Some(KeyCode::Character(u32::from('🦀')))),
        ("ArrowLeft", Some(KeyCode::ArrowLeft)),
        ("Unidentified", None),
    ] {
        assert_eq!(map_key(native), expected);
    }
    canvas_creation_failures();
    extent_close_reentry();
    // The reservation covers mount and removal even before or after driver ownership.
    let calls = std::rc::Rc::new(Cell::new(0));
    let seen = calls.clone();
    let check = Closure::wrap(Box::new(move |canvas: HtmlCanvasElement| {
        let mut result = crate::platform::window::attach_canvas(&PlatformObject::new(), &canvas).unwrap();
        assert_eq!(result.take_device().into_result().err(), Some(PLATFORM_E_BUSY));
        seen.set(seen.get() + 1);
    }) as Box<dyn FnMut(HtmlCanvasElement)>);
    let run = Closure::wrap(Box::new(|| {
        drop(PlatformObject::new().window("reservation", Size { width: 8, height: 8 }).unwrap());
    }) as Box<dyn FnMut()>);
    watch_mount(run.as_ref().unchecked_ref(), check.as_ref().unchecked_ref());
    assert_eq!(calls.get(), 2);
    // A retained extent must release the physical generation and DOM mount.
    let mut window = PlatformObject::new().window("drawable lifetime", Size { width: 8, height: 8 }).unwrap();
    let canvas = window.parts.window.clone();
    let target = window.parts.target.clone();
    let presentation_surface = window.device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let extent = window.device.extent(presentation_surface.as_com_ref()).into_result().unwrap();
    drop((presentation_surface, window));
    assert!(canvas.parent_node().is_none());
    assert!(target.upgrade().unwrap().is_none());
    assert_eq!(extent.size().into_result().err(), Some(neocogi_com_sdk::NC_E_DROPPED));
    drop(canvas);
    geometry_tests::supplied_canvas_admission();
    supplied_canvas().await;
    browser_shortcuts_through_com();
    browser_text_commit_limit_through_com();
    browser_text_backlog_recovers_through_com();
    canonical_browser_derivatives().await;
    browser_surface_targets().await;
    browser_pixel_readback().await;
    browser_direct_copies().await;
    feedback_tests::run().await;
    geometry_tests::canvas_content_coordinates_through_com();
    clamped_drawing_buffer_uses_physical_coordinates();
    drawable_loss_keeps_render_diagnostics();
    restoration_requires_a_fresh_driver().await;
    explicit_finish_latches_webgl_loss().await;
    buffer_publication_requires_live_storage();
    crate::platform::extent_tests::run();
    crate::platform::extent_tests::run_window_depth().await;
    let _scale = geometry_tests::double_density();
    let document = web_sys::window().unwrap().document().unwrap();
    let canvas = document.create_element("canvas").unwrap().dyn_into::<HtmlCanvasElement>().unwrap();
    canvas.set_width(200);
    canvas.set_height(200);
    canvas.style().set_css_text("width:100px;height:100px");
    document.body().unwrap().append_child(&canvas).unwrap();
    let mut gpu = crate::platform::window::attach_canvas(&PlatformObject::new(), &canvas)
        .unwrap()
        .take_device()
        .into_result()
        .unwrap();
    let presentation_surface = gpu.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let host = BrowserInputHost::new(&canvas, gpu.extent(presentation_surface.as_com_ref()).into_result().unwrap()).unwrap();
    canvas.focus().unwrap();
    host.synchronize(&canvas, Some(Rect { x: 10, y: 10, width: 80, height: 20 })).unwrap();
    assert_eq!(document.active_element(), Some(host.text.clone().into()));
    exercise(host.text.unchecked_ref(), "compose-start");
    assert!(host.drain().is_empty(), "preedit and its Enter key must stay browser-owned");
    exercise(host.text.unchecked_ref(), "compose-end");
    assert!(matches!(host.drain().as_slice(), [PendingInput::Event { event: UiInput::Text, text }] if text.as_ref() == "日本"));
    exercise(host.text.unchecked_ref(), "paste");
    assert!(matches!(host.drain().as_slice(), [PendingInput::Event { event: UiInput::Text, text }] if text.as_ref() == "é\n pasted"));
    exercise(host.text.unchecked_ref(), "key");
    assert!(matches!(host.drain().as_slice(), [PendingInput::Event { event: UiInput::Key(event), .. }] if event.key == KeyCode::Character(u32::from('F'))));
    let extent = gpu.extent(presentation_surface.as_com_ref()).into_result().unwrap();
    let coordinates = CanvasCoordinates::observe(&canvas, &extent).unwrap().unwrap();
    assert_eq!(coordinates.scale, [2., 2.]);
    exercise(canvas.unchecked_ref(), "wheel");
    let wheel = host.drain();
    assert!(
        matches!(
            wheel.as_slice(),
            [
                PendingInput::Event {
                    event: UiInput::Scroll(Point { x: 0, y: 1 }),
                    ..
                },
                PendingInput::Event {
                    event: UiInput::Scroll(Point { x: 0, y: 1 }),
                    ..
                }
            ]
        ),
        "wheel events: {:?}",
        wheel
            .iter()
            .map(|e| match e {
                PendingInput::Event { event, .. } => Some(event),
                _ => None,
            })
            .collect::<Vec<_>>()
    );

    exercise(canvas.unchecked_ref(), "down");
    assert!(matches!(
        host.drain().as_slice(),
        [
            PendingInput::Event { event: UiInput::Pointer(_), .. },
            PendingInput::Event { event: UiInput::Down { .. }, .. }
        ]
    ));
    exercise(canvas.unchecked_ref(), "foreign-leave");
    assert!(host.drain().is_empty());
    exercise(canvas.unchecked_ref(), "leave");
    assert!(matches!(host.drain().as_slice(), [PendingInput::Event { event: UiInput::PointerLeft, .. }]));
    exercise(canvas.unchecked_ref(), "chord");
    assert!(matches!(
        host.drain().as_slice(),
        [
            PendingInput::Event { event: UiInput::Pointer(_), .. },
            PendingInput::Event {
                event: UiInput::Down { buttons: 2, .. },
                ..
            }
        ]
    ));
    exercise(canvas.unchecked_ref(), "up");
    assert!(matches!(
        host.drain().as_slice(),
        [
            PendingInput::Event { event: UiInput::Pointer(_), .. },
            PendingInput::Event {
                event: UiInput::Up { buttons: 1, .. },
                ..
            },
            PendingInput::Event {
                event: UiInput::Up { buttons: 2, .. },
                ..
            }
        ]
    ));
    exercise(canvas.unchecked_ref(), "down");
    host.drain();
    exercise(canvas.unchecked_ref(), "cancel");
    assert!(matches!(host.drain().as_slice(), [PendingInput::Event { event: UiInput::Cancel, .. }]));

    // Holding the queue here verifies teardown removes the actual registrations, not just handles.
    let queue = host.queue.clone();
    let text = host.text.clone();
    drop(host);
    assert!(text.parent_node().is_none());
    exercise(canvas.unchecked_ref(), "key");
    assert!(queue.borrow_mut().events.pop().is_none());
    canvas.remove();
}

/// Supplied HTML elements stay with the page on rollback, detachment
/// and teardown. Release the lost generation before reattaching.
async fn supplied_canvas() {
    use crate::platform::window::{attach_canvas, requirements};
    use crate::render::backend::abi::DrawableRequest;
    let root = PlatformObject::new();
    assert_eq!(requirements(&root).unwrap(), DrawableRequest::WebGl2);
    let document = web_sys::window().unwrap().document().unwrap();
    let canvas = document.create_element("canvas").unwrap().dyn_into::<HtmlCanvasElement>().unwrap();
    canvas.style().set_css_text("width:24px;height:16px");
    document.body().unwrap().append_child(&canvas).unwrap();
    let attach = || attach_canvas(&root, &canvas).unwrap();
    let busy = || assert_eq!(attach().take_device().into_result().err(), Some(PLATFORM_E_BUSY));
    let unused = attach();
    check_outcome(&unused, "canvas").unwrap();
    busy();
    drop(unused);
    assert!(canvas.is_connected());
    let mut endpoint = attach().take_device().into_result().unwrap();
    busy();
    let original = endpoint.driver_identity().into_result().unwrap();
    let presentation_surface = endpoint.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let initial = endpoint.synchronize_size(presentation_surface.as_com_ref()).into_result().unwrap();
    canvas.style().set_css_text("width:48px;height:16px");
    let size = endpoint.synchronize_size(presentation_surface.as_com_ref()).into_result().unwrap();
    assert!(size.width > initial.width);
    let stream: ComArc<IRenderStreamAbi> = ComArc::new(SurfaceBlocks { blocks: Vec::new() });
    endpoint
        .render_window(
            presentation_surface.as_com_ref(),
            RenderInfo {
                size,
                clear: 0xff00ff00,
                block_count: 0,
                invocation: 1,
            },
            stream.as_com_ref(),
        )
        .unwrap();
    wasm_bindgen_futures::JsFuture::from(restore_test_context(&canvas, false)).await.unwrap();
    assert_eq!(endpoint.synchronize_size(presentation_surface.as_com_ref()), ComResult::Err(RENDER_E_BACKEND));
    busy();
    drop((presentation_surface, endpoint));
    let fresh = attach().take_device().into_result().unwrap();
    assert_ne!(identity(&original), identity(&fresh.driver_identity().into_result().unwrap()));
    busy();
    drop(fresh);
    assert!(canvas.is_connected());
    canvas.remove();
}

#[wasm_bindgen(inline_js = r#"
export function observe_transfers(gl) {
    const names = ["copyBufferSubData", "texSubImage2D", "copyTexSubImage2D", "readPixels"];
    const calls = [];
    let result;
    for (const name of names) {
        const call = gl[name];
        gl[name] = function(...args) {
            calls.push(name);
            if (name === "readPixels") result = gl.getParameter(gl.PIXEL_PACK_BUFFER_BINDING);
            return call.apply(this, args);
        };
    }
    return () => {
        for (const name of names) delete gl[name];
        if (calls.join() !== names.join() || !result) throw new Error("unexpected copies " + calls);
        const bytes = new Uint8Array(16);
        const saved = gl.getParameter(gl.PIXEL_PACK_BUFFER_BINDING);
        gl.bindBuffer(gl.PIXEL_PACK_BUFFER, result);
        gl.getBufferSubData(gl.PIXEL_PACK_BUFFER, 0, bytes);
        gl.bindBuffer(gl.PIXEL_PACK_BUFFER, saved);
        return bytes;
    };
}
"#)]
extern "C" {
    /// Read the actual pack allocation after the asynchronous fence signals.
    fn observe_transfers(gl: &web_sys::WebGl2RenderingContext) -> js_sys::Function;
}

/// Check actual WebGL copies with foreign bindings and non-default row lengths.
async fn browser_direct_copies() {
    use neocogi_com_sdk::{ComOption, NcCopyFromBufferOffset};
    use web_sys::WebGl2RenderingContext as Gl;
    let size = Size { width: 2, height: 2 };
    let mut object = PlatformObject::new().window("WebGL transfers", size).unwrap();
    let gl = object.parts.window.get_context("webgl2").unwrap().unwrap().dyn_into::<Gl>().unwrap();
    let device = &mut object.device;
    let data: [u8; 16] = std::array::from_fn(|i| (i * 13 + 7) as u8);
    let input = device.append_buffer(GpuBufferUsage::NONE, NcCopyFromBufferOffset::new(0, &data)).into_result().unwrap();
    let buffer = GpuBufferDesc { usage: GpuBufferUsage::NONE, byte_len: 16 };
    let mut src = device.create_writable_buffer(buffer).into_result().unwrap();
    let mut dst = device.create_writable_buffer(buffer).into_result().unwrap();
    let image = GpuTextureDesc {
        usage: GpuTextureUsage::COPY_SRC | GpuTextureUsage::COPY_DST,
        ..GpuTextureDesc::sampled_2d(size, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Device)
    };
    let mut a = device.create_texture(image, ComOption::None).into_result().unwrap();
    let mut b = device.create_texture(image, ComOption::None).into_result().unwrap();
    let region = GpuTextureRegion { x: 0, y: 0, z: 0, mip: 0, width: 2, height: 2, depth: 1 };
    let layout = GpuImageLayout::tightly_packed(8, 2).unwrap();
    let foreign = gl.create_buffer().unwrap();
    let framebuffer = gl.create_framebuffer().unwrap();
    let texture = gl.create_texture().unwrap();
    gl.bind_framebuffer(Gl::READ_FRAMEBUFFER, Some(&framebuffer));
    gl.bind_texture(Gl::TEXTURE_2D, Some(&texture));
    for target in [Gl::PIXEL_UNPACK_BUFFER, Gl::PIXEL_PACK_BUFFER, Gl::COPY_READ_BUFFER, Gl::COPY_WRITE_BUFFER] {
        gl.bind_buffer(target, Some(&foreign));
    }
    gl.pixel_storei(Gl::PACK_ROW_LENGTH, 7);
    gl.pixel_storei(Gl::UNPACK_ROW_LENGTH, 9);
    assert_eq!(gl.get_error(), Gl::NO_ERROR);
    let finish = observe_transfers(&gl);
    for linear in [true, false] {
        let mut queue = device.query_mut::<IRenderTransferAbi>().unwrap();
        let proof = if linear {
            queue.copy_buffer_result(input.query_ref::<IGpuBufferAbi>().unwrap(), src.as_com_mut(), GpuBufferCopy { src_offset: 0, dst_offset: 0, byte_len: 16 }).into_result().unwrap()
        } else {
            let unpack = queue.copy_buffer_to_texture_result(src.query_ref::<IGpuBufferAbi>().unwrap(), layout, a.as_com_mut(), region).into_result().unwrap();
            let copy = queue.copy_texture_result(a.as_com_ref(), b.as_com_mut(), GpuTextureCopy { src: region, dst: region }).into_result().unwrap();
            assert!(unpack.accepted().into_result().unwrap() && copy.accepted().into_result().unwrap());
            queue.copy_texture_to_buffer_result(b.as_com_ref(), region, dst.as_com_mut(), layout).into_result().unwrap()
        };
        let mut completion = device.query_mut::<IRenderCompletionAbi>().unwrap();
        for attempt in 0..200 {
            match completion.poll(proof.as_com_ref()).into_result().unwrap() {
                GpuCompletion::Complete => break,
                GpuCompletion::Pending if attempt < 199 => wasm_bindgen_futures::JsFuture::from(next_test_task()).await.unwrap(),
                state => panic!("WebGL transfer did not complete: {state:?}"),
            };
        }
    }
    for name in [Gl::PIXEL_UNPACK_BUFFER_BINDING, Gl::PIXEL_PACK_BUFFER_BINDING, Gl::COPY_READ_BUFFER_BINDING, Gl::COPY_WRITE_BUFFER_BINDING] {
        assert_eq!(gl.get_parameter(name).unwrap(), JsValue::from(foreign.clone()));
    }
    assert_eq!(gl.get_parameter(Gl::READ_FRAMEBUFFER_BINDING).unwrap(), JsValue::from(framebuffer.clone()));
    assert_eq!(gl.get_parameter(Gl::TEXTURE_BINDING_2D).unwrap(), JsValue::from(texture.clone()));
    assert_eq!(gl.get_parameter(Gl::PACK_ROW_LENGTH).unwrap(), JsValue::from(7));
    assert_eq!(gl.get_parameter(Gl::UNPACK_ROW_LENGTH).unwrap(), JsValue::from(9));
    let bytes = finish.call0(&JsValue::NULL).unwrap();
    assert_eq!(js_sys::Uint8Array::new(&bytes).to_vec(), data);

    // The public read must preserve every application binding both at
    // issue and when getBufferSubData resolves the signalled snapshot.
    let check_bindings = || {
        for name in [Gl::PIXEL_PACK_BUFFER_BINDING, Gl::COPY_READ_BUFFER_BINDING, Gl::COPY_WRITE_BUFFER_BINDING] {
            assert_eq!(gl.get_parameter(name).unwrap(), JsValue::from(foreign.clone()));
        }
    };
    let read = device.query_mut::<IRenderTransferAbi>().unwrap()
        .read_writable_buffer_result(dst.as_com_ref(), GpuBufferRange { offset: 3, byte_len: 13 }).into_result().unwrap();
    drop(dst);
    check_bindings();
    let mut completion = device.query_mut::<IRenderCompletionAbi>().unwrap();
    for attempt in 0..200 {
        match completion.poll(read.as_com_ref()).into_result().unwrap() {
            GpuCompletion::Complete => break,
            GpuCompletion::Pending if attempt < 199 => wasm_bindgen_futures::JsFuture::from(next_test_task()).await.unwrap(),
            state => panic!("WebGL buffer snapshot did not complete: {state:?}"),
        };
    }
    let mut out = neocogi_com_sdk::NcOutputBuffer::new();
    completion.readback(read.as_com_ref(), out.output(0, 13)).into_result().unwrap();
    assert_eq!(out.as_slice(), &data[3..]);
    check_bindings();
    // The mixed array path must work in one turn without a BUSY retry.
    let issue = neocogi_platform::gpu::testing::transfers::rectangles(device);
    let reads = issue(&mut device.query_mut::<IRenderTransferAbi>().unwrap());
    for (read, expected) in reads {
        let mut completion = device.query_mut::<IRenderCompletionAbi>().unwrap();
        for attempt in 0..200 {
            match completion.poll(read.as_com_ref()).into_result().unwrap() {
                GpuCompletion::Complete => break,
                GpuCompletion::Pending if attempt < 199 => wasm_bindgen_futures::JsFuture::from(next_test_task()).await.unwrap(),
                state => panic!("WebGL image snapshot did not complete: {state:?}"),
            };
        }
        let mut out = neocogi_com_sdk::NcOutputBuffer::new();
        completion.readback(read.as_com_ref(), out.output(0, expected.len())).into_result().unwrap();
        assert_eq!(out.as_slice(), expected);
        check_bindings();
    }
    gl.delete_framebuffer(Some(&framebuffer));
    gl.delete_texture(Some(&texture));
    gl.delete_buffer(Some(&foreign));
    assert_eq!(gl.get_error(), Gl::NO_ERROR);
}
