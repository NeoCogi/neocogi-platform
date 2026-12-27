//! Native acceptance uses the production platform constructor and real COM resource calls.
//! Run explicitly with a usable SDL video driver; ordinary unit runs do not open OS windows.
use neocogi_com_sdk::ComResult;
use super::*;
use neocogi_com_sdk::{ComBox, IUnknown};
use neocogi_platform::gpu::source::{Bytes, PipelineDesc};

mod input_text;
mod keyboard;
mod owned_errors;
mod surface_targets;
#[cfg(feature = "glow")]
mod view_geometry;
#[cfg(target_os = "linux")]
mod wayland_clipboard;
mod window_lifetime;

/// SDL permits one process-wide video owner and event pump. Each fixture keeps
/// this permit until all of its native windows, contexts and resources drop.
static NATIVE_SESSION: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Serializes complete native fixture lifetimes even under the parallel harness.
pub(super) fn native_session() -> std::sync::MutexGuard<'static, ()> {
    NATIVE_SESSION.lock().expect("earlier native fixture panicked")
}

/// Submit one bounded UTF-8 text packet through SDL's real process event queue.
fn push_sdl_text(window_id: u32, value: &str) {
    assert!(value.len() < 32);
    let mut bytes = [0; 32];
    for (target, source) in bytes.iter_mut().zip(value.bytes()) {
        *target = source as std::ffi::c_char;
    }
    let mut event = sdl2::sys::SDL_Event {
        text: sdl2::sys::SDL_TextInputEvent {
            type_: sdl2::sys::SDL_EventType::SDL_TEXTINPUT as u32,
            timestamp: 0,
            windowID: window_id,
            text: bytes,
        },
    };
    // SAFETY: SDL is initialized, the union contains matching valid text storage,
    // and SDL copies the initialized fixed-size record before returning.
    assert_eq!(unsafe { sdl2::sys::SDL_PushEvent(&mut event) }, 1);
}

/// Application-facing identities cannot recover construction authority.
pub(super) fn assert_no_bootstrap(owner: &ComArc<IUnknown>) {
    use crate::render::{backend::abi::*, platform::assembly::*, shader::ir::IShaderWriterV2Abi};
    assert!(owner.query::<IRenderBackendAbi>().is_err());
    assert!(owner.query::<IDrawableAbi>().is_err());
    assert!(owner.query::<IDrawableSourceAbi>().is_err());
    assert!(owner.query::<INativeWindowTargetAbi>().is_err());
    assert!(owner.query::<IGlesContextAbi>().is_err());
    assert!(owner.query::<IPlatformAssemblyAbi>().is_err());
    assert!(owner.query::<IWindowAttachmentFactoryAbi>().is_err());
    assert!(owner.query::<IHostWindowAbi>().is_err());
    assert!(owner.query::<IShaderWriterV2Abi>().is_err());
    assert!(owner.query::<IRenderDeviceAbi>().is_err());
    assert!(owner.query::<IRenderHostAbi>().is_err());
    assert!(owner.query::<IRenderEncoderAbi>().is_err());
}

