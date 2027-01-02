//! Native and WebGL drawable changes between recording and submission.
use super::*;
use glow::HasContext;
use neocogi_com_sdk::ComBox;

/// Reads exactly the admitted current physical allocation, with bottom-up GL row ordering.
fn pixels(gl: &glow::Context, size: Size) -> Vec<[u8; 4]> {
    let mut pixels = vec![0; size.width as usize * size.height as usize * 4];
    // SAFETY: The window/context are live and current; initialized RGBA storage covers
    // the full actual extent just observed through the production public size query.
    unsafe {
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
        gl.read_pixels(
            0,
            0,
            size.width,
            size.height,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut pixels)),
        );
        assert_eq!(gl.get_error(), glow::NO_ERROR);
    }
    pixels.as_chunks::<4>().0.to_vec()
}

/// Native acceptance captures before swap, whose backbuffer contents may subsequently be discarded.
/// Browser calls read synchronously before yielding, while the same canvas contents remain available.
fn rendered_pixels(probe: &testing::NativeProbe, device: &mut ComBox<IRenderDeviceAbi>) -> Vec<[u8; 4]> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        probe.pixels(device.as_com_mut()).unwrap().as_chunks::<4>().0.to_vec()
    }
    #[cfg(target_arch = "wasm32")]
    {
        let drawable = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
        let size = device.extent(drawable.as_com_ref()).into_result().unwrap().size().into_result().unwrap();
        pixels(probe.local(device.as_com_mut()).unwrap().physical().dispatch(), size)
    }
}

