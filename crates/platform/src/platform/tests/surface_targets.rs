//! Native COM acceptance for explicit target selection and independently permissioned device.
use neocogi_com_sdk::ComResult;
use super::*;

mod colors;
#[cfg(feature = "wgpu")]
mod creation;

#[com_object(persist = false, interfaces(IRenderStream))]
/// Owns complete sealed contributions until the synchronous renderer consumes their snapshots.
struct Blocks {
    /// Every block was recorded against an authenticated surface.
    blocks: Vec<ComBox<IRenderViewBlockAbi>>,
}
impl IRenderStream for Blocks {
    /// Return a block borrowed from the stream's `ComBox`.
    fn view(&self, _: u64, index: u32) -> ComResult<neocogi_com_sdk::ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        self.blocks.get(index as usize).map(ComBox::as_com_ref).ok_or(NC_E_INVALID_ARG).into()
    }
}

/// An in-crate driver fixture. Its window owns the private execution box
/// throughout all white-box storage and backend assertions.
struct Fixture {
    /// The complete built-in window.
    window: WindowObject,
    /// Observation never extends the device lifetime.
    probe: testing::NativeProbe,
}
fn window() -> Fixture {
    let mut window = PlatformObject::new().window("explicit surface target", SIZE).unwrap();
    // SAFETY: this direct constructor uses the selected in-process backend.
    let probe = unsafe { testing::NativeProbe::observe(&mut window.device) };
    Fixture { window, probe }
}

/// Even a device with no recorded work owns three idle native stores.
#[test]
#[ignore = "requires a native graphics window"]
fn append_buffers_are_reserved_at_device_creation() {
    let _session = native_session();
    let mut fixture = window();
    let limits = fixture.window.device.capabilities().into_result().unwrap().limits().into_result().unwrap();
    assert_eq!((limits.append_buffers, limits.max_graphics_submissions_in_flight), (3, 2));
    let device = fixture.probe.local(fixture.window.device.as_com_mut()).unwrap();
    assert_eq!(device.reserved_appends(), limits.append_buffers as usize);
}

#[cfg(feature = "glow")]
/// Acceptance coordinates are top-left; the GL readback rows are bottom-up.
fn pixel(device: &mut ComBox<IRenderDeviceAbi>, probe: &crate::platform::testing::NativeProbe, x: usize, y: usize) -> [u8; 4] {
    let pixels = probe.pixels(device.as_com_mut()).unwrap();
    let offset = ((SIZE.height as usize - 1 - y) * SIZE.width as usize + x) * 4;
    pixels[offset..offset + 4].try_into().unwrap()
}

/// Record a clear clipped to the selected view.
fn clear_block(host: &mut IRenderDeviceWrapper, resources: &ComArc<IRenderSurfaceAbi>, bounds: Rect, rgba: u32) -> ComBox<IRenderViewBlockAbi> {
    let mut frame = host.begin_frame().into_result().unwrap();
    let mut view = host
        .begin_view(frame.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: bounds, target: bounds })
        .into_result()
        .unwrap();
    host.clear_color(view.as_com_mut(), rgba).into_result().unwrap();
    host.end_view(view.as_com_mut()).into_result().unwrap();
    let block = host.take_block(frame.as_com_mut()).into_result().unwrap();
    host.end_frame(frame.as_com_mut()).into_result().unwrap();
    block
}

/// Exact stream owner used by both image submission and the enreleasing window frame.
fn stream(blocks: Vec<ComBox<IRenderViewBlockAbi>>) -> ComArc<IRenderStreamAbi> {
    ComArc::new(Blocks { blocks })
}

/// Sample the published version using ordinary shaders.
fn image_block(host: &mut IRenderDeviceWrapper, resources: &ComArc<IRenderSurfaceAbi>, image: &ComArc<ITextureAbi>) -> ComBox<IRenderViewBlockAbi> {
    image_with_depth(host, resources, image, false)
}

/// The full-screen triangle has depth 0.5. An optional comparison makes
/// the host's initial depth observable independently of regional clears.
fn image_with_depth(
    host: &mut IRenderDeviceWrapper,
    resources: &ComArc<IRenderSurfaceAbi>,
    image: &ComArc<ITextureAbi>,
    compare: bool,
) -> ComBox<IRenderViewBlockAbi> {
    sample_block(host, resources, Sample::Image(image), compare)
}

/// Ordinary snapshots and earlier operations use the same shader.
enum Sample<'a> {
    /// An immutable exported image.
    Image(&'a ComArc<ITextureAbi>),
    /// Stored color zero on an earlier operation.
    Pass(u32, &'a ComArc<IRenderAttachmentAbi>),
}
fn sample_block(host: &mut IRenderDeviceWrapper, resources: &ComArc<IRenderSurfaceAbi>, sample: Sample<'_>, compare: bool) -> ComBox<IRenderViewBlockAbi> {
    use crate::render::abi::{GpuPipelineInfo, GpuDepthState, GpuCompare};
    let sampler = host.create_sampler(GpuSamplerDesc::default()).into_result().unwrap();
    let source = Bytes::source(
        br#"(module
  (texture image fragment 0)
  (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
    (let p ((array vec2 3) (vec2 (- 1.0) (- 1.0)) (vec2 3.0 (- 1.0)) (vec2 (- 1.0) 3.0)))
    (return (vec4 (index p i) 0.5 1.0)))
  (fragment fs ((p vec4 (builtin position))) (returns vec4 (location 0))
    (return (sample image (/ (. p xy) (vec2 64.0 64.0))))))"#
            .to_vec(),
    );
    let vs = host
        .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fs = host
        .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    let description = PipelineDesc {
        state: GpuPipelineInfo {
            depth: GpuDepthState {
                compare: if compare { GpuCompare::Less } else { GpuCompare::Always },
                ..Default::default()
            },
            ..Default::default()
        },
        bindings: vec![GpuShaderBinding {
            stage: GpuShaderStage::Fragment,
            slot: 0,
            kind: GpuBindingKind::SampledTexture(GpuSampledType::FLOAT_2D),
        }],
        ..PipelineDesc::default()
    }
    .source()
    .unwrap();
    let pipeline = host
        .create_pipeline(resources.as_com_ref(), description.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let mut frame = host.begin_frame().into_result().unwrap();
    let bounds = Rect { x: 0, y: 0, width: 64, height: 64 };
    let mut view = host
        .begin_view(frame.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: bounds, target: bounds })
        .into_result()
        .unwrap();
    host.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let imported;
    match sample {
        Sample::Image(image) => {
            imported = host.import_texture(image.as_com_ref()).map_err(|error| error.status).unwrap();
            host.bind_texture(
                view.as_com_mut(),
                GpuShaderStage::Fragment,
                0,
                imported.as_com_ref(),
                Default::default(),
                sampler.as_com_ref(),
            )
            .into_result()
            .unwrap();
        }
        Sample::Pass(producer, attachment) => host
            .bind_pass_texture(
                view.as_com_mut(),
                GpuShaderStage::Fragment,
                0,
                producer,
                GpuAttachmentPoint::Color(0),
                attachment.as_com_ref(),
                Default::default(),
                sampler.as_com_ref(),
            )
            .into_result()
            .unwrap(),
    }
    host.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    host.end_view(view.as_com_mut()).into_result().unwrap();
    let block = host.take_block(frame.as_com_mut()).into_result().unwrap();
    host.end_frame(frame.as_com_mut()).into_result().unwrap();
    block
}