/// Stream callbacks may read metadata and release previously created resources.
struct Input {
    /// Separate shared observer of the physical viewport.
    extent: ComArc<IRenderExtentAbi>,
    /// The group handle carries no driver access.
    editing: ComArc<IRenderResourcesAbi>,
    /// Release an image from inside the first callback.
    retire: RefCell<Option<ComArc<ITextureAbi>>>,
    /// Count actual generated calls.
    reentries: Cell<u32>,
}
#[com_object(persist = false, interfaces(IRenderStream))]
/// A source owning no geometry models an empty frame for reentry attempts.
pub(super) struct Empty;
impl IRenderStream for Empty {
    /// This fixture carries no generic GPU block.
    fn view(&self, _: u64, _: u32) -> ComResult<neocogi_com_sdk::ComRef<'_, neocogi_platform::render::abi::IRenderViewBlockAbi>, NcStatus> {
        ComResult::Err(neocogi_com_sdk::NC_E_INVALID_ARG)
    }
}
#[com_object(persist = false, interfaces(IRenderStream))]
/// Foreign-style input uses real generated vtable calls into the native implementation.
struct Stream {
    /// Each stream owns a stable box for the entire receiver borrow.
    block: ComBox<IRenderViewBlockAbi>,
    /// Shared owned fixture data; no stack borrow crosses COM.
    input: Rc<Input>,
}
impl IRenderStream for Stream {
    /// Return the sealed block after synchronous reentry probes have finished.
    fn view(&self, _: u64, index: u32) -> ComResult<neocogi_com_sdk::ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        ComResult::from_fn(|| {
            if index != 0 {
                return Err(NC_E_INVALID_ARG);
            }
            assert_eq!(self.input.extent.size().into_result()?, SIZE);
            assert_no_bootstrap(&self.input.editing.query()?);
            drop(self.input.retire.borrow_mut().take());
            self.input.reentries.set(self.input.reentries.get() + 1);
            Ok(self.block.as_com_ref())
        })
    }
}
/// Small physical viewport keeps this GPU lifetime/order gate fast on software drivers too.
const SIZE: Size = Size { width: 64, height: 64 };
/// Exact info for atlas background, background image, mesh and a small foreground image.
fn info() -> RenderInfo {
    RenderInfo {
        size: SIZE,
        clear: 0xff00ff00,
        invocation: 1,
        block_count: 1,
    }
}
/// Captures a generic procedural triangle; all application shader semantics live in this fixture.
fn graphics(resources: &ComArc<IRenderResourcesAbi>, device: &mut IRenderDeviceWrapper, root: RenderViewRoot) -> ComBox<IRenderViewBlockAbi> {
    let code = Bytes::source(
        br#"(module
  (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
    (let p ((array vec2 3) (vec2 (- 0.9) (- 0.9)) (vec2 0.9 (- 0.9)) (vec2 0.0 0.9)))
    (return (vec4 (index p i) 0.5 1.0)))
  (fragment fs () (returns vec4 (location 0)) (return (vec4 0.0 0.0 1.0 1.0))))"#
            .to_vec(),
    );
    let vs = device
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Vertex,
            code.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"vs"),
        )
        .unwrap();
    let fs = device
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Fragment,
            code.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"fs"),
        )
        .unwrap();
    let descriptor = PipelineDesc::default().source().unwrap();
    let pipeline = device
        .create_pipeline(resources.as_com_ref(), descriptor.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root, resources.as_com_ref()).into_result().unwrap();
    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    device.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let block = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    block
}
/// Construct an explicit framebuffer-view target and independently controlled group through COM.
fn framebuffer_group(
    factory: &mut IRenderDeviceWrapper,
    limits: RenderGroupLimits,
    permissions: RenderGroupPermissions,
) -> neocogi_com_sdk::ComBox<IRenderResourceGroupAbi> {
    let surface = factory.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    factory.create_group(limits, surface.as_com_ref(), permissions).into_result().unwrap()
}

