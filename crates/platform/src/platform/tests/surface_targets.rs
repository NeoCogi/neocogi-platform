//! Native COM acceptance for explicit target selection and independently permissioned groups.
use neocogi_com_sdk::ComResult;
use super::*;

#[com_object(persist = false, interfaces(IRenderStream))]
/// Owns complete sealed contributions until the synchronous renderer consumes their snapshots.
struct Blocks {
    /// Every block was recorded through the production broker and its selected resource group.
    blocks: Vec<ComBox<IRenderViewBlockAbi>>,
}
impl IRenderStream for Blocks {
    /// Return a block borrowed from the stream's `ComBox`.
    fn view(&self, _: u64, index: u32) -> ComResult<neocogi_com_sdk::ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        self.blocks.get(index as usize).map(ComBox::as_com_ref).ok_or(NC_E_INVALID_ARG).into()
    }
}

/// No depth permission is needed for composing color into either kind of surface.
fn color_permissions() -> RenderGroupPermissions {
    RenderGroupPermissions {
        clear_color: true,
        write_color: true,
        write_resources: true,
        import_images: true,
        ..RenderGroupPermissions::none()
    }
}

/// Construct through the actual platform, preserving the production native device and public identities.
fn window() -> crate::platform::testing::NativeWindow {
    crate::platform::testing::window("explicit surface target", SIZE).unwrap()
}

#[cfg(feature = "glow")]
/// Acceptance coordinates are top-left; the GL readback rows are bottom-up.
fn pixel(probe: &crate::platform::testing::NativeProbe, x: usize, y: usize) -> [u8; 4] {
    let pixels = probe.pixels().unwrap();
    let offset = ((SIZE.height as usize - 1 - y) * SIZE.width as usize + x) * 4;
    pixels[offset..offset + 4].try_into().unwrap()
}

/// Record a regional clear. Its group grants clearing separately from shader writes or depth access.
fn clear_block(host: &ComArc<IRenderHostAbi>, resources: &ComArc<IRenderResourcesAbi>, bounds: Rect, rgba: u32) -> ComBox<IRenderViewBlockAbi> {
    let mut frame = host.recording_broker().into_result().unwrap().begin_frame().into_result().unwrap();
    let mut session = frame
        .begin_view(RenderViewRoot { local: bounds, target: bounds }, resources.as_com_ref())
        .into_result()
        .unwrap();
    let mut view = session.view().into_result().unwrap();
    view.clear_color(rgba).into_result().unwrap();
    view.finish().into_result().unwrap();
    let block = session.take_block().into_result().unwrap();
    frame.finish().into_result().unwrap();
    block
}

/// Exact stream owner used by both image submission and the enclosing window frame.
fn stream(blocks: Vec<ComBox<IRenderViewBlockAbi>>) -> ComArc<IRenderStreamAbi> {
    ComArc::new(Blocks { blocks })
}