/// Current-framebuffer views share the parent's target and cannot independently acquire/present a frame.
/// A block for an image selects its exact output. A retained old image must still sample its original
/// pixels after another frame publishes a new one. Glow readback checks actual preserved colors.
#[test]
#[ignore = "requires a native display; GL also supports SDL_VIDEODRIVER=offscreen"]
fn framebuffer_views_and_image_targets_select_actual_surfaces_without_ui_roles() {
    let _session = native_session();
    #[cfg(feature = "glow")]
    use crate::platform::window::sdl::gles::SWAPS;
    #[cfg(feature = "glow")]
    let before = SWAPS.get();
    let mut native = window();
    let drawable = native.window.device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let window = native.window.device.extent(drawable.as_com_ref()).into_result().unwrap();
    #[cfg(feature = "glow")]
    let probe = native.probe;
    let device = &mut native.window.device;
    let framebuffer = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    assert_eq!(framebuffer.kind().into_result().unwrap(), RenderSurfaceKind::Framebuffer);
    assert_eq!(
        device.surface_size(framebuffer.as_com_ref(),).into_result().unwrap(),
        window.size().into_result().unwrap()
    );
    assert!(
        framebuffer.query::<IRenderDeviceAbi>().is_err(),
        "the view has no independent frame/presentation authority"
    );
    assert!(matches!(
        device.completed_image(framebuffer.as_com_ref(),),
        ComResult::Err(neocogi_com_sdk::NC_E_NOT_FOUND)
    ));
    assert_eq!(device.resize(framebuffer.as_com_ref(), SIZE), ComResult::Err(NC_E_INVALID_ARG));
    let first = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let second = framebuffer.clone();
    let blocks = stream(vec![
        clear_block(device, &first, Rect { x: 0, y: 0, width: 32, height: 64 }, 0xff0000ff),
        clear_block(device, &second, Rect { x: 8, y: 8, width: 16, height: 16 }, 0xffff0000),
    ]);
    device
        .render_window(
            drawable.as_com_ref(),
            RenderInfo {
                size: SIZE,
                clear: 0xff00ff00,
                invocation: 1,
                block_count: 2,
            },
            blocks.as_com_ref(),
        )
        .map_err(|error| error.status)
        .unwrap();
    #[cfg(feature = "glow")]
    {
        assert_eq!(SWAPS.get(), before + 1);
        assert_eq!(pixel(device, &probe, 4, 32), [255, 0, 0, 255]);
        assert_eq!(pixel(device, &probe, 12, 12), [0, 0, 255, 255]);
        assert_eq!(
            pixel(device, &probe, 50, 32),
            [0, 255, 0, 255],
            "view clears preserve the rest of the enreleasing framebuffer"
        );
    }
    let released = framebuffer.downgrade();
    drop((framebuffer, second));
    assert!(
        released.upgrade().unwrap().is_none(),
        "sealed commands must not keep public surface registrations alive"
    );

    let extent = Size { width: 32, height: 32 };
    let image = device.create_surface(RenderSurfaceDesc::Image(extent)).into_result().unwrap();
    assert_eq!(image.kind().into_result().unwrap(), RenderSurfaceKind::Image);
    assert!(matches!(
        device.completed_image(image.as_com_ref(),),
        ComResult::Err(neocogi_com_sdk::NC_E_NOT_FOUND)
    ));
    let image_blocks = stream(vec![
        clear_block(device, &image, Rect { x: 0, y: 0, width: 16, height: 32 }, 0xff0000ff),
        clear_block(device, &image, Rect { x: 4, y: 4, width: 8, height: 8 }, 0xffff0000),
    ]);
    device
        .render_image(
            image.as_com_ref(),
            RenderInfo {
                size: extent,
                clear: 0xff00ff00,
                invocation: 2,
                block_count: 2,
            },
            image_blocks.as_com_ref(),
        )
        .map_err(|error| error.status)
        .unwrap();
    let old = device.completed_image(image.as_com_ref()).into_result().unwrap();
    // Descriptor rejection uses the shared InvalidArg mapping before any output allocation.
    // A failed resize must preserve both committed dimensions and the last immutable image.
    let oversized = Size { width: 32768, height: 16384 };
    assert_eq!(
        device.create_surface(RenderSurfaceDesc::Image(oversized)).into_result().err(),
        Some(NC_E_INVALID_ARG)
    );
    assert_eq!(device.resize(image.as_com_ref(), oversized), ComResult::Err(NC_E_INVALID_ARG));
    assert_eq!(device.surface_size(image.as_com_ref(),).into_result().unwrap(), extent);
    assert_eq!(identity(&device.completed_image(image.as_com_ref(),).into_result().unwrap()), identity(&old));

    let capture = |device: &mut ComBox<IRenderDeviceAbi>| {
        use crate::render::abi::*;
        device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .read_pixels_result(
                image.as_com_ref(),
                GpuAttachmentPoint::Color(0),
                Rect { x: 6, y: 6, width: 1, height: 1 },
                GpuImageLayout::tightly_packed(4, 1).unwrap(),
            )
            .into_result()
            .unwrap()
    };
    let original = capture(device);
    let old_identity = identity(&old);
    // Identical size and device cannot substitute a different image.
    let other = device.create_surface(RenderSurfaceDesc::Image(extent)).into_result().unwrap();
    assert_eq!(
        device
            .render_image(
                other.as_com_ref(),
                RenderInfo {
                    size: extent,
                    clear: 0xff000000,
                    invocation: 3,
                    block_count: 2
                },
                image_blocks.as_com_ref()
            )
            .map_err(|error| error.status),
        Err(RENDER_E_OWNER)
    );
    assert!(matches!(
        device.completed_image(other.as_com_ref(),),
        ComResult::Err(neocogi_com_sdk::NC_E_NOT_FOUND)
    ));
    assert_eq!(
        device
            .render_window(
                drawable.as_com_ref(),
                RenderInfo {
                    size: SIZE,
                    clear: 0xff000000,
                    invocation: 4,
                    block_count: 2
                },
                image_blocks.as_com_ref()
            )
            .map_err(|error| error.status),
        Err(RENDER_E_OWNER)
    );
    // Neither successful offscreen rendering nor rejected window
    // preparation may present the default framebuffer.
    #[cfg(feature = "glow")]
    assert_eq!(SWAPS.get(), before + 1);
    device
        .render_image(
            image.as_com_ref(),
            RenderInfo {
                size: extent,
                clear: 0xff00ffff,
                invocation: 5,
                block_count: 0,
            },
            stream(Vec::new()).as_com_ref(),
        )
        .map_err(|error| error.status)
        .unwrap();
    assert_ne!(old_identity, identity(&device.completed_image(image.as_com_ref(),).into_result().unwrap()));
    assert_eq!(old.size().into_result().unwrap(), extent);
    let picture = stream(vec![image_block(device, &first, &old)]);
    device
        .render_window(
            drawable.as_com_ref(),
            RenderInfo {
                size: SIZE,
                clear: 0xff000000,
                invocation: 6,
                block_count: 1,
            },
            picture.as_com_ref(),
        )
        .map_err(|error| error.status)
        .unwrap();
    #[cfg(feature = "glow")]
    {
        assert_eq!(pixel(device, &probe, 4, 32), [255, 0, 0, 255]);
        assert_eq!(pixel(device, &probe, 12, 12), [0, 0, 255, 255]);
        assert_eq!(
            pixel(device, &probe, 50, 32),
            [0, 255, 0, 255],
            "the previous immutable image survives a later yellow image render"
        );
    }
    device.resize(image.as_com_ref(), Size { width: 16, height: 16 }).into_result().unwrap();
    {
        use crate::render::abi::*;
        assert_eq!(capture(device).status().into_result(), Ok(RENDER_E_STATE.code()));
        let mut completion = device.query_mut::<IRenderCompletionAbi>().unwrap();
        assert_eq!(completion.wait(original.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
        let mut output = neocogi_com_sdk::NcOutputBuffer::new();
        completion.readback(original.as_com_ref(), output.output(0, 4)).into_result().unwrap();
        assert_eq!(output.as_slice(), &[0, 0, 255, 255]);
    }
    assert_eq!(old.size().into_result().unwrap(), extent);
    assert_eq!(
        device.completed_image(image.as_com_ref(),).into_result().unwrap().size().into_result().unwrap(),
        extent
    );
}

#[com_object(persist = false, interfaces(IRenderSurface))]
/// A foreign surface can report the real driver token without being a target created by that driver.
struct ForgedSurface {
    /// Deliberately copied public metadata must not replace local construction authentication.
    driver: ComArc<IRenderDriverIdentityAbi>,
    /// Metadata access must remain unnecessary, including methods with possible side effects.
    metadata_calls: Rc<Cell<u32>>,
}
impl IRenderSurface for ForgedSurface {
    /// Plausible metadata is available, but successful authentication must never consult it.
    fn kind(&self) -> ComResult<RenderSurfaceKind, NcStatus> {
        self.metadata_calls.set(self.metadata_calls.get() + 1);
        ComResult::Ok(RenderSurfaceKind::Framebuffer)
    }
}
impl IRenderDriverBound for ForgedSurface {
    /// Even a retained exact copy of the local driver token is insufficient authority.
    fn driver_identity(&self) -> ComResult<ComArc<IRenderDriverIdentityAbi>, NcStatus> {
        self.metadata_calls.set(self.metadata_calls.get() + 1);
        ComResult::Ok(self.driver.clone())
    }
}

/// Real COM calls reject forged and other-window surfaces, malformed descriptors and unsupported depth.
/// Both windows share one SDL owner but have distinct devices; public metadata is intentionally plausible.
#[test]
#[ignore = "requires a native display; GL also supports SDL_VIDEODRIVER=offscreen"]
fn begin_view_authenticates_surface_ownership_without_foreign_calls() {
    let _session = native_session();
    let platform = PlatformObject::new();
    let mut _local = platform.window("local surface", SIZE).unwrap();
    let device = &mut _local.device;
    let mut _other = platform.window("other device", SIZE).unwrap();
    let foreign = &mut _other.device;
    let metadata_calls = Rc::new(Cell::new(0));
    let forged: ComArc<IRenderSurfaceAbi> = ComArc::new(ForgedSurface {
        driver: device.driver_identity().into_result().unwrap(),
        metadata_calls: metadata_calls.clone(),
    });
    let other_surface = foreign.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    for invalid in [&forged, &other_surface] {
        let mut frame = device.begin_frame().into_result().unwrap();
        let bounds = Rect { x: 0, y: 0, width: 4, height: 4 };
        let root = RenderViewRoot { local: bounds, target: bounds };
        assert_eq!(
            device.begin_view(frame.as_com_mut(), invalid.as_com_ref(), root).into_result().err(),
            Some(RENDER_E_OWNER)
        );
        device.end_frame(frame.as_com_mut()).into_result().unwrap();
    }
    assert_eq!(metadata_calls.get(), 0, "authentication must not invoke foreign surface metadata");
    for (invalid, expected) in [
        (RenderSurfaceDesc::Image(Size { width: -1, height: 1 }), NC_E_INVALID_ARG),
        (RenderSurfaceDesc::Image(Size { width: 1, height: -1 }), NC_E_INVALID_ARG),
    ] {
        let result = device.create_surface(invalid);
        assert!(
            matches!(result, ComResult::Err(actual) if actual == expected),
            "descriptor {invalid:?}: {result:?}"
        );
    }
    let image = device.create_surface(RenderSurfaceDesc::Image(SIZE)).into_result().unwrap();
    let bounds = Rect { x: 0, y: 0, width: 4, height: 4 };
    for stencil in [false, true] {
        let mut frame = device.begin_frame().into_result().unwrap();
        let root = RenderViewRoot { local: bounds, target: bounds };
        let mut view = device.begin_view(frame.as_com_mut(), image.as_com_ref(), root).into_result().unwrap();
        let result = if stencil {
            device.clear_stencil(view.as_com_mut(), 1, 0)
        } else {
            device.clear_depth(view.as_com_mut(), 1.0)
        };
        assert_eq!(result.into_result(), Err(NC_E_INVALID_ARG));
        device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    }
}

#[com_object(persist = false, interfaces(IRenderStream))]
/// Release an extra surface reference from the final foreign accessor.
struct ReleasingStream {
    /// Real sealed owners survive through synchronous submission and the final admission check.
    blocks: Vec<ComBox<IRenderViewBlockAbi>>,
    /// Taken once without borrowing across the final release.
    release: Cell<Option<ComArc<IRenderSurfaceAbi>>>,
}
impl IRenderStream for ReleasingStream {
    /// Release after the renderer has read the first block.
    fn view(&self, _: u64, index: u32) -> ComResult<neocogi_com_sdk::ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        ComResult::from_fn(|| {
            if index == 1 {
                drop(self.release.take());
            }
            self.blocks.get(index as usize).map(ComBox::as_com_ref).ok_or(NC_E_INVALID_ARG)
        })
    }
}

/// Surface release leaves both captured blocks valid.
#[test]
#[ignore = "requires a native display; GL also supports SDL_VIDEODRIVER=offscreen"]
fn image_submission_survives_surface_reference_release_in_the_last_callback() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let image = device.create_surface(RenderSurfaceDesc::Image(SIZE)).into_result().unwrap();
    let first = image.clone();
    let second = image.clone();
    let bounds = Rect {
        x: 0,
        y: 0,
        width: SIZE.width,
        height: SIZE.height,
    };
    let blocks = vec![
        clear_block(device, &first, bounds, 0xff0000ff),
        clear_block(device, &second, bounds, 0xffff0000),
    ];
    device
        .render_image(image.as_com_ref(), RenderInfo { block_count: 0, ..info() }, stream(Vec::new()).as_com_ref())
        .map_err(|error| error.status)
        .unwrap();
    let completed = device.completed_image(image.as_com_ref()).into_result().unwrap();
    let source: ComArc<IRenderStreamAbi> = ComArc::new(ReleasingStream { blocks, release: Cell::new(Some(first)) });
    assert_eq!(
        device
            .render_image(image.as_com_ref(), RenderInfo { block_count: 2, ..info() }, source.as_com_ref())
            .map_err(|error| error.status),
        Ok(())
    );
    assert_ne!(
        identity(&completed),
        identity(&device.completed_image(image.as_com_ref(),).into_result().unwrap())
    );
    // A later render can replace that completed image again.
    let valid = stream(vec![clear_block(device, &second, bounds, 0xff00ffff)]);
    device
        .render_image(image.as_com_ref(), info(), valid.as_com_ref())
        .map_err(|error| error.status)
        .unwrap();
    assert_ne!(
        identity(&completed),
        identity(&device.completed_image(image.as_com_ref(),).into_result().unwrap())
    );
}