/// Real native resources survive reentry, owner rejection, retries and public-window release with exact cleanup.
#[test]
#[ignore = "requires a native SDL display; use SDL_VIDEODRIVER=offscreen for Glow or a native display for Vulkan/WGPU"]
fn native_order_ownership_reentry_and_final_release() {
    let _session = native_session();
    let platform = PlatformObject::new();
    let mut native = platform.window("COM GPU acceptance", SIZE).unwrap();
    // SAFETY: this fixture called the built-in constructor in this binary.
    let probe = unsafe { testing::NativeProbe::observe(&mut native.device) };
    let input_route = (native.sdl().window.clone(), native.sdl().host.clone());
    let window = Rc::new(ComBox::<IPlatformWindowAbi>::new(native));
    assert_no_bootstrap(&window.clipboard().into_result().unwrap().query().unwrap());
    input_delivery(&window, input_route);
    let mut window = Rc::try_unwrap(window).ok().unwrap();
    assert!(window.query_mut::<IRenderDeviceAbi>().is_err());
    let mut device = window.device().into_result().unwrap();
    let extent = device.extent().into_result().unwrap();
    assert_no_bootstrap(&extent.query().unwrap());
    assert!(extent.query::<IPlatformWindowAbi>().is_err());
    let controller = framebuffer_group(&mut device, Default::default(), Default::default());
    let resources = controller.resources().into_result().unwrap();
    let driver = device.driver_identity().into_result().unwrap();
    assert_eq!(identity(&driver), identity(&extent.driver_identity().into_result().unwrap()));
    assert_eq!(identity(&driver), identity(&resources.driver_identity().into_result().unwrap()));
    let initialized = device.create_image(Size { width: 1, height: 1 }, InitialGpuData::None).unwrap();
    assert_eq!(initialized.size().into_result().unwrap(), Size { width: 1, height: 1 });
    assert_no_bootstrap(&initialized.query().unwrap());
    assert_eq!(identity(&driver), identity(&initialized.driver_identity().into_result().unwrap()));
    drop(initialized);
    let root = Rect { x: 0, y: 0, width: 64, height: 64 };
    let block = graphics(&resources, &mut device, RenderViewRoot { local: root, target: root });
    let background = device
        .create_image(
            Size { width: 1, height: 1 },
            InitialGpuData::Some(neocogi_platform::render::source::Bytes::source([0, 255, 0, 255].to_vec()).as_com_ref()),
        )
        .map_err(|error| error.status)
        .unwrap();
    let spare = device
        .create_image(
            Size { width: 1, height: 1 },
            InitialGpuData::Some(neocogi_platform::render::source::Bytes::source([0; 4].to_vec()).as_com_ref()),
        )
        .map_err(|error| error.status)
        .unwrap();
    let spare_key = identity(&spare);
    let input = Rc::new(Input {
        extent: extent.clone(),
        editing: resources.clone(),
        retire: RefCell::new(Some(spare)),
        reentries: Cell::new(0),
    });
    let stream: ComArc<IRenderStreamAbi> = ComArc::new(Stream { block, input: input.clone() });
    device.render_window(info(), stream.as_com_ref()).map_err(|error| error.status).unwrap();
    assert_eq!(input.reentries.get(), 1);
    {
        assert!(!probe.contains_image(device.as_com_mut(), spare_key));
        assert!(probe.local(device.as_com_mut()).unwrap().prepared_is_empty());
        #[cfg(feature = "glow")]
        {
            let pixels = probe.pixels(device.as_com_mut()).unwrap();
            assert_eq!(&pixels[(32 * 64 + 32) * 4..][..4], &[0, 0, 255, 255]);
            assert_eq!(&pixels[(2 * 64 + 2) * 4..][..4], &[0, 255, 0, 255]);
        }
    }
    // The foreign scene has a valid ABI but belongs to a different native window/context.
    let mut foreign = platform.window("COM foreign resource owner", SIZE).unwrap();
    // SAFETY: the same direct constructor created this second native device.
    let foreign_device = unsafe { testing::NativeProbe::observe(&mut foreign.device) };
    let mut other = foreign.device().into_result().unwrap();
    assert!(probe.local(other.as_com_mut()).is_err());
    let foreign_controller = framebuffer_group(&mut other, Default::default(), Default::default());
    let foreign_resources = foreign_controller.resources().into_result().unwrap();
    let foreign_block = graphics(&foreign_resources, &mut other, RenderViewRoot { local: root, target: root });
    let foreign_texture = other.create_image(Size { width: 1, height: 1 }, InitialGpuData::None).unwrap();
    let ui_domain = framebuffer_group(
        &mut device,
        RenderGroupLimits::default(),
        RenderGroupPermissions {
            import_images: true,
            ..RenderGroupPermissions::none()
        },
    );
    assert!(matches!(
        device
            .import_texture(ui_domain.resources().into_result().unwrap().as_com_ref(), foreign_texture.as_com_ref())
            .map_err(|error| error.status),
        Err(RENDER_E_OWNER)
    ));
    drop((ui_domain, foreign_texture));
    let foreign_stream = ComArc::<IRenderStreamAbi>::new(Stream {
        block: foreign_block,
        input: input.clone(),
    });
    let failure = device.render_window_result(info(), foreign_stream.as_com_ref()).into_result().unwrap();
    let failure = check_outcome(&failure, "render").unwrap_err();
    assert_eq!(failure.status, RENDER_E_OWNER);
    assert!(failure.message.contains("frame preparation"));
    // Hold the foreign block across its device teardown.
    // A failed frame must not poison the next explicit native submission.
    device.render_window(info(), stream.as_com_ref()).map_err(|error| error.status).unwrap();
    // Replaying sealed data and replacing it with another immutable block must keep ordering
    // and native lifetime valid without retaining any public shader/pipeline owner.
    for _ in 0..4 {
        device.render_window(info(), stream.as_com_ref()).map_err(|error| error.status).unwrap();
    }
    let replacement = graphics(&resources, &mut device, RenderViewRoot { local: root, target: root });
    drop(stream);
    let stream = ComArc::<IRenderStreamAbi>::new(Stream { block: replacement, input: input.clone() });
    for _ in 0..3 {
        device.render_window(info(), stream.as_com_ref()).map_err(|error| error.status).unwrap();
    }
    assert_ne!(identity(&driver), identity(&other.driver_identity().into_result().unwrap()));
    // Leave the second window with pending capture work, an untaken texture
    // and a partially written map. The original window remains usable.
    use neocogi_com_sdk::ComOption;
    let mut untaken = other.create_image_result(Size { width: 1, height: 1 }, ComOption::None).into_result().unwrap();
    check_outcome(&untaken, "image").unwrap();
    let target = other.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let mut buffer = other
        .create_buffer(
            foreign_resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 16,
                usage: GpuBufferUsage::UNIFORM,
                update: GpuBufferUpdate::Dynamic,
            },
            ComOption::None,
        )
        .into_result()
        .unwrap();
    let supported = foreign
        .targets()
        .into_result()
        .unwrap()
        .target_info(target.as_com_ref())
        .into_result()
        .unwrap()
        .window_capture;
    let mut other = foreign.device().into_result().unwrap();
    let mut map = other
        .begin_map(
            buffer.as_com_mut(),
            GpuMapInfo {
                offset: 0,
                byte_len: 16,
                mode: GpuMapMode::Write,
                invalidate: GpuInvalidate::Preserve,
                explicit_flush: false,
                unsynchronized: true,
            },
        )
        .into_result()
        .unwrap();
    other
        .write_map(map.as_com_mut(), NcCopyFromBufferOffset::new(0, &[42; 4]))
        .into_result()
        .unwrap();
    let capture = if supported == GpuSupport::Unsupported {
        ComOption::None
    } else {
        ComOption::Some(Rect { x: 0, y: 0, width: 2, height: 2 })
    };
    let submission = other
        .submit_window_result(GpuPassInfo::window(SIZE, 1, 1, [0.; 4]), foreign_stream.as_com_ref(), capture)
        .into_result()
        .unwrap();
    check_outcome(&submission, "submit").unwrap();
    drop(foreign);
    assert!(!foreign_device.is_alive());
    assert!(!foreign_device.native_alive());
    assert_eq!(
        window.completion().into_result().unwrap().poll(submission.as_com_ref()).into_result(),
        Err(RENDER_E_OWNER)
    );
    let mut device = window.device().into_result().unwrap();
    assert_eq!(device.cancel_map(map.as_com_mut()).into_result(), Err(RENDER_E_OWNER));
    let stale = untaken.take_texture().into_result().unwrap();
    assert_eq!(stale.size().into_result().unwrap(), Size { width: 1, height: 1 });
    drop((map, buffer, target, submission, stale));
    // A stale block cannot be replayed or disturb the surviving context.
    let failure = device.render_window(info(), foreign_stream.as_com_ref()).unwrap_err();
    assert_eq!(failure.status, RENDER_E_OWNER);
    drop((foreign_resources, foreign_controller, foreign_stream));
    device.render_window(info(), stream.as_com_ref()).unwrap();
    let open = device.begin_frame().into_result().unwrap();
    drop((window, platform));
    assert!(!probe.is_alive());
    assert!(!probe.native_alive());
    assert_eq!(background.size().into_result().unwrap(), Size { width: 1, height: 1 });
    assert_eq!(identity(&driver), identity(&background.driver_identity().into_result().unwrap()));
    assert_eq!(identity(&driver), identity(&extent.driver_identity().into_result().unwrap()));
    assert_eq!(extent.size().into_result().err(), Some(neocogi_com_sdk::NC_E_DROPPED));
    drop((stream, background, open, input, resources, controller, extent));
    assert!(!probe.native_alive());
}