/// Growth, shrinkage and unchanged queries cross the real callback boundary on both GL hosts.
pub(super) fn run() {
    // Also resize inside an explicit captured pass. Its rejected receipt
    // must never expose pixels or an accepted completion.
    let cases = [
        ((8, 8), (16, 8)),
        ((16, 8), (8, 8)),
        ((8, 8), (8, 16)),
        ((8, 16), (8, 8)),
        ((8, 8), (16, 16)),
        ((16, 16), (8, 8)),
        ((8, 8), (8, 8)),
    ];
    for ((from, to), explicit) in cases.into_iter().map(|pair| (pair, false)).chain([(cases[0], true)]) {
        let requested = Size { width: to.0, height: to.1 };
        let mut object = PlatformObject::new()
            .window("drawable callback admission", Size { width: from.0, height: from.1 })
            .unwrap();
        #[cfg(target_arch = "wasm32")]
        let native = object.parts.window.clone();
        #[cfg(not(target_arch = "wasm32"))]
        let native = object.sdl().window.clone();
        let device = &mut object.device;
        // SAFETY: this fixture called the built-in constructor in this binary.
        let probe = unsafe { testing::NativeProbe::observe(device) };
        #[cfg(target_arch = "wasm32")]
        native.style().set_css_text(&format!("width:{}px;height:{}px", from.0, from.1));
        let core = probe.local(device.as_com_mut()).unwrap().physical().clone();
        let gl = core.dispatch().clone();
        let drawable = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
        let window = device.extent(drawable.as_com_ref()).into_result().unwrap();
        let before = device.synchronize_size(drawable.as_com_ref()).into_result().unwrap();
        let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
        let mut commands = device.begin_pass(surface.as_com_ref(), before).into_result().unwrap();
        let bounds = Rect { x: 0, y: 0, width: 4, height: 4 };
        device
            .set_view_root(commands.as_com_mut(), RenderViewRoot { local: bounds, target: bounds })
            .into_result()
            .unwrap();
        device.clear_color(commands.as_com_mut(), 0xff0000ff).into_result().unwrap();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut native = native;
            native.set_size(requested.width as u32, requested.height as u32).unwrap();
        }
        #[cfg(target_arch = "wasm32")]
        {
            native
                .style()
                .set_css_text(&format!("width:{}px;height:{}px", requested.width, requested.height));
            crate::platform::browser::resize(&native).unwrap();
        }
        core.current().unwrap();
        // SAFETY: The live window owns the current context. Initialize the
        // new backing to detect any unintended write on a rejected submission.
        unsafe {
            gl.disable(glow::SCISSOR_TEST);
            gl.color_mask(true, true, true, true);
            gl.clear_color(0., 1., 0., 1.);
            gl.clear(glow::COLOR_BUFFER_BIT);
            assert_eq!(gl.get_error(), glow::NO_ERROR);
        }
        let result = if explicit {
            let pass = GpuPassInfo::window([1.; 4]);
            let rect = Rect { x: 0, y: 0, width: 1, height: 1 };
            let work = device
                .submit_window_result(commands.as_com_mut(), pass, Some(rect).into())
                .into_result()
                .unwrap();
            assert_eq!(
                device.query_mut::<IRenderCompletionAbi>().unwrap().poll(work.as_com_ref()).into_result(),
                Err(RENDER_E_OWNER)
            );
            check_outcome(&work, "explicit window")
        } else {
            device.render_window(commands.as_com_mut(), 0xffff0000)
        };
        let after = window.size().into_result().unwrap();
        assert_eq!(device.surface_size(surface.as_com_ref()).into_result().unwrap(), after);
        // SDL's offscreen driver can expose a larger requested extent before its fixed
        // pbuffer grows. Check its common old/new rectangle; WebGL checks the entire new backing.
        let preserved = if cfg!(target_arch = "wasm32") {
            after
        } else {
            Size {
                width: before.width.min(after.width),
                height: before.height.min(after.height),
            }
        };
        let retained_error = if from != to {
            assert_ne!(before, after);
            let error = result.unwrap_err();
            assert_eq!(error.status, RENDER_E_WINDOW_RETRY);
            let diagnostic = error.message.clone();
            assert!(
                pixels(&gl, preserved).iter().all(|pixel| *pixel == [0, 255, 0, 255]),
                "rejected submission cleared/drew over callback pixels"
            );
            let mut retry = device.begin_pass(drawable.as_com_ref(), before).into_result().unwrap();
            assert_eq!(device.render_window(retry.as_com_mut(), 0xffff0000).unwrap_err().status, RENDER_E_WINDOW_RETRY);
            Some((error, diagnostic))
        } else {
            result.unwrap();
            for (index, pixel) in rendered_pixels(&probe, device).into_iter().enumerate() {
                let x = index % after.width as usize;
                let y = index / after.width as usize;
                assert_eq!(
                    pixel,
                    if x < 4 && y >= after.height as usize - 4 {
                        [255, 0, 0, 255]
                    } else {
                        [0, 0, 255, 255]
                    }
                );
            }
            None
        };
        let mut fresh = device.begin_pass(drawable.as_com_ref(), after).into_result().unwrap();
        device.render_window(fresh.as_com_mut(), 0xffff0000).unwrap();
        let recovered = rendered_pixels(&probe, device);
        for y in 0..preserved.height as usize {
            for x in 0..preserved.width as usize {
                assert_eq!(recovered[y * after.width as usize + x], [0, 0, 255, 255]);
            }
        }
        if let Some((error, diagnostic)) = retained_error {
            assert_eq!(error.message, diagnostic);
        }
    }
}

/// Serializes native SDL ownership and runs exactly the same COM/pixel cases as browser acceptance.
#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
#[ignore = "requires SDL GL; run with SDL_VIDEODRIVER=offscreen"]
fn callback_drawable_changes_reject_before_native_clear_and_recover() {
    let _session = super::tests::native_session();
    run();
}

/// Three independent contributors to one window pass.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Layer {
    /// Fill the viewport and write a near depth.
    Near,
    /// Paint a clipped rectangle without testing or updating depth.
    Overlay,
    /// Pass only where the near depth was absent or erased.
    Far,
}