/// The generated COM result returns the first Glow retirement error before replacing any completed pixels.
#[cfg(feature = "glow")]
#[test]
#[ignore = "requires native GL ES3; run with SDL_VIDEODRIVER=offscreen"]
fn glow_image_publication_requires_successful_finish_retirement() {
    use crate::gpu::backends::glow::{WaitOverride, read_image};
    use glow::HasContext;

    let _session = native_session();
    let mut _window = PlatformObject::new().window("COM GL retirement", SIZE).unwrap();
    let device = &mut _window.device;
    // SAFETY: this fixture called the built-in constructor in this binary.
    let probe = unsafe { testing::NativeProbe::observe(device) };
    let core = probe.local(device.as_com_mut()).unwrap().physical().clone();
    let size = Size { width: 4, height: 4 };
    let image = device.create_surface(RenderSurfaceDesc::Image(size)).into_result().unwrap();
    let empty = stream(Vec::new());
    let before = RenderInfo {
        size,
        clear: 0xff332211,
        invocation: 1,
        block_count: 0,
    };
    device.render_image(image.as_com_ref(), before, empty.as_com_ref()).unwrap();
    let previous = device.completed_image(image.as_com_ref()).into_result().unwrap();
    let old_pixels = probe.local(device.as_com_mut()).unwrap().image(previous.as_com_ref()).unwrap();
    core.current().unwrap();
    // SAFETY: The selected context owns the just-submitted image and is still live.
    unsafe { core.dispatch().finish() };
    device.maintain().unwrap();

    let after = RenderInfo {
        clear: 0xff776655,
        invocation: 2,
        ..before
    };
    let draw = crate::gpu::testing::sampled::block(
        device,
        &image,
        Rect { x: 0, y: 0, width: 4, height: 4 },
        Size { width: 1, height: 1 },
        &[255; 4],
    );
    let draws = stream(vec![draw]);
    {
        probe.local(device.as_com_mut()).unwrap().fail_image_registration();
        let waits = WaitOverride::first(glow::TIMEOUT_EXPIRED);
        let error = device
            .render_image(image.as_com_ref(), RenderInfo { block_count: 1, ..after }, draws.as_com_ref())
            .unwrap_err();
        assert_eq!(error.status, neocogi_com_sdk::NC_E_OUT_OF_MEMORY);
        assert_eq!(waits.calls(), 0, "registration failure must precede issue");
        assert_eq!(
            identity(&device.completed_image(image.as_com_ref()).into_result().unwrap()),
            identity(&previous)
        );
    }
    let first_wait = WaitOverride::first(glow::WAIT_FAILED);
    let error = device.render_image(image.as_com_ref(), after, empty.as_com_ref()).unwrap_err();
    assert_eq!(error.status, RENDER_E_BACKEND);
    assert!(error.message.contains("failed to observe graphics completion"));
    assert_eq!(first_wait.calls(), 2, "COM must retire detached state after explicit finish fails");
    drop(first_wait);

    let published = device.completed_image(image.as_com_ref()).into_result().unwrap();
    assert_eq!(identity(&published), identity(&previous));
    assert_eq!(read_image(core.dispatch(), &old_pixels, 4, 4), [17, 34, 51, 255].repeat(16));

    device.render_image(image.as_com_ref(), after, empty.as_com_ref()).unwrap();
    let published = device.completed_image(image.as_com_ref()).into_result().unwrap();
    assert_ne!(identity(&published), identity(&previous));
    let pixels = probe.local(device.as_com_mut()).unwrap().image(published.as_com_ref()).unwrap();
    assert_eq!(read_image(core.dispatch(), &pixels, 4, 4), [85, 102, 119, 255].repeat(16));
    assert_eq!(read_image(core.dispatch(), &old_pixels, 4, 4), [17, 34, 51, 255].repeat(16));
}