/// Import a completed image using the group's explicit permission, then sample it through ordinary shaders.
fn image_block(host: &ComArc<IRenderHostAbi>, resources: &ComArc<IRenderResourcesAbi>, image: &ComArc<ITextureAbi>) -> ComBox<IRenderViewBlockAbi> {
    let imported = host
        .import_texture(resources.as_com_ref(), image.as_com_ref())
        .map_err(|error| error.status)
        .unwrap();
    let sampler = resources.create_sampler(GpuSamplerDesc::default()).into_result().unwrap();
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
    let vs = resources
        .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fs = resources
        .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    let description = PipelineDesc {
        bindings: vec![GpuShaderBinding {
            stage: GpuShaderStage::Fragment,
            slot: 0,
            kind: GpuBindingKind::SampledTexture,
        }],
        ..PipelineDesc::default()
    }
    .source()
    .unwrap();
    let pipeline = resources
        .create_pipeline(description.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let mut frame = host.recording_broker().into_result().unwrap().begin_frame().into_result().unwrap();
    let bounds = Rect { x: 0, y: 0, width: 64, height: 64 };
    let mut session = frame
        .begin_view(RenderViewRoot { local: bounds, target: bounds }, resources.as_com_ref())
        .into_result()
        .unwrap();
    let mut view = session.view().into_result().unwrap();
    view.bind_pipeline(pipeline.as_com_ref()).into_result().unwrap();
    view.bind_texture(GpuShaderStage::Fragment, 0, imported.as_com_ref(), sampler.as_com_ref())
        .into_result()
        .unwrap();
    view.draw(3, 1, 0).into_result().unwrap();
    view.finish().into_result().unwrap();
    let block = session.take_block().into_result().unwrap();
    frame.finish().into_result().unwrap();
    block
}

/// Current-framebuffer views share the parent's target and cannot independently acquire/present a frame.
/// Image groups instead select an exact output; a retained old image must still sample its original
/// pixels after another frame publishes a new one. Glow readback checks actual preserved colors.
#[test]
#[ignore = "requires a native display; GL also supports SDL_VIDEODRIVER=offscreen"]
fn framebuffer_views_and_image_targets_select_actual_surfaces_without_ui_roles() {
    let _session = native_session();
    #[cfg(feature = "glow")]
    use crate::platform::window::sdl::gles::SWAPS;
    #[cfg(feature = "glow")]
    let before = SWAPS.get();
    let native = window();
    let window = native.window;
    let probe = native.probe;
    let host = window.graphics_host().into_result().unwrap();
    let surfaces: ComArc<IRenderSurfaceFactoryAbi> = window.query().unwrap();
    let groups: ComArc<IRenderResourceGroupFactoryAbi> = window.query().unwrap();
    let renderer: ComArc<IRendererAbi> = window.query().unwrap();
    let framebuffer = surfaces.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    assert_eq!(framebuffer.kind().into_result().unwrap(), RenderSurfaceKind::Framebuffer);
    assert_eq!(framebuffer.size().into_result().unwrap(), window.size().into_result().unwrap());
    assert!(
        framebuffer.query::<IRendererAbi>().is_err(),
        "the view has no independent frame/presentation authority"
    );
    assert!(matches!(framebuffer.completed_image(), ComResult::Err(neocogi_com_sdk::NC_E_NOT_FOUND)));
    assert_eq!(framebuffer.resize(SIZE), ComResult::Err(NC_E_INVALID_ARG));
    let first = groups
        .create_group(Default::default(), framebuffer.as_com_ref(), color_permissions())
        .into_result()
        .unwrap();
    let second = groups
        .create_group(Default::default(), framebuffer.as_com_ref(), color_permissions())
        .into_result()
        .unwrap();
    let blocks = stream(vec![
        clear_block(
            &host,
            &first.resources().into_result().unwrap(),
            Rect { x: 0, y: 0, width: 32, height: 64 },
            0xff0000ff,
        ),
        clear_block(
            &host,
            &second.resources().into_result().unwrap(),
            Rect { x: 8, y: 8, width: 16, height: 16 },
            0xffff0000,
        ),
    ]);
    renderer
        .render(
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
        assert_eq!(pixel(&probe, 4, 32), [255, 0, 0, 255]);
        assert_eq!(pixel(&probe, 12, 12), [0, 0, 255, 255]);
        assert_eq!(
            pixel(&probe, 50, 32),
            [0, 255, 0, 255],
            "view clears preserve the rest of the enclosing framebuffer"
        );
    }
    let key = identity(&framebuffer);
    drop(framebuffer);
    assert!(
        !probe.contains_surface(key),
        "group target metadata must not keep a released surface address registered"
    );

    let extent = Size { width: 32, height: 32 };
    let image = surfaces.create_surface(RenderSurfaceDesc::Image(extent)).into_result().unwrap();
    assert_eq!(image.kind().into_result().unwrap(), RenderSurfaceKind::Image);
    assert!(matches!(image.completed_image(), ComResult::Err(neocogi_com_sdk::NC_E_NOT_FOUND)));
    let image_renderer: ComArc<IRendererAbi> = image.query().unwrap();
    let first_image_group = groups
        .create_group(Default::default(), image.as_com_ref(), color_permissions())
        .into_result()
        .unwrap();
    let second_image_group = groups
        .create_group(Default::default(), image.as_com_ref(), color_permissions())
        .into_result()
        .unwrap();
    let image_blocks = stream(vec![
        clear_block(
            &host,
            &first_image_group.resources().into_result().unwrap(),
            Rect { x: 0, y: 0, width: 16, height: 32 },
            0xff0000ff,
        ),
        clear_block(
            &host,
            &second_image_group.resources().into_result().unwrap(),
            Rect { x: 4, y: 4, width: 8, height: 8 },
            0xffff0000,
        ),
    ]);
    image_renderer
        .render(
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
    let old = image.completed_image().into_result().unwrap();
    // Descriptor rejection uses the shared InvalidArg mapping before any output allocation.
    // A failed resize must preserve both committed dimensions and the last immutable image.
    let oversized = Size { width: 8193, height: 2048 };
    assert_eq!(
        surfaces.create_surface(RenderSurfaceDesc::Image(oversized)).into_result().err(),
        Some(NC_E_INVALID_ARG)
    );
    assert_eq!(image.resize(oversized), ComResult::Err(NC_E_INVALID_ARG));
    assert_eq!(image.size().into_result().unwrap(), extent);
    assert_eq!(identity(&image.completed_image().into_result().unwrap()), identity(&old));

    let old_identity = identity(&old);
    // A group cannot substitute another image merely because its size and device match.
    let other = surfaces.create_surface(RenderSurfaceDesc::Image(extent)).into_result().unwrap();
    let other_renderer: ComArc<IRendererAbi> = other.query().unwrap();
    assert_eq!(
        other_renderer
            .render(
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
    assert!(matches!(other.completed_image(), ComResult::Err(neocogi_com_sdk::NC_E_NOT_FOUND)));
    assert_eq!(
        renderer
            .render(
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
    image_renderer
        .render(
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
    assert_ne!(old_identity, identity(&image.completed_image().into_result().unwrap()));
    assert_eq!(old.size().into_result().unwrap(), extent);
    let picture = stream(vec![image_block(&host, &first.resources().into_result().unwrap(), &old)]);
    renderer
        .render(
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
        assert_eq!(pixel(&probe, 4, 32), [255, 0, 0, 255]);
        assert_eq!(pixel(&probe, 12, 12), [0, 0, 255, 255]);
        assert_eq!(
            pixel(&probe, 50, 32),
            [0, 255, 0, 255],
            "the previous immutable image survives a later yellow image render"
        );
    }
    image.resize(Size { width: 16, height: 16 }).into_result().unwrap();
    assert_eq!(old.size().into_result().unwrap(), extent);
    assert_eq!(image.completed_image().into_result().unwrap().size().into_result().unwrap(), extent);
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
    /// Matching drawable dimensions must not make an external allocation a local surface.
    fn size(&self) -> ComResult<Size, NcStatus> {
        self.metadata_calls.set(self.metadata_calls.get() + 1);
        ComResult::Ok(SIZE)
    }
    /// No mutation is expected while authenticating a group-creation argument.
    fn resize(&self, _: Size) -> ComResult<(), NcStatus> {
        self.metadata_calls.set(self.metadata_calls.get() + 1);
        ComResult::Err(NC_E_INVALID_ARG)
    }
    /// The foreign object supplies no image; rejection must precede this method too.
    fn completed_image(&self) -> ComResult<ComArc<ITextureAbi>, NcStatus> {
        self.metadata_calls.set(self.metadata_calls.get() + 1);
        ComResult::Err(neocogi_com_sdk::NC_E_NOT_FOUND)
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
fn group_creation_authenticates_surface_ownership_and_attachment_permissions() {
    let _session = native_session();
    let platform = PlatformObject::new();
    let local: ComArc<IPlatformWindowAbi> = ComArc::new(platform.window("local surface", SIZE).unwrap());
    let foreign: ComArc<IPlatformWindowAbi> = ComArc::new(platform.window("other device", SIZE).unwrap());
    let surfaces: ComArc<IRenderSurfaceFactoryAbi> = local.graphics_host().into_result().unwrap().query().unwrap();
    let groups: ComArc<IRenderResourceGroupFactoryAbi> = local.graphics_host().into_result().unwrap().query().unwrap();
    let metadata_calls = Rc::new(Cell::new(0));
    let forged: ComArc<IRenderSurfaceAbi> = ComArc::new(ForgedSurface {
        driver: groups.driver_identity().into_result().unwrap(),
        metadata_calls: metadata_calls.clone(),
    });
    let other_surface = foreign
        .query::<IRenderSurfaceFactoryAbi>()
        .unwrap()
        .create_surface(RenderSurfaceDesc::Framebuffer)
        .into_result()
        .unwrap();
    for invalid in [&forged, &other_surface] {
        assert!(matches!(
            groups.create_group(Default::default(), invalid.as_com_ref(), color_permissions()),
            ComResult::Err(RENDER_E_OWNER)
        ));
    }
    assert_eq!(metadata_calls.get(), 0, "authentication must not invoke foreign surface metadata");
    for (invalid, expected) in [
        (RenderSurfaceDesc::Image(Size { width: -1, height: 1 }), NC_E_INVALID_ARG),
        (RenderSurfaceDesc::Image(Size { width: 1, height: -1 }), NC_E_INVALID_ARG),
    ] {
        let result = surfaces.create_surface(invalid);
        assert!(
            matches!(result, ComResult::Err(actual) if actual == expected),
            "descriptor {invalid:?}: {result:?}"
        );
    }
    let image = surfaces.create_surface(RenderSurfaceDesc::Image(SIZE)).into_result().unwrap();
    for depth in [
        RenderGroupPermissions { read_depth: true, ..color_permissions() },
        RenderGroupPermissions { write_depth: true, ..color_permissions() },
        RenderGroupPermissions { clear_depth: true, ..color_permissions() },
        RenderGroupPermissions {
            initialize_depth: true,
            clear_depth: true,
            ..color_permissions()
        },
    ] {
        assert!(matches!(
            groups.create_group(Default::default(), image.as_com_ref(), depth),
            ComResult::Err(NC_E_INVALID_ARG)
        ));
    }
    // Rejections must not poison factory state; a correct color-only group remains constructible.
    assert!(
        groups
            .create_group(Default::default(), image.as_com_ref(), color_permissions())
            .into_result()
            .is_ok()
    );
}

#[com_object(persist = false, interfaces(IRenderStream))]
/// Closes an earlier group from the final foreign accessor, after its block was initially accepted.
struct ClosingStream {
    /// Real sealed owners survive through synchronous submission and the final admission check.
    blocks: Vec<ComBox<IRenderViewBlockAbi>>,
    /// Shared COM callbacks take this controller once; its final release runs outside the short borrow
    /// and closes the first block's group without affecting the second group's ownership.
    close: RefCell<Option<ComBox<IRenderResourceGroupAbi>>>,
}
impl IRenderStream for ClosingStream {
    /// The final callback invalidates earlier admission; the renderer must recheck every block.
    fn view(&self, _: u64, index: u32) -> ComResult<neocogi_com_sdk::ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        ComResult::from_fn(|| {
            if index == 1 {
                let controller = self.close.borrow_mut().take();
                drop(controller);
            }
            self.blocks.get(index as usize).map(ComBox::as_com_ref).ok_or(NC_E_INVALID_ARG)
        })
    }
}

/// A late group closure rejects image submission before allocation, preserving the previous output.
#[test]
#[ignore = "requires a native display; GL also supports SDL_VIDEODRIVER=offscreen"]
fn image_submission_rechecks_group_closure_after_the_final_stream_callback() {
    let _session = native_session();
    let native = window();
    let host = native.window.graphics_host().into_result().unwrap();
    let surfaces: ComArc<IRenderSurfaceFactoryAbi> = host.query().unwrap();
    let groups: ComArc<IRenderResourceGroupFactoryAbi> = host.query().unwrap();
    let image = surfaces.create_surface(RenderSurfaceDesc::Image(SIZE)).into_result().unwrap();
    let renderer: ComArc<IRendererAbi> = image.query().unwrap();
    let first = groups
        .create_group(Default::default(), image.as_com_ref(), color_permissions())
        .into_result()
        .unwrap();
    let second = groups
        .create_group(Default::default(), image.as_com_ref(), color_permissions())
        .into_result()
        .unwrap();
    let bounds = Rect {
        x: 0,
        y: 0,
        width: SIZE.width,
        height: SIZE.height,
    };
    let blocks = vec![
        clear_block(&host, &first.resources().into_result().unwrap(), bounds, 0xff0000ff),
        clear_block(&host, &second.resources().into_result().unwrap(), bounds, 0xffff0000),
    ];
    renderer
        .render(RenderInfo { block_count: 0, ..info() }, stream(Vec::new()).as_com_ref())
        .map_err(|error| error.status)
        .unwrap();
    let completed = image.completed_image().into_result().unwrap();
    let source: ComArc<IRenderStreamAbi> = ComArc::new(ClosingStream { blocks, close: RefCell::new(Some(first)) });
    assert_eq!(
        renderer
            .render(RenderInfo { block_count: 2, ..info() }, source.as_com_ref())
            .map_err(|error| error.status),
        Err(neocogi_com_sdk::NC_E_DROPPED)
    );
    assert_eq!(identity(&completed), identity(&image.completed_image().into_result().unwrap()));
    // The other group and the surface remain usable after the failed frame.
    let valid = stream(vec![clear_block(&host, &second.resources().into_result().unwrap(), bounds, 0xff00ffff)]);
    renderer.render(info(), valid.as_com_ref()).map_err(|error| error.status).unwrap();
    assert_ne!(identity(&completed), identity(&image.completed_image().into_result().unwrap()));
}

/// The generated COM result returns the first Glow retirement error before replacing any completed pixels.
#[cfg(feature = "glow")]
#[test]
#[ignore = "requires native GL ES3; run with SDL_VIDEODRIVER=offscreen"]
fn glow_image_publication_requires_successful_finish_retirement() {
    use crate::gpu::backends::glow::{WaitOverride, read_image};
    use glow::HasContext;

    let _session = native_session();
    let object = PlatformObject::new().window("COM GL retirement", SIZE).unwrap();
    let device = object.device.clone();
    let core = device.access().unwrap().state().gpu.core();
    let window = ComArc::<neocogi_com_sdk::IUnknown>::new(object);
    let surfaces: ComArc<IRenderSurfaceFactoryAbi> = window.query().unwrap();
    let size = Size { width: 4, height: 4 };
    let image = surfaces.create_surface(RenderSurfaceDesc::Image(size)).into_result().unwrap();
    let renderer: ComArc<IRendererAbi> = image.query().unwrap();
    let empty = stream(Vec::new());
    let before = RenderInfo {
        size,
        clear: 0xff332211,
        invocation: 1,
        block_count: 0,
    };
    renderer.render(before, empty.as_com_ref()).unwrap();
    let previous = image.completed_image().into_result().unwrap();
    let old_pixels = device.texture(previous.as_com_ref()).unwrap();
    core.current().unwrap();
    // SAFETY: The selected context owns the just-submitted image and is still live.
    unsafe { core.dispatch().finish() };
    let platform_window: ComArc<IPlatformWindowAbi> = window.query().unwrap();
    platform_window.graphics_host().into_result().unwrap().maintain().unwrap();

    let after = RenderInfo {
        clear: 0xff776655,
        invocation: 2,
        ..before
    };
    let first_wait = WaitOverride::first(glow::WAIT_FAILED);
    let error = renderer.render(after, empty.as_com_ref()).unwrap_err();
    assert_eq!(error.status, RENDER_E_BACKEND);
    assert!(error.message.contains("failed to observe graphics completion"));
    assert_eq!(first_wait.calls(), 2, "COM must retire detached state after explicit finish fails");
    drop(first_wait);

    let published = image.completed_image().into_result().unwrap();
    assert_eq!(identity(&published), identity(&previous));
    assert_eq!(read_image(core.dispatch(), &old_pixels.image, 4, 4), [17, 34, 51, 255].repeat(16));

    renderer.render(after, empty.as_com_ref()).unwrap();
    let published = image.completed_image().into_result().unwrap();
    assert_ne!(identity(&published), identity(&previous));
    let pixels = device.texture(published.as_com_ref()).unwrap();
    assert_eq!(read_image(core.dispatch(), &pixels.image, 4, 4), [85, 102, 119, 255].repeat(16));
    assert_eq!(read_image(core.dispatch(), &old_pixels.image, 4, 4), [17, 34, 51, 255].repeat(16));
}