/// Seal one real GLES/WebGL draw without any regional depth clear.
fn depth_layer(host: &mut IRenderDeviceWrapper, surface: &ComArc<IRenderSurfaceAbi>, size: Size, layer: Layer, view: &mut ComBox<IRenderPassAbi>) {
    use neocogi_platform::render::source::{Bytes, PipelineDesc};
    let (depth, color, compare) = match layer {
        Layer::Near => ("0.25", "1.0 0.0 0.0 1.0", GpuCompare::Always),
        Layer::Overlay => ("0.75", "0.0 0.0 1.0 1.0", GpuCompare::Always),
        Layer::Far => ("0.5", "0.0 1.0 0.0 1.0", GpuCompare::Less),
    };
    let source = Bytes::source(
        format!(
            r#"(module
      (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
        (let p ((array vec2 3) (vec2 (- 1.0) (- 1.0)) (vec2 3.0 (- 1.0)) (vec2 (- 1.0) 3.0)))
        (return (vec4 (index p i) {depth} 1.0)))
      (fragment fs () (returns vec4 (location 0)) (return (vec4 {color}))))"#
        )
        .into_bytes(),
    );
    let vs = host
        .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fs = host
        .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    let desc = PipelineDesc {
        state: GpuPipelineInfo {
            depth: GpuDepthState {
                compare,
                write: layer == Layer::Near,
                ..Default::default()
            },
            ..Default::default()
        },
        ..Default::default()
    }
    .source()
    .unwrap();
    let pipeline = host
        .create_pipeline(surface.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let bounds = Rect {
        x: 0,
        y: 0,
        width: size.width,
        height: size.height,
    };
    host.set_view_root(view.as_com_mut(), RenderViewRoot { local: bounds, target: bounds })
        .into_result()
        .unwrap();
    if layer == Layer::Overlay {
        let center = Rect {
            x: size.width / 4,
            y: size.height / 4,
            width: size.width / 2,
            height: size.height / 2,
        };
        host.push_clip(view.as_com_mut(), center).into_result().unwrap();
    }
    host.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    host.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    if layer == Layer::Overlay {
        host.pop(view.as_com_mut()).into_result().unwrap();
    }
}

/// Independent views share near depth within a frame. The next frame starts at
/// one even when the last pipeline of the previous frame disabled depth writes.
pub(super) async fn run_window_depth() {
    let mut object = PlatformObject::new()
        .window("window depth initialization", Size { width: 8, height: 8 })
        .unwrap();
    let device = &mut object.device;
    #[cfg(target_arch = "wasm32")]
    object.parts.window.style().set_css_text("width:8px;height:8px");
    // SAFETY: this fixture called the built-in constructor in this binary.
    let probe = unsafe { testing::NativeProbe::observe(device) };
    let drawable = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let size = device.synchronize_size(drawable.as_com_ref()).into_result().unwrap();
    let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let submit = async |layers: &[Layer], device: &mut ComBox<IRenderDeviceAbi>| {
        let draw = || {
            let mut pass = device.begin_pass(surface.as_com_ref(), size).into_result()?;
            for &layer in layers {
                depth_layer(device, &surface, size, layer, &mut pass);
            }
            device.render_window(pass.as_com_mut(), 0xff000000)
        };
        #[cfg(target_arch = "wasm32")]
        super::input::tests::submit_when_ready(draw).await;
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut draw = draw;
            draw().unwrap();
        }
        let pixels = rendered_pixels(&probe, device);
        let center = pixels[(size.height as usize / 2) * size.width as usize + size.width as usize / 2];
        (center, pixels[0])
    };
    use Layer::*;
    let red = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    let blue = [0, 0, 255, 255];
    assert_eq!(submit(&[Near, Far], device).await, (red, red));
    // Clearing depth at a view boundary or writing the overlay depth would
    // make Far turn the center green. The clip must also leave the corner red.
    assert_eq!(submit(&[Near, Overlay, Far], device).await, (blue, red));
    assert_eq!(submit(&[Far], device).await, (green, green));
}

/// Runs through SDL GLES and observes the real backbuffer before swap.
#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
#[ignore = "requires SDL GL; run with SDL_VIDEODRIVER=offscreen"]
fn window_depth_initialization_is_per_frame_through_com() {
    let _session = super::tests::native_session();
    // Native synchronous submission waits for a slot on the calling thread.
    let mut test = std::pin::pin!(run_window_depth());
    assert!(test.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())).is_ready());
}