/// Exercise the public target, storage and completion projections on one device.
/// Two surfaces may share storage, but a sealed block still selects the surface
/// used during registration. Retain the first image through discard and reuse.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn explicit_passes_keep_their_last_stored_attachment_and_export_snapshots() {
    use crate::{gpu::source::TargetDesc, render::abi::*};
    use neocogi_com_sdk::{ComOption, NC_E_NOT_FOUND, NC_OK};
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let desc = GpuAttachmentDesc::color(SIZE);
    let (attachment, first, second) = {
        let mut targets = device.query_mut::<IRenderTargetsAbi>().unwrap();
        let attachment = targets.create_attachment(desc).into_result().unwrap();
        let source = TargetDesc::color(attachment.clone()).source().unwrap();
        let first = targets.create_target(source.as_com_ref()).into_result().unwrap();
        let second = targets.create_target(source.as_com_ref()).into_result().unwrap();
        (attachment, first, second)
    };
    let resources = first.clone();
    let bounds = Rect {
        x: 0,
        y: 0,
        width: 32,
        height: SIZE.height,
    };
    let blocks = stream(vec![clear_block(device, &resources, bounds, 0xff0000ff)]);
    let empty = stream(vec![]);
    let pass = GpuPassInfo::color(SIZE, 1, 1, [0., 1., 0., 0.5]);
    let submit = |device: &mut ComBox<IRenderDeviceAbi>,
                  target: &ComArc<IRenderSurfaceAbi>,
                  pass: GpuPassInfo,
                  blocks: &ComArc<IRenderStreamAbi>,
                  expected: NcStatus| {
        let work = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .submit_result(target.as_com_ref(), pass, blocks.as_com_ref())
            .into_result()
            .unwrap();
        assert_eq!(work.status().into_result(), Ok(expected.code()));
        let mut completion = device.query_mut::<IRenderCompletionAbi>().unwrap();
        if expected == NC_OK {
            assert_eq!(completion.wait(work.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
        } else {
            assert_eq!(completion.poll(work.as_com_ref()).into_result(), Err(RENDER_E_OWNER));
        }
    };
    let mut load = pass;
    let ComOption::Some(color) = &mut load.colors[0] else { unreachable!() };
    color.load = GpuLoad::Load;
    submit(device, &first, load, &blocks, RENDER_E_STATE);
    submit(device, &first, pass, &blocks, NC_OK);
    submit(device, &second, pass, &blocks, RENDER_E_OWNER);
    // Releasing an extra surface owner in the stream does not revoke either clear.
    let extra = first.clone();
    let releasing: ComArc<IRenderStreamAbi> = ComArc::new(ReleasingStream {
        blocks: vec![
            clear_block(device, &extra, bounds, 0xffff0000),
            clear_block(device, &resources, bounds, 0xff0000ff),
        ],
        release: Cell::new(Some(extra)),
    });
    submit(device, &first, GpuPassInfo { block_count: 2, ..pass }, &releasing, NC_OK);
    drop(releasing);
    let old = {
        let mut targets = device.query_mut::<IRenderTargetsAbi>().unwrap();
        let image = targets.completed_attachment(attachment.as_com_ref()).into_result().unwrap();
        let exported = targets.image_info(image.as_com_ref()).into_result().unwrap();
        assert_eq!(exported.usage, GpuTextureUsage::SAMPLED);
        assert_eq!(exported.size(), SIZE);
        image
    };
    #[cfg(feature = "glow")]
    let read = |device: &mut ComBox<IRenderDeviceAbi>, image: &ComArc<ITextureAbi>| {
        let local = native.probe.local(device.as_com_mut()).unwrap();
        let image = local.image(image.as_com_ref()).unwrap();
        let core = local.physical();
        core.current().unwrap();
        crate::gpu::backends::glow::read_image(core.dispatch(), &image, SIZE.width, SIZE.height)
    };
    #[cfg(feature = "glow")]
    {
        let rgba = read(device, &old);
        assert_eq!(&rgba[..4], &[255, 0, 0, 255]);
        assert_eq!(&rgba[200..204], &[0, 255, 0, 128]);
    }
    // Compare the entire stored target through the public projection on
    // each backend, including the alpha of untouched clear pixels.
    let pixels = |device: &mut ComBox<IRenderDeviceAbi>| {
        let work = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .read_pixels_result(
                first.as_com_ref(),
                GpuAttachmentPoint::Color(0),
                Rect {
                    x: 0,
                    y: 0,
                    width: SIZE.width,
                    height: SIZE.height,
                },
                GpuImageLayout::tightly_packed(SIZE.width as u64 * 4, SIZE.height as u32).unwrap(),
            )
            .into_result()
            .unwrap();
        assert_eq!(work.status().into_result(), Ok(NC_OK.code()));
        let mut completion = device.query_mut::<IRenderCompletionAbi>().unwrap();
        assert_eq!(completion.wait(work.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
        let mut out = neocogi_com_sdk::NcOutputBuffer::new();
        completion
            .readback(work.as_com_ref(), out.output(0, (SIZE.width * SIZE.height * 4) as usize))
            .into_result()
            .unwrap();
        out.into_vec()
    };
    let mut expected: Vec<u8> = (0..SIZE.height)
        .flat_map(|_| (0..SIZE.width).flat_map(|x| if x < 32 { [255, 0, 0, 255] } else { [0, 255, 0, 128] }))
        .collect();
    assert_eq!(pixels(device), expected);
    // Load previous contents through the other target. Replace a small
    // region, leaving the rest of both the clear and the prior draw intact.
    let other = second.clone();
    let edits = stream(vec![clear_block(device, &other, Rect { x: 0, y: 0, width: 2, height: 2 }, 0xffff0000)]);
    submit(device, &second, load, &edits, NC_OK);
    let loaded = device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .completed_attachment(attachment.as_com_ref())
        .into_result()
        .unwrap();
    #[cfg(feature = "glow")]
    {
        let mut expected = read(device, &old);
        assert_eq!(&expected[..4], &[255, 0, 0, 255]);
        for y in 0..2 {
            let offset = y * SIZE.width as usize * 4;
            expected[offset..offset + 8].copy_from_slice(&[0, 0, 255, 255, 0, 0, 255, 255]);
        }
        assert_eq!(read(device, &loaded), expected);
    }
    for y in 0..2 {
        let offset = y * SIZE.width as usize * 4;
        expected[offset..offset + 8].copy_from_slice(&[0, 0, 255, 255, 0, 0, 255, 255]);
    }
    assert_eq!(pixels(device), expected);
    // The old image must be shader-readable again before the very
    // first draw of the pass that copies it into a fresh destination.
    let sample = stream(vec![
        clear_block(device, &resources, bounds, 0xff1f1f1f),
        image_block(device, &resources, &loaded),
    ]);
    submit(device, &first, GpuPassInfo { block_count: 2, ..load }, &sample, NC_OK);
    #[cfg(feature = "glow")]
    {
        let sampled = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .completed_attachment(attachment.as_com_ref())
            .into_result()
            .unwrap();
        assert_eq!(read(device, &sampled), read(device, &loaded));
    }
    assert_eq!(pixels(device), expected);
    drop((sample, other, edits, loaded));
    let solid = GpuPassInfo::color(SIZE, 2, 0, [0., 0., 1., 1.]);
    let mut blank = solid;
    let ComOption::Some(color) = &mut blank.colors[0] else { unreachable!() };
    color.load = GpuLoad::DontCare;
    submit(device, &second, blank, &empty, NC_OK);
    #[cfg(feature = "glow")]
    {
        let image = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .completed_attachment(attachment.as_com_ref())
            .into_result()
            .unwrap();
        assert!(read(device, &image).iter().all(|&v| v == 0));
    }
    assert!(pixels(device).into_iter().all(|v| v == 0));
    let mut discard = solid;
    let ComOption::Some(color) = &mut discard.colors[0] else { unreachable!() };
    color.store = GpuStore::Discard;
    submit(device, &second, discard, &empty, NC_OK);
    assert_eq!(
        device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .completed_attachment(attachment.as_com_ref())
            .into_result()
            .err(),
        Some(NC_E_NOT_FOUND)
    );
    submit(device, &first, load, &blocks, RENDER_E_STATE);
    submit(device, &second, solid, &empty, NC_OK);
    let latest = device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .completed_attachment(attachment.as_com_ref())
        .into_result()
        .unwrap();
    drop((attachment, blocks, resources, second));
    // Selecting a target keeps its storage alive after public handle release.
    submit(device, &first, solid, &empty, NC_OK);
    drop(first);
    let framebuffer = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let resources = framebuffer.clone();
    for (index, image) in [old, latest].iter().enumerate() {
        let picture = stream(vec![image_block(device, &resources, image)]);
        device
            .render_window(
                framebuffer.as_com_ref(),
                RenderInfo {
                    size: SIZE,
                    invocation: 10 + index as u64,
                    clear: 0xff000000,
                    block_count: 1,
                },
                picture.as_com_ref(),
            )
            .map_err(|e| e.status)
            .unwrap();
        #[cfg(feature = "glow")]
        {
            let blue = [0, 0, 255, 255];
            assert_eq!(pixel(device, &native.probe, 4, 32), if index == 0 { [255, 0, 0, 255] } else { blue });
            assert_eq!(pixel(device, &native.probe, 50, 32), if index == 0 { [0, 255, 0, 255] } else { blue });
        }
    }
}

/// Host readback does not grant export rights. Keep one result unobserved
/// through a replacement pass and the release of every public source handle.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn pixel_readback_preserves_the_submitted_rectangle_on_every_backend() {
    use crate::{gpu::source::TargetDesc, render::abi::*};
    use neocogi_com_sdk::{NcOutputBuffer, NC_E_NOT_FOUND, NC_E_OUT_OF_RANGE, NC_OK};
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let mut desc = GpuAttachmentDesc::color(SIZE);
    desc.texture.usage = GpuTextureUsage::RENDER_ATTACHMENT;
    let (attachment, target) = {
        let mut targets = device.query_mut::<IRenderTargetsAbi>().unwrap();
        let attachment = targets.create_attachment(desc).into_result().unwrap();
        let source = TargetDesc::color(attachment.clone()).source().unwrap();
        let target = targets.create_target(source.as_com_ref()).into_result().unwrap();
        (attachment, target)
    };
    let resources = target.clone();
    let bounds = Rect { x: 0, y: 0, width: 6, height: 7 };
    let blocks = stream(vec![clear_block(device, &resources, bounds, 0xff0000ff)]);
    let empty = stream(vec![]);
    let rect = Rect { x: 5, y: 6, width: 2, height: 2 };
    let point = GpuAttachmentPoint::Color(0);
    let layout = GpuImageLayout {
        offset: 3,
        row_bytes: 11,
        slice_bytes: 22,
    };
    let capture = |device: &mut ComBox<IRenderDeviceAbi>, src: &ComArc<IRenderSurfaceAbi>, point, rect, layout, status: NcStatus| {
        let work = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .read_pixels_result(src.as_com_ref(), point, rect, layout)
            .into_result()
            .unwrap();
        assert_eq!(work.status().into_result(), Ok(status.code()));
        work
    };
    let submit = |device: &mut ComBox<IRenderDeviceAbi>, pass, blocks: &ComArc<IRenderStreamAbi>| {
        let work = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .submit_result(target.as_com_ref(), pass, blocks.as_com_ref())
            .into_result()
            .unwrap();
        assert_eq!(work.status().into_result(), Ok(NC_OK.code()));
    };
    let framebuffer = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    capture(device, &framebuffer, point, rect, layout, RENDER_E_UNSUPPORTED);
    capture(device, &target, point, rect, layout, NC_E_NOT_FOUND);
    submit(device, GpuPassInfo::color(SIZE, 1, 1, [0., 1., 0., 0.5]), &blocks);
    assert_eq!(
        device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .completed_attachment(attachment.as_com_ref())
            .into_result()
            .err(),
        Some(RENDER_E_PERMISSION)
    );
    for invalid in [GpuAttachmentPoint::Depth, GpuAttachmentPoint::Color(1)] {
        capture(device, &target, invalid, rect, layout, NC_E_INVALID_ARG);
    }
    capture(device, &target, point, Rect { x: SIZE.width - 1, ..rect }, layout, NC_E_OUT_OF_RANGE);
    capture(device, &target, point, rect, GpuImageLayout { row_bytes: 7, ..layout }, NC_E_INVALID_ARG);
    // Surround the entire issue and map with nondefault pack bindings.
    #[cfg(feature = "glow")]
    {
        use glow::HasContext;
        let core = native.probe.local(device.as_com_mut()).unwrap().physical().clone();
        core.current().unwrap();
        let gl = core.dispatch();
        let names = [glow::PACK_ALIGNMENT, glow::PACK_ROW_LENGTH, glow::PACK_SKIP_ROWS, glow::PACK_SKIP_PIXELS];
        let settings = [8, 17, 2, 3];
        // SAFETY: the test exclusively owns this current context. Leave
        // unrelated pack and framebuffer objects bound during the read.
        let (buffer, fbo) = unsafe {
            let buffer = gl.create_buffer().unwrap();
            let fbo = gl.create_framebuffer().unwrap();
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(buffer));
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(fbo));
            gl.read_buffer(glow::NONE);
            for (name, value) in names.into_iter().zip(settings) {
                gl.pixel_store_i32(name, value);
            }
            (buffer, fbo)
        };
        let work = capture(device, &target, point, rect, layout, NC_OK);
        assert_eq!(
            device
                .query_mut::<IRenderCompletionAbi>()
                .unwrap()
                .wait(work.as_com_ref(), 5_000_000_000)
                .into_result(),
            Ok(GpuCompletion::Complete)
        );
        // SAFETY: same selected generation and live test-owned bindings.
        unsafe {
            assert_eq!(names.map(|name| gl.get_parameter_i32(name)), settings);
            assert_eq!(gl.get_parameter_buffer(glow::PIXEL_PACK_BUFFER_BINDING), Some(buffer));
            assert_eq!(gl.get_parameter_framebuffer(glow::READ_FRAMEBUFFER_BINDING), Some(fbo));
            assert_eq!(gl.get_parameter_i32(glow::READ_BUFFER), glow::NONE as i32);
            gl.delete_buffer(buffer);
            gl.delete_framebuffer(fbo);
            for (name, value) in names.into_iter().zip([4, 0, 0, 0]) {
                gl.pixel_store_i32(name, value);
            }
        }
    }
    let red = capture(device, &target, point, rect, layout, NC_OK);
    let mut bytes = NcOutputBuffer::new();
    assert_eq!(
        device
            .query_mut::<IRenderCompletionAbi>()
            .unwrap()
            .readback(red.as_com_ref(), bytes.output(0, 22))
            .into_result(),
        Err(RENDER_E_BUSY)
    );
    submit(device, GpuPassInfo::color(SIZE, 2, 0, [0., 0., 1., 1.]), &empty);
    let blue = capture(device, &target, point, rect, layout, NC_OK);
    drop(capture(device, &target, point, rect, layout, NC_OK));
    drop((blocks, resources, attachment, target));
    let mut completion = device.query_mut::<IRenderCompletionAbi>().unwrap();
    let mut expected = [0u8; 22];
    for (work, first, rest) in [(&blue, [0, 0, 255, 255], [0, 0, 255, 255]), (&red, [255, 0, 0, 255], [0, 255, 0, 128])] {
        expected[3..7].copy_from_slice(&first);
        for start in [7, 14, 18] {
            expected[start..start + 4].copy_from_slice(&rest);
        }
        assert_eq!(completion.wait(work.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
        assert_eq!(completion.poll(work.as_com_ref()).into_result(), Ok(GpuCompletion::Complete));
        completion.readback(work.as_com_ref(), bytes.output(0, 22)).into_result().unwrap();
        assert_eq!(bytes.as_slice(), expected);
        completion.readback(work.as_com_ref(), bytes.output(4, 13)).into_result().unwrap();
        assert_eq!(bytes.as_slice(), &expected[4..17]);
        assert_eq!(
            completion.readback(work.as_com_ref(), bytes.output(21, 2)).into_result(),
            Err(NC_E_OUT_OF_RANGE)
        );
    }
}

/// Test directed source edges, partial initialization, disjoint copies
/// through aliased surfaces and linear interpolation using real pixels.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn offscreen_blits_preserve_prior_pixels_and_flip_either_axis() {
    use crate::{gpu::source::TargetDesc, render::abi::*};
    use neocogi_com_sdk::{NcOutputBuffer, NC_E_NOT_FOUND, NC_E_OUT_OF_RANGE, NC_OK};
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let two = Size { width: 2, height: 2 };
    let size = Size { width: 8, height: 6 };
    let src = device.create_surface(RenderSurfaceDesc::Image(two)).into_result().unwrap();
    let window = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let resources = src.clone();
    let (dst, alias) = {
        let mut targets = device.query_mut::<IRenderTargetsAbi>().unwrap();
        let mut desc = GpuAttachmentDesc::color(size);
        desc.texture.usage = GpuTextureUsage::RENDER_ATTACHMENT;
        let attachment = targets.create_attachment(desc).into_result().unwrap();
        let source = TargetDesc::color(attachment).source().unwrap();
        (
            targets.create_target(source.as_com_ref()).into_result().unwrap(),
            targets.create_target(source.as_com_ref()).into_result().unwrap(),
        )
    };
    let point = GpuAttachmentPoint::Color(0);
    let check = |device: &mut ComBox<IRenderDeviceAbi>, src: &ComArc<IRenderSurfaceAbi>, dst: &ComArc<IRenderSurfaceAbi>, blit: GpuBlit, expected: NcStatus| {
        let work = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .blit_result(src.as_com_ref(), dst.as_com_ref(), blit)
            .into_result()
            .unwrap();
        assert_eq!(work.status().into_result(), Ok(expected.code()));
        let mut q = device.query_mut::<IRenderCompletionAbi>().unwrap();
        if expected == NC_OK {
            assert_eq!(q.wait(work.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
        } else {
            assert_eq!(q.poll(work.as_com_ref()).into_result(), Err(RENDER_E_OWNER));
        }
    };
    let pixels = |device: &mut ComBox<IRenderDeviceAbi>, target: &ComArc<IRenderSurfaceAbi>, size: Size| {
        let work = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .read_pixels_result(
                target.as_com_ref(),
                point,
                Rect {
                    x: 0,
                    y: 0,
                    width: size.width,
                    height: size.height,
                },
                GpuImageLayout::tightly_packed(size.width as u64 * 4, size.height as u32).unwrap(),
            )
            .into_result()
            .unwrap();
        assert_eq!(work.status().into_result(), Ok(NC_OK.code()));
        let mut completion = device.query_mut::<IRenderCompletionAbi>().unwrap();
        assert_eq!(completion.wait(work.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
        let mut out = NcOutputBuffer::new();
        completion
            .readback(work.as_com_ref(), out.output(0, (size.width * size.height * 4) as usize))
            .into_result()
            .unwrap();
        out.as_slice().as_chunks::<4>().0.to_vec()
    };
    let small = Rect { x: 0, y: 0, width: 2, height: 2 };
    let large = Rect { x: 1, y: 1, width: 4, height: 4 };
    let blit = GpuBlit {
        src: point,
        dst: point,
        src_rect: small,
        dst_rect: large,
        flip_x: false,
        flip_y: false,
        filter: GpuFilter::Nearest,
    };
    check(device, &src, &dst, blit, NC_E_NOT_FOUND);
    let present = |device: &mut ComBox<IRenderDeviceAbi>, source: &ComArc<IRenderSurfaceAbi>, request: GpuBlit, expected: NcStatus| {
        let work = device.blit_window_result(window.as_com_ref(), source.as_com_ref(), request).into_result().unwrap();
        check_window_blit(&work, expected);
        let mut completion = device.query_mut::<IRenderCompletionAbi>().unwrap();
        if expected == NC_OK {
            assert_eq!(completion.wait(work.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
        } else {
            assert_eq!(completion.poll(work.as_com_ref()).into_result(), Err(RENDER_E_OWNER));
        }
    };
    present(device, &src, blit, NC_E_NOT_FOUND);
    present(device, &window, blit, RENDER_E_UNSUPPORTED);
    let colors = [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255], [255, 255, 255, 255]];
    let blocks = stream(
        colors
            .iter()
            .enumerate()
            .map(|(i, &color)| {
                clear_block(
                    device,
                    &resources,
                    Rect {
                        x: i as i32 % 2,
                        y: i as i32 / 2,
                        width: 1,
                        height: 1,
                    },
                    u32::from_le_bytes(color),
                )
            })
            .collect(),
    );
    device
        .render_image(
            src.as_com_ref(),
            RenderInfo {
                size: two,
                block_count: 4,
                invocation: 1,
                clear: 0xff000000,
            },
            blocks.as_com_ref(),
        )
        .unwrap();
    assert_eq!(pixels(device, &src, two), colors);
    let info = device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .target_info(window.as_com_ref())
        .into_result()
        .unwrap();
    assert_eq!(info.window_blit, GpuSupport::Emulated);
    #[cfg(feature = "glow")]
    let before = crate::platform::window::sdl::gles::SWAPS.get();
    present(
        device,
        &src,
        GpuBlit {
            dst_rect: Rect { x: SIZE.width - 1, ..large },
            ..blit
        },
        NC_E_OUT_OF_RANGE,
    );
    present(device, &src, GpuBlit { src: GpuAttachmentPoint::Depth, ..blit }, NC_E_INVALID_ARG);
    #[cfg(feature = "glow")]
    {
        // Native work can outlive a public receipt.
        native.probe.local(device.as_com_mut()).unwrap().reject_next_retirement();
        present(device, &src, blit, RENDER_E_BACKEND);
        assert!(!native.probe.local(device.as_com_mut()).unwrap().has_window_blit_resources());
        assert_eq!(crate::platform::window::sdl::gles::SWAPS.get(), before);
    }
    present(device, &src, blit, NC_OK);

    #[cfg(feature = "glow")]
    assert_eq!(crate::platform::window::sdl::gles::SWAPS.get(), before + 1);
    if info.window_capture != GpuSupport::Unsupported {
        let capture = |device: &mut ComBox<IRenderDeviceAbi>, request: GpuBlit| {
            let crop = Rect { x: 0, y: 0, width: 6, height: 6 };
            let receipt = native
                .probe
                .local(device.as_com_mut())
                .unwrap()
                .capture_window_blit(src.as_com_ref(), request, crop)
                .unwrap();
            check_window_blit(&receipt, NC_OK);
            let mut completion = device.query_mut::<IRenderCompletionAbi>().unwrap();
            assert_eq!(completion.wait(receipt.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
            let mut bytes = NcOutputBuffer::new();
            completion.readback(receipt.as_com_ref(), bytes.output(0, 144)).into_result().unwrap();
            bytes.as_slice().as_chunks::<4>().0.to_vec()
        };
        let neocogi_com_sdk::ComOption::Some(format) = info.presentation else {
            unreachable!()
        };
        let alpha = if matches!(format, GpuTargetFormat::Texture(GpuTextureFormat::Rgb8Unorm | GpuTextureFormat::Rgb8Srgb)) {
            255
        } else {
            0
        };
        for (flip_x, flip_y) in [(false, false), (true, false), (false, true), (true, true)] {
            let pixels = capture(device, GpuBlit { flip_x, flip_y, ..blit });
            for y in 0..6 {
                for x in 0..6 {
                    let expected = if (1..5).contains(&x) && (1..5).contains(&y) {
                        let row = ((y - 1) / 2) ^ usize::from(flip_y);
                        let col = ((x - 1) / 2) ^ usize::from(flip_x);
                        colors[row * 2 + col]
                    } else {
                        [0, 0, 0, alpha]
                    };
                    assert_eq!(pixels[y * 6 + x], expected, "x={x} y={y}, flips {flip_x} {flip_y}");
                }
            }
        }
        let pixels = capture(
            device,
            GpuBlit {
                filter: GpuFilter::Linear,
                dst_rect: Rect { x: 2, y: 1, width: 1, height: 1 },
                ..blit
            },
        );
        let midtone = if matches!(
            format,
            GpuTargetFormat::Bgra8Srgb | GpuTargetFormat::Texture(GpuTextureFormat::Rgba8Srgb | GpuTextureFormat::Rgb8Srgb)
        ) {
            188
        } else {
            128
        };
        assert!(pixels[8][..3].iter().all(|v| v.abs_diff(midtone) <= 1), "{:?}", pixels[8]);
    }
    check(device, &window, &dst, blit, RENDER_E_UNSUPPORTED);
    check(device, &src, &window, blit, RENDER_E_UNSUPPORTED);
    #[cfg(feature = "glow")]
    {
        use glow::HasContext;
        let core = native.probe.local(device.as_com_mut()).unwrap().physical().clone();
        core.current().unwrap();
        let gl = core.dispatch();
        // SAFETY: this test exclusively owns the current context and GL
        // names. Install distinct read/draw state and nontrivial unpack inputs.
        unsafe {
            let read = gl.create_framebuffer().unwrap();
            let draw = gl.create_framebuffer().unwrap();
            let unpack = gl.create_buffer().unwrap();
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(read));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(draw));
            gl.read_buffer(glow::NONE);
            gl.draw_buffers(&[glow::NONE]);
            gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, Some(unpack));
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 11);
            gl.pixel_store_i32(glow::UNPACK_SKIP_PIXELS, 2);
            check(device, &src, &dst, blit, NC_OK);
            assert_eq!(gl.get_parameter_framebuffer(glow::READ_FRAMEBUFFER_BINDING), Some(read));
            assert_eq!(gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING), Some(draw));
            assert_eq!(gl.get_parameter_i32(glow::READ_BUFFER), glow::NONE as i32);
            assert_eq!(gl.get_parameter_i32(glow::DRAW_BUFFER0), glow::NONE as i32);
            assert_eq!(gl.get_parameter_buffer(glow::PIXEL_UNPACK_BUFFER_BINDING), Some(unpack));
            assert_eq!(gl.get_parameter_i32(glow::UNPACK_ROW_LENGTH), 11);
            assert_eq!(gl.get_parameter_i32(glow::UNPACK_SKIP_PIXELS), 2);
            gl.delete_framebuffer(read);
            gl.delete_framebuffer(draw);
            gl.delete_buffer(unpack);
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
            gl.pixel_store_i32(glow::UNPACK_SKIP_PIXELS, 0);
        }
    }
    let mut expected = vec![[0; 4]; 48];
    for (flip_x, flip_y) in [(false, false), (true, false), (false, true), (true, true)] {
        check(device, &src, &dst, GpuBlit { flip_x, flip_y, ..blit }, NC_OK);
        for y in 0..4 {
            for x in 0..4 {
                let col = (x / 2) ^ usize::from(flip_x);
                let row = (y / 2) ^ usize::from(flip_y);
                expected[(y + 1) * 8 + x + 1] = colors[row * 2 + col];
            }
        }
        assert_eq!(pixels(device, &alias, size), expected);
    }
    let copy = GpuBlit {
        src_rect: Rect { x: 1, y: 1, ..small },
        dst_rect: Rect { x: 6, y: 0, ..small },
        ..blit
    };
    check(device, &dst, &alias, GpuBlit { dst_rect: small, ..copy }, NC_E_INVALID_ARG);
    check(device, &dst, &alias, GpuBlit { dst_rect: Rect { x: 7, ..small }, ..copy }, NC_E_OUT_OF_RANGE);
    assert_eq!(pixels(device, &dst, size), expected);
    check(device, &dst, &alias, copy, NC_OK);
    for n in [6, 7, 14, 15] {
        expected[n] = colors[3];
    }
    assert_eq!(pixels(device, &dst, size), expected);
    // A single pixel centered on four different RGB values must average them.
    check(
        device,
        &src,
        &dst,
        GpuBlit {
            filter: GpuFilter::Linear,
            dst_rect: Rect { x: 0, y: 5, width: 1, height: 1 },
            ..blit
        },
        NC_OK,
    );
    // A private attachment can be presented without exporting an image.
    present(device, &dst, blit, NC_OK);
    let actual = pixels(device, &dst, size);
    assert!(actual[40][..3].iter().all(|&v| (127..=128).contains(&v)));
    expected[40] = [actual[40][0], actual[40][1], actual[40][2], 255];
    assert_eq!(actual, expected);
    // A full overwrite in the opposite direction can drop the prior destination.
    check(
        device,
        &alias,
        &src,
        GpuBlit {
            src_rect: large,
            dst_rect: small,
            flip_x: true,
            flip_y: true,
            ..blit
        },
        NC_OK,
    );
    assert_eq!(pixels(device, &src, two), colors);
}

/// Include the owned shader or driver diagnostic if a valid blit fails.
fn check_window_blit(work: &crate::render::abi::IGpuSubmissionWrapper, expected: NcStatus) {
    use crate::render::abi::*;
    if expected == neocogi_com_sdk::NC_OK {
        check_outcome(work, "blit to window").unwrap();
    }
    assert_eq!(work.status().into_result(), Ok(expected.code()));
}

/// A completion receipt must follow one accepted presentation. Invalid
/// passes fail before a swap, including a capture the device cannot perform.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn explicit_window_pass_validates_before_presenting_once() {
    use crate::render::abi::*;
    use neocogi_com_sdk::ComOption;
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let pass = GpuPassInfo::window(SIZE, 8, 1, [1., 0., 0., 1.]);
    {
        use neocogi_com_sdk::NC_OK;
        #[cfg(feature = "glow")]
        use crate::platform::window::sdl::gles::SWAPS;
        let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
        let resources = surface.clone();
        let source = Bytes::source([0, 255, 0, 255].repeat((SIZE.width * SIZE.height) as usize));
        let image = device.create_image(SIZE, ComOption::Some(source.as_com_ref())).unwrap();
        let blocks = stream(vec![image_with_depth(device, &resources, &image, true)]);
        #[cfg(feature = "glow")]
        let before = SWAPS.get();
        let info = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .target_info(surface.as_com_ref())
            .into_result()
            .unwrap();
        assert_eq!(info.size, SIZE);
        assert!(info.samples >= 1);
        assert!(matches!(info.depth, ComOption::Some(_)));
        let ComOption::Some(color) = info.colors[0] else {
            panic!("missing window color")
        };
        assert!(matches!(info.presentation,ComOption::Some(format) if format==color));
        let capture = Rect { x: 0, y: 0, width: 1, height: 1 };
        let submit = |device: &mut ComBox<IRenderDeviceAbi>, pass, capture, status: NcStatus| {
            let receipt = device.submit_window_result(surface.as_com_ref(), pass, blocks.as_com_ref(), capture).into_result().unwrap();
            assert_eq!(receipt.status().into_result(), Ok(status.code()));
            let mut queue = device.query_mut::<IRenderCompletionAbi>().unwrap();
            if status == NC_OK {
                assert_eq!(queue.wait(receipt.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
                assert_eq!(
                    queue.completion_result(receipt.as_com_ref()).into_result().unwrap().status().into_result(),
                    Ok(NC_OK.code())
                );
            } else {
                assert_eq!(queue.poll(receipt.as_com_ref()).into_result(), Err(RENDER_E_OWNER));
            }
        };
        submit(device, GpuPassInfo { depth: ComOption::None, ..pass }, ComOption::None, NC_E_INVALID_ARG);
        submit(device, pass, ComOption::Some(Rect { width: 0, ..capture }), NC_E_INVALID_ARG);
        if info.window_capture == GpuSupport::Unsupported {
            submit(device, pass, ComOption::Some(capture), RENDER_E_UNSUPPORTED);
        }
        // Completed receipts can remain live while presenting subsequent passes.
        let _blockers: Vec<_> = {
            let mut queue = device.query_mut::<IRenderCompletionAbi>().unwrap();
            (0..64)
                .map(|_| {
                    let receipt = queue.fence_result().into_result().unwrap();
                    assert_eq!(receipt.status().into_result(), Ok(NC_OK.code()));
                    assert_eq!(queue.wait(receipt.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
                    receipt
                })
                .collect()
        };

        let mut pass = pass;
        let ComOption::Some(depth) = &mut pass.depth else { unreachable!() };
        depth.load = GpuLoad::Load;
        submit(device, pass, ComOption::None, RENDER_E_STATE);
        #[cfg(feature = "glow")]
        assert_eq!(SWAPS.get(), before);
        for (n, clear) in [0.25, 0.75].into_iter().enumerate() {
            let ComOption::Some(depth) = &mut pass.depth else { unreachable!() };
            depth.load = GpuLoad::Clear;
            depth.clear = clear;
            pass.invocation = 10 + n as u64;
            submit(device, pass, ComOption::None, NC_OK);
            #[cfg(feature = "glow")]
            {
                assert_eq!(SWAPS.get(), before + n + 1);
                assert_eq!(pixel(device, &native.probe, 32, 32), if n == 0 { [255, 0, 0, 255] } else { [0, 255, 0, 255] });
            }
        }
    }
}

/// Read the cropped rectangle after another swap, preserving channel order,
/// encoded midtones, alpha and the frame's original top-left coordinates.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn captured_window_pixels_belong_to_one_presentation() {
    capture_window_pixels(false);
}

#[cfg(any(feature = "wgpu", feature = "vulkan"))]
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn render_only_window_captures_the_intermediate_before_one_presentation() {
    capture_window_pixels(true);
}

fn capture_window_pixels(render_only: bool) {
    use crate::render::abi::*;
    use neocogi_com_sdk::{ComOption, NcOutputBuffer, NC_E_OUT_OF_RANGE, NC_OK};
    let _session = native_session();
    #[cfg(feature = "vulkan")]
    use crate::gpu::backends::vulkan::surface_tests::{WindowScope, WINDOW_PROBE};
    #[cfg(feature = "vulkan")]
    let _scope = WindowScope::start();
    #[cfg(feature = "vulkan")]
    WINDOW_PROBE.with_borrow_mut(|p| p.as_mut().unwrap().render_only = render_only);
    let mut native = window();
    let device = &mut native.window.device;
    #[cfg(feature = "wgpu")]
    if render_only {
        native.probe.local(device.as_com_mut()).unwrap().force_render_only();
    }
    let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let info = device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .target_info(surface.as_com_ref())
        .into_result()
        .unwrap();
    eprintln!("window capture {:?}, presentation {:?}", info.window_capture, info.presentation);
    if render_only {
        assert_eq!(info.window_capture, GpuSupport::Emulated);
        assert!(matches!(
            info.colors[0],
            ComOption::Some(GpuTargetFormat::Texture(F::Rgba8Unorm | F::Rgba8Srgb))
        ));
    }
    #[cfg(feature = "glow")]
    if info.samples == 1
        && matches!(
            info.presentation,
            ComOption::Some(GpuTargetFormat::Texture(F::Rgba8Unorm | F::Rgba8Srgb | F::Rgb8Unorm | F::Rgb8Srgb))
        )
    {
        assert_eq!(info.window_capture, GpuSupport::Native);
    }
    if info.window_capture == GpuSupport::Unsupported {
        return;
    }
    let resources = surface.clone();
    let rect = Rect { x: 3, y: 9, width: 2, height: 2 };
    let first = Rect { width: 1, height: 1, ..rect };
    let last = Rect { x: 4, y: 10, ..first };
    let mut blocks = vec![
        clear_block(device, &resources, first, 0xff0000ff),
        clear_block(device, &resources, last, 0xffff0000),
    ];
    let mut pass = GpuPassInfo::window(SIZE, 1, 2, [0., 0.5, 0., 0.25]);
    if render_only {
        // The last draw must fail the user's depth comparison over the
        // entire crop, even though the final presentation draw always passes.
        let source = Bytes::source([255; 4].repeat((SIZE.width * SIZE.height) as usize));
        let image = device.create_image(SIZE, ComOption::Some(source.as_com_ref())).unwrap();
        blocks.push(image_with_depth(device, &resources, &image, true));
        pass.block_count = 3;
        let ComOption::Some(depth) = &mut pass.depth else { unreachable!() };
        depth.clear = 0.25;
    }
    let blocks = stream(blocks);
    let submit = |device: &mut ComBox<IRenderDeviceAbi>, rect| {
        device
            .submit_window_result(surface.as_com_ref(), pass, blocks.as_com_ref(), ComOption::Some(rect))
            .into_result()
            .unwrap()
    };
    #[cfg(feature = "glow")]
    let before = crate::platform::window::sdl::gles::SWAPS.get();
    let failed = submit(device, Rect { y: SIZE.height - 1, ..rect });
    assert_eq!(failed.status().into_result(), Ok(NC_E_OUT_OF_RANGE.code()));
    #[cfg(feature = "glow")]
    let (core, buffer, fbo) = {
        use glow::HasContext;
        let core = native.probe.local(device.as_com_mut()).unwrap().physical().clone();
        core.current().unwrap();
        let gl = core.dispatch();
        // SAFETY: the native test owns this context. Retain an unrelated
        // read FBO, pack buffer and row layout throughout the transfer.
        let (buffer, fbo) = unsafe {
            let buffer = gl.create_buffer().unwrap();
            let fbo = gl.create_framebuffer().unwrap();
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
            gl.read_buffer(glow::NONE);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(fbo));
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(buffer));
            gl.pixel_store_i32(glow::PACK_ROW_LENGTH, 37);
            (buffer, fbo)
        };
        (core, buffer, fbo)
    };
    #[cfg(feature = "glow")]
    {
        native.probe.local(device.as_com_mut()).unwrap().reject_next_capture();
        let rejected = submit(device, rect);
        assert_eq!(rejected.status().into_result(), Ok(RENDER_E_BACKEND.code()));
        assert_eq!(crate::platform::window::sdl::gles::SWAPS.get(), before);
        assert!(native.probe.pixels(device.as_com_mut()).unwrap().is_empty());
    }
    #[cfg(feature = "vulkan")]
    if render_only {
        // Entry and the user pass see the original extent. Only preparation of
        // the presentation draw observes suspension, before the user pass runs.
        WINDOW_PROBE.with_borrow_mut(|slot| {
            let probe = slot.as_mut().unwrap();
            probe.suspend_at = Some(probe.capability_queries + 3);
        });
        let stale = submit(device, rect);
        assert_eq!(stale.status().into_result(), Ok(RENDER_E_WINDOW_RETRY.code()));
        assert_eq!(device.synchronize_size(surface.as_com_ref()).into_result(), Ok(SIZE));
        assert_eq!(
            device.query_mut::<IRenderCompletionAbi>().unwrap().poll(stale.as_com_ref()).into_result(),
            Err(RENDER_E_OWNER)
        );
        WINDOW_PROBE.with_borrow(|slot| assert_eq!(slot.as_ref().unwrap().acquires, 0));
    }
    let work = submit(device, rect);
    check_outcome(&work, "capture").unwrap();
    assert_eq!(work.status().into_result(), Ok(NC_OK.code()));
    #[cfg(feature = "vulkan")]
    WINDOW_PROBE.with_borrow(|slot| assert_eq!(slot.as_ref().unwrap().acquires, 1));
    #[cfg(feature = "glow")]
    assert_eq!(crate::platform::window::sdl::gles::SWAPS.get(), before + 1);
    let empty = stream(vec![]);
    device
        .render_window(
            surface.as_com_ref(),
            RenderInfo {
                size: SIZE,
                invocation: 2,
                clear: 0xffffffff,
                block_count: 0,
            },
            empty.as_com_ref(),
        )
        .unwrap();
    let mut queue = device.query_mut::<IRenderCompletionAbi>().unwrap();
    assert_eq!(queue.wait(work.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
    let mut bytes = NcOutputBuffer::new();
    queue.readback(work.as_com_ref(), bytes.output(0, 16)).into_result().unwrap();
    let pixels = bytes.as_slice().as_chunks::<4>().0;
    assert_eq!(pixels[0], [255, 0, 0, 255]);
    assert_eq!(pixels[3], [0, 0, 255, 255]);
    assert_eq!(pixels[1], pixels[2]);
    let ComOption::Some(format) = info.presentation else { unreachable!() };
    use GpuTextureFormat as F;
    let green = match format {
        GpuTargetFormat::Bgra8Srgb | GpuTargetFormat::Texture(F::Rgb8Srgb | F::Rgba8Srgb) => 188u8,
        _ => 128u8,
    };
    let alpha = if matches!(format, GpuTargetFormat::Texture(F::Rgb8Srgb | F::Rgb8Unorm)) {
        255
    } else {
        64
    };
    assert_eq!([pixels[1][0], pixels[1][2], pixels[1][3]], [0, 0, alpha]);
    assert!(pixels[1][1].abs_diff(green) <= 1, "{:?}", pixels[1]);
    #[cfg(feature = "glow")]
    {
        use glow::HasContext;
        let gl = core.dispatch();
        // SAFETY: inspect and remove the test's own bindings on the same context.
        unsafe {
            assert_eq!(gl.get_parameter_framebuffer(glow::READ_FRAMEBUFFER_BINDING), Some(fbo));
            assert_eq!(gl.get_parameter_buffer(glow::PIXEL_PACK_BUFFER_BINDING), Some(buffer));
            assert_eq!(gl.get_parameter_i32(glow::PACK_ROW_LENGTH), 37);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
            assert_eq!(gl.get_parameter_i32(glow::READ_BUFFER) as u32, glow::NONE);
            gl.read_buffer(glow::BACK);
            gl.pixel_store_i32(glow::PACK_ROW_LENGTH, 0);
            gl.delete_framebuffer(fbo);
            gl.delete_buffer(buffer);
        }
    }
}

/// Clear-only captures have no draw snapshots to keep their staging alive.
/// Force presentation rejection after a real submit and exercise a rebuilt
/// surface which permits drawing but no longer permits direct transfers.
#[cfg(feature = "vulkan")]
#[test]
#[ignore = "requires a native display with Vulkan swapchain transfer support"]
fn vulkan_capture_tracks_the_selected_generation_and_clear_only_ownership() {
    use crate::{
        gpu::backends::vulkan::surface_tests::{WindowScope, WINDOW_PROBE},
        render::abi::*,
    };
    use neocogi_com_sdk::{ComOption, NcOutputBuffer, NC_OK};
    let _session = native_session();
    let _scope = WindowScope::start();
    WINDOW_PROBE.with_borrow_mut(|p| p.as_mut().unwrap().prefer_srgb = true);
    let mut native = window();
    let device = &mut native.window.device;
    let target = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let info = |device: &mut ComBox<IRenderDeviceAbi>| {
        device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .target_info(target.as_com_ref())
            .into_result()
            .unwrap()
    };
    let initial = info(device);
    assert_eq!(initial.window_capture, GpuSupport::Native);
    let ComOption::Some(format) = initial.presentation else { unreachable!() };
    eprintln!("Vulkan clear-only capture {format:?}");
    let empty = stream(vec![]);
    let region = Rect { x: 1, y: 3, width: 1, height: 1 };
    let capture = |device: &mut ComBox<IRenderDeviceAbi>, invocation| {
        device
            .submit_window_result(
                target.as_com_ref(),
                GpuPassInfo::window(SIZE, invocation, 0, [1., 0.5, 0., 0.25]),
                empty.as_com_ref(),
                ComOption::Some(region),
            )
            .into_result()
            .unwrap()
    };
    let acquires = || WINDOW_PROBE.with_borrow(|p| p.as_ref().unwrap().acquires);
    let work = capture(device, 1);
    assert_eq!(work.status().into_result(), Ok(NC_OK.code()));
    assert_eq!(acquires(), 1);
    WINDOW_PROBE.with_borrow_mut(|p| {
        let probe = p.as_mut().unwrap();
        probe.render_only = true;
        probe.no_intermediate = true;
        probe.reject_present = true;
    });
    let rejected = capture(device, 2);
    assert_eq!(rejected.status().into_result(), Ok(RENDER_E_BACKEND.code()));
    assert_eq!(acquires(), 2);
    assert_eq!(info(device).window_capture, GpuSupport::Unsupported);
    let unavailable = capture(device, 3);
    assert_eq!(unavailable.status().into_result(), Ok(RENDER_E_UNSUPPORTED.code()));
    assert_eq!(acquires(), 2);
    WINDOW_PROBE.with_borrow_mut(|p| p.as_mut().unwrap().no_intermediate = false);
    assert_eq!(info(device).window_capture, GpuSupport::Emulated);
    // Acquisition now precedes both the user pass and the intermediate copy.
    WINDOW_PROBE.with_borrow_mut(|p| p.as_mut().unwrap().reject_acquire = true);
    let late = capture(device, 4);
    assert_eq!(late.status().into_result(), Ok(RENDER_E_WINDOW_RETRY.code()));
    assert_eq!(late.accepted().into_result(), Ok(false));
    assert_eq!(acquires(), 2);
    let emulated = capture(device, 5);
    check_outcome(&emulated, "render-only generation").unwrap();
    assert_eq!(acquires(), 3);
    device
        .render_window(
            target.as_com_ref(),
            RenderInfo {
                size: SIZE,
                invocation: 4,
                clear: 0xff000000,
                block_count: 0,
            },
            empty.as_com_ref(),
        )
        .unwrap();
    assert_eq!(acquires(), 4);
    // A sampled draw can still present when no transfer bit is available.
    assert_eq!(info(device).window_blit, GpuSupport::Emulated);
    let size = Size { width: 1, height: 1 };
    let image = device.create_surface(RenderSurfaceDesc::Image(size)).into_result().unwrap();
    device
        .render_image(
            image.as_com_ref(),
            RenderInfo {
                size,
                invocation: 5,
                clear: 0xff0000ff,
                block_count: 0,
            },
            empty.as_com_ref(),
        )
        .unwrap();
    let point = GpuAttachmentPoint::Color(0);
    let blit = GpuBlit {
        src: point,
        dst: point,
        src_rect: Rect { x: 0, y: 0, ..region },
        dst_rect: region,
        flip_x: false,
        flip_y: false,
        filter: GpuFilter::Nearest,
    };
    // A blit observes its destination while recording. Suspend only at the
    // subsequent submission check, then verify that the next call succeeds.
    WINDOW_PROBE.with_borrow_mut(|slot| {
        let probe = slot.as_mut().unwrap();
        probe.suspend_at = Some(probe.capability_queries + 2);
    });
    let stale = device.blit_window_result(target.as_com_ref(), image.as_com_ref(), blit).into_result().unwrap();
    check_window_blit(&stale, RENDER_E_WINDOW_RETRY);
    assert_eq!(acquires(), 4);
    let presented = device.blit_window_result(target.as_com_ref(), image.as_com_ref(), blit).into_result().unwrap();
    check_window_blit(&presented, NC_OK);
    drop(image);
    assert_eq!(acquires(), 5);
    let mut queue = device.query_mut::<IRenderCompletionAbi>().unwrap();
    assert_eq!(queue.wait(presented.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
    assert_eq!(rejected.accepted().into_result(), Ok(true));
    assert_eq!(queue.poll(rejected.as_com_ref()).into_result(), Ok(GpuCompletion::Failed));
    assert_eq!(queue.poll(late.as_com_ref()).into_result(), Err(RENDER_E_OWNER));
    assert_eq!(queue.wait(work.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
    let mut out = NcOutputBuffer::new();
    queue.readback(work.as_com_ref(), out.output(0, 4)).into_result().unwrap();
    let bytes = out.as_slice();
    assert_eq!([bytes[0], bytes[2], bytes[3]], [255, 0, 64]);
    let green = if matches!(format, GpuTargetFormat::Bgra8Srgb | GpuTargetFormat::Texture(GpuTextureFormat::Rgba8Srgb)) {
        188
    } else {
        128
    };
    assert!(bytes[1].abs_diff(green) <= 1, "{bytes:?}");
    let mut fallback = NcOutputBuffer::new();
    assert_eq!(queue.wait(emulated.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
    queue.readback(emulated.as_com_ref(), fallback.output(0, 4)).into_result().unwrap();
    assert_eq!(fallback.as_slice(), bytes);
}

/// Hold native retirement independently of the public receipts. Even
/// clear-only windows occupy graphics slots. Fences do not consume them.
#[test]
#[ignore = "requires a real native renderer and window"]
fn two_graphics_submissions_share_slots_until_native_completion() {
    use crate::render::abi::*;
    use neocogi_com_sdk::{ComOption, NC_OK};
    let _session = native_session();
    let mut host = window();
    let device = &mut host.window.device;
    let empty = stream(Vec::new());
    let drawable = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let submit = |device: &mut ComBox<IRenderDeviceAbi>| {
        device.submit_window_result(drawable.as_com_ref(), GpuPassInfo::window(SIZE, 1, 0, [0.; 4]), empty.as_com_ref(), ComOption::None).into_result().unwrap()
    };
    #[cfg(feature = "glow")]
    let hold = crate::gpu::backends::glow::WaitOverride::pending();
    #[cfg(feature = "vulkan")]
    let hold = {
        use crate::gpu::backends::vulkan::surface_tests::{WindowScope, WINDOW_PROBE};
        let scope = WindowScope::start();
        WINDOW_PROBE.with_borrow_mut(|p| p.as_mut().unwrap().defer_retirement = true);
        scope
    };
    #[cfg(feature = "wgpu")]
    host.probe.local(device.as_com_mut()).unwrap().hold_graphics(true);

    let first = submit(device);
    assert_eq!(first.status().into_result(), Ok(NC_OK.code()));
    drop(first);
    let marker = device.query_mut::<IRenderCompletionAbi>().unwrap().fence_result().into_result().unwrap();
    assert_eq!(marker.accepted().into_result(), Ok(true));
    let second = submit(device);
    assert_eq!(second.status().into_result(), Ok(NC_OK.code()));
    let busy = submit(device);
    assert_eq!(busy.status().into_result(), Ok(RENDER_E_BUSY.code()));
    assert_eq!(busy.accepted().into_result(), Ok(false));

    #[cfg(any(feature = "glow", feature = "vulkan"))]
    drop(hold);
    #[cfg(feature = "wgpu")]
    host.probe.local(device.as_com_mut()).unwrap().hold_graphics(false);
    let mut queue = device.query_mut::<IRenderCompletionAbi>().unwrap();
    assert_eq!(queue.poll(busy.as_com_ref()).into_result(), Err(RENDER_E_OWNER));
    assert_eq!(queue.wait(second.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
    device.maintain().unwrap();
    assert_eq!(submit(device).status().into_result(), Ok(NC_OK.code()));
}

/// Two frames can overlap, each with more than two blocks. Wait for both
/// before submitting the next pair to exercise completion and teardown.
#[test]
#[ignore = "requires a real native renderer and window"]
fn submit_a_thousand_three_block_frames_in_pairs() {
    let _session = native_session();
    let mut host = window();
    let device = &mut host.window.device;
    let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let bounds = Rect {
        x: 0,
        y: 0,
        width: SIZE.width,
        height: SIZE.height,
    };
    let first = clear_block(device, &surface, bounds, 0xff000000);

    let blocks = stream(vec![
        first,
        crate::gpu::testing::sampled::block(device, &surface, bounds, Size { width: 1, height: 1 }, &[255; 4]),
        clear_block(device, &surface, Rect { width: 4, height: 4, ..bounds }, 0xffffffff),
    ]);
    let mut pair = || {
        for _ in 0..2 {
            device.render_window(surface.as_com_ref(), RenderInfo { block_count: 3, ..info() }, blocks.as_com_ref()).unwrap();
        }
        {
            let mut completion = device.query_mut::<IRenderCompletionAbi>().unwrap();
            let receipt = completion.fence_result().into_result().unwrap();
            assert_eq!(completion.wait(receipt.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
        }
        device.maintain().unwrap();
    };
    pair();

    for _ in 0..500 {
        pair();
    }
    drop(blocks);
    device.maintain().unwrap();
}