#[com_object(persist = false, interfaces(IInputSink))]
/// Concrete destination observes delivery, optionally reentering the same native window once.
struct InputProbe {
    /// Reentry target belongs to this short-lived test sink, never to a platform registration.
    window: Option<Rc<ComBox<IPlatformWindowAbi>>>,
    /// A harmless destination allows nested polling without giving the probe a reference to itself.
    empty: Option<ComArc<IInputSinkAbi>>,
    /// Copied attempted inputs remain visible after the sink is released.
    received: Rc<RefCell<Vec<(UiInput, String)>>>,
    /// Injects one delivery error so the remaining native queue can be checked independently.
    fail: Cell<bool>,
}
impl IInputSink for InputProbe {
    /// Records the attempted transition before checking recursive polling and returning the injected error.
    fn input(&self, event: UiInput, text: NcCopyFromBufferOffset<'_, u8>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.received
                .borrow_mut()
                .push((event, std::str::from_utf8(text.as_slice()).unwrap().to_owned()));
            if let Some(window) = &self.window {
                assert_eq!(window.poll(self.empty.as_ref().unwrap().as_com_ref()), ComResult::Err(PLATFORM_E_BUSY));
            }
            if self.fail.replace(false) { Err(NC_E_INVALID_ARG) } else { Ok(()) }
        })
    }
}
/// Runs inside the existing single SDL/GPU test thread; no parallel native event pump is constructed.
fn input_delivery(window: &Rc<ComBox<IPlatformWindowAbi>>, (native, host): (sdl2::video::Window, Rc<NativeHost>)) {
    let received = Rc::new(RefCell::new(Vec::new()));
    let empty: ComArc<IInputSinkAbi> = ComArc::new(InputProbe {
        window: None,
        empty: None,
        received: received.clone(),
        fail: Cell::new(false),
    });
    // Drain construction/focus events before inserting a deterministic pair of Unicode commits.
    while window.poll(empty.as_com_ref()).into_result().unwrap() == PollStatus::Event {}
    received.borrow_mut().clear();
    let id = native.id();
    for event in [
        sdl2::event::Event::TextInput {
            timestamp: 0,
            window_id: id,
            text: "first é".to_owned(),
        },
        sdl2::event::Event::TextInput {
            timestamp: 0,
            window_id: id,
            text: "second ☃".to_owned(),
        },
    ] {
        host.queues.borrow_mut().get_mut(&id).unwrap().push(event);
    }
    let sink: ComArc<IInputSinkAbi> = ComArc::new(InputProbe {
        window: Some(window.clone()),
        empty: Some(empty),
        received: received.clone(),
        fail: Cell::new(true),
    });
    assert_eq!(window.poll(sink.as_com_ref()), ComResult::Err(NC_E_INVALID_ARG));
    assert_eq!(window.poll(sink.as_com_ref()), ComResult::Ok(PollStatus::Event));
    while window.poll(sink.as_com_ref()).into_result().unwrap() == PollStatus::Event {}
    assert_eq!(
        &*received.borrow(),
        &[(UiInput::Text, "first é".to_owned()), (UiInput::Text, "second ☃".to_owned())]
    );
    assert_eq!(
        window.text_input(TextInputArea::Area(Rect { x: 0, y: 0, width: -1, height: 1 })),
        ComResult::Err(NC_E_INVALID_ARG)
    );
    // Actual SDL event storage and routing must deliver the canonical horizontal sign once.
    // The unit translator matrix covers all axes/scales; this establishes the production COM boundary.
    received.borrow_mut().clear();
    let events = sdl2::init().unwrap().event().unwrap();
    for direction in [sdl2::mouse::MouseWheelDirection::Normal, sdl2::mouse::MouseWheelDirection::Flipped] {
        events
            .push_event(sdl2::event::Event::MouseWheel {
                timestamp: 0,
                window_id: id,
                which: 0,
                x: 1,
                y: 0,
                precise_x: 1.,
                precise_y: 0.,
                direction,
                mouse_x: 0,
                mouse_y: 0,
            })
            .unwrap();
    }
    while window.poll(sink.as_com_ref()).into_result().unwrap() == PollStatus::Event {}
    let physical = window.size().into_result().unwrap();
    let logical = native.size();
    let pixels = (30. * f64::from(physical.width) / f64::from(logical.0.max(1))).trunc() as i32;
    assert_eq!(
        &*received.borrow(),
        &[
            (UiInput::Scroll(Point { x: pixels, y: 0 }), String::new()),
            (UiInput::Scroll(Point { x: -pixels, y: 0 }), String::new()),
        ]
    );
    drop(sink);
    // No platform-owned sink reference remains after synchronous delivery.
    assert_eq!(Rc::strong_count(&received), 1);
}

#[com_object(persist = false, interfaces(IGpuDataSource))]
/// A source may observe size while the device copies initial pixels.
struct InitialSource {
    /// Independent size observer.
    extent: ComArc<IRenderExtentAbi>,
    /// Confirms that the generated callback ran.
    calls: Rc<Cell<u32>>,
}
impl IGpuDataSource for InitialSource {
    fn byte_count(&self) -> ComResult<u64, NcStatus> {
        self.calls.set(self.calls.get() + 1);
        assert_eq!(self.extent.size().into_result().unwrap(), SIZE);
        assert_no_bootstrap(&self.extent.query().unwrap());
        ComResult::Ok(4)
    }
    fn read(&self, mut output: neocogi_com_sdk::NcOutputWriter<'_, u8>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            if output.offset() != 0 || output.capacity() != 4 {
                return Err(NC_E_INVALID_ARG);
            }
            output.extend_from_slice(&[0; 4])
        })
    }
}

/// Ordinary optional image sources cross real COM while native execution remains detached and recoverable.
#[test]
#[ignore = "requires a native renderer; run with SDL_VIDEODRIVER=offscreen for GL"]
fn ordinary_image_source_reentry_cannot_acquire_the_native_renderer() {
    let _session = native_session();
    let platform = PlatformObject::new();
    let mut window = platform.window("initial source", SIZE).unwrap();
    let mut device = window.device().into_result().unwrap();
    let empty: ComArc<IRenderStreamAbi> = ComArc::new(Empty);
    let calls = Rc::new(Cell::new(0));
    let source: ComArc<IGpuDataSourceAbi> = ComArc::new(InitialSource {
        extent: device.extent().into_result().unwrap(),
        calls: calls.clone(),
    });
    let image = device
        .create_image(Size { width: 1, height: 1 }, InitialGpuData::Some(source.as_com_ref()))
        .unwrap();
    assert!(calls.get() > 0);
    assert_eq!(image.size().into_result().unwrap(), Size { width: 1, height: 1 });
    device.render_window(RenderInfo { block_count: 0, ..info() }, empty.as_com_ref()).unwrap();
}

/// The former split API must fail at root interface selection before any
/// window factory or backend code can be called.
#[test]
fn split_window_abi_is_rejected_before_activation() {
    use neocogi_com_sdk::ComInterface;
    const PREVIOUS: [u8; 32] = [
        0x0d, 0x3f, 0x44, 0x3e, 0xa3, 0x46, 0x22, 0xc3, 0xab, 0x49, 0xb6, 0x5b, 0x96, 0x3b, 0x16, 0xd6, 0x88, 0x99, 0x22, 0x3c, 0x44, 0x53, 0x7f, 0x3c, 0x62,
        0xac, 0xb7, 0x9d, 0x61, 0x34, 0x8e, 0xed,
    ];
    let root: ComArc<PlatformAbi> = ComArc::new(PlatformObject::new());
    assert_eq!(
        root.supports_interface_bytes(PlatformAbi::INTERFACE_ID.iid, &PREVIOUS),
        Err(neocogi_com_sdk::NC_E_ABI_VERSION)
    );
    assert!(root.supports_interface_id(&PlatformAbi::INTERFACE_ID).is_ok());
}
