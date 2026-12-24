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
    use crate::render::{backend::abi::*, platform::assembly::*, shader::ir::IShaderWriterV1Abi};
    assert!(owner.query::<IRenderBackendAbi>().is_err());
    assert!(owner.query::<IDrawableAbi>().is_err());
    assert!(owner.query::<IDrawableSourceAbi>().is_err());
    assert!(owner.query::<INativeWindowTargetAbi>().is_err());
    assert!(owner.query::<IGlesContextAbi>().is_err());
    assert!(owner.query::<IPlatformAssemblyAbi>().is_err());
    assert!(owner.query::<IWindowAttachmentFactoryAbi>().is_err());
    assert!(owner.query::<IHostWindowAbi>().is_err());
    assert!(owner.query::<IShaderWriterV1Abi>().is_err());
}

/// Shared ordered stream fixture can inject native reentry and release a resource during block access.
struct Input {
    /// A harmless empty stream supplies nested calls without creating a self-owning COM cycle.
    empty: ComArc<IRenderStreamAbi>,
    /// Renderer capability reentered during vertices(), before any native frame may be acquired.
    renderer: ComArc<IRendererAbi>,
    /// Resource creation must reject reentry during native frame preparation.
    editing: ComArc<IRenderResourcesAbi>,
    /// Final release occurs while native state is detached, exercising deferred texture deletion.
    retire: RefCell<Option<ComArc<ITextureAbi>>>,
    /// Observes retirement without retaining the device through fixture bookkeeping.
    device: Weak<Device>,
    /// Confirms the source actually executed the nested operations.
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
            assert_eq!(
                self.input.renderer.render(info(), self.input.empty.as_com_ref()).map_err(|error| error.status),
                Err(RENDER_E_BUSY)
            );
            let factory: ComArc<ITextureFactoryAbi> = self.input.renderer.query()?;
            assert_eq!(
                factory
                    .create_texture(
                        Size { width: 1, height: 1 },
                        InitialGpuData::Some(neocogi_platform::render::source::Bytes::source(vec![0; 4]).as_com_ref())
                    )
                    .map_err(|error| error.status)
                    .unwrap_err(),
                RENDER_E_BUSY
            );
            assert_eq!(
                self.input
                    .editing
                    .create_static_buffer(
                        GpuBufferDesc::Vertex { byte_len: 4 },
                        neocogi_platform::render::source::Bytes::source(vec![0; 4]).as_com_ref()
                    )
                    .into_result()
                    .err(),
                Some(RENDER_E_BUSY)
            );
            let retire = self.input.retire.borrow_mut().take();
            let retired = retire.as_ref().map(identity);
            drop(retire);
            if let Some(key) = retired {
                assert!(!self.input.device.upgrade().unwrap().textures.borrow().contains_key(&key));
            }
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
fn graphics(resources: &ComArc<IRenderResourcesAbi>, broker: &ComArc<IRenderViewBrokerAbi>, root: RenderViewRoot) -> ComBox<IRenderViewBlockAbi> {
    let code = Bytes::source(
        br#"(module
  (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
    (let p ((array vec2 3) (vec2 (- 0.9) (- 0.9)) (vec2 0.9 (- 0.9)) (vec2 0.0 0.9)))
    (return (vec4 (index p i) 0.5 1.0)))
  (fragment fs () (returns vec4 (location 0)) (return (vec4 0.0 0.0 1.0 1.0))))"#
            .to_vec(),
    );
    let vs = resources
        .create_shader(GpuShaderStage::Vertex, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fs = resources
        .create_shader(GpuShaderStage::Fragment, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    let descriptor = PipelineDesc::default().source().unwrap();
    let pipeline = resources
        .create_pipeline(descriptor.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let mut frame = broker.begin_frame().into_result().unwrap();
    let mut session = frame.begin_view(root, resources.as_com_ref()).into_result().unwrap();
    let mut view = session.view().into_result().unwrap();
    view.bind_pipeline(pipeline.as_com_ref()).into_result().unwrap();
    view.draw(3, 1, 0).into_result().unwrap();
    view.finish().into_result().unwrap();
    let block = session.take_block().into_result().unwrap();
    frame.finish().into_result().unwrap();
    block
}
/// Construct an explicit framebuffer-view target and independently controlled group through COM.
fn framebuffer_group(
    factory: &ComArc<IRenderResourceGroupFactoryAbi>,
    limits: RenderGroupLimits,
    permissions: RenderGroupPermissions,
) -> neocogi_com_sdk::ComBox<IRenderResourceGroupAbi> {
    let surface = factory
        .query::<IRenderSurfaceFactoryAbi>()
        .unwrap()
        .create_surface(RenderSurfaceDesc::Framebuffer)
        .into_result()
        .unwrap();
    factory.create_group(limits, surface.as_com_ref(), permissions).into_result().unwrap()
}

/// Real native resources survive reentry, owner rejection, retries and public-window release with exact cleanup.
#[test]
#[ignore = "requires a native SDL display; use SDL_VIDEODRIVER=offscreen for Glow or a native display for Vulkan/WGPU"]
fn native_order_ownership_reentry_and_final_release() {
    let _session = native_session();
    let platform = PlatformObject::new();
    let native = platform.window("COM GPU acceptance", SIZE).unwrap();
    let device = Rc::downgrade(&native.device);
    assert_no_bootstrap(&native.extent.query().unwrap());
    assert!(native.extent.query::<IRendererAbi>().is_err());
    assert!(native.extent.query::<IPlatformWindowAbi>().is_err());
    assert!(native.extent.query::<crate::render::backend::abi::IRenderEndpointAbi>().is_err());
    let endpoint = &native.attached.endpoint;
    assert_no_bootstrap(&endpoint.query().unwrap());
    assert!(endpoint.query::<IPlatformWindowAbi>().is_err());
    let backend_key = identity(endpoint);
    let input_route = (native.sdl().window.clone(), native.sdl().host.clone());
    let unknown = ComArc::<neocogi_com_sdk::IUnknown>::new(native);
    {
        let window: ComArc<IPlatformWindowAbi> = unknown.query().unwrap();
        assert_no_bootstrap(&unknown);
        assert_ne!(identity(&window), backend_key);
        assert!(window.query::<crate::render::backend::abi::IRenderEndpointAbi>().is_err());
        assert!(unknown.query::<IRenderHostAbi>().is_err());
        let graphics = window.graphics_host().into_result().unwrap();
        assert_no_bootstrap(&graphics.query().unwrap());
        let recording = graphics.recording_broker().into_result().unwrap();
        assert_no_bootstrap(&recording.query().unwrap());
        assert!(recording.query::<IRendererAbi>().is_err());
        assert!(graphics.query::<IPlatformWindowAbi>().is_err());
        assert!(graphics.query::<IRendererAbi>().is_err());
        assert!(graphics.query::<ITextureFactoryAbi>().is_err());
        assert!(graphics.query::<IRenderResourceGroupFactoryAbi>().is_ok());
        assert!(graphics.query::<IRenderSurfaceFactoryAbi>().is_ok());
        assert!(graphics.query::<ITextClipboardAbi>().is_err());
        let private_ui = framebuffer_group(
            &graphics.query().unwrap(),
            RenderGroupLimits::default(),
            RenderGroupPermissions {
                clear_color: true,
                write_color: true,
                write_resources: true,
                import_images: true,
                ..RenderGroupPermissions::none()
            },
        );
        assert!(private_ui.resources().into_result().unwrap().query::<IRenderHostAbi>().is_err());
        assert!(unknown.query::<ITextClipboardAbi>().is_err());
        let clipboard = window.clipboard().into_result().unwrap();
        assert_no_bootstrap(&clipboard.query().unwrap());
        assert!(clipboard.query::<IRendererAbi>().is_err());
        assert!(clipboard.query::<IPlatformWindowAbi>().is_err());
        assert!(clipboard.query::<ITextureFactoryAbi>().is_err());
        assert!(clipboard.query::<IRenderSurfaceFactoryAbi>().is_err());
        assert!(clipboard.query::<IRenderResourceGroupFactoryAbi>().is_err());
        assert!(clipboard.query::<IRenderHostAbi>().is_err());
    }
    input_delivery(&unknown, input_route);
    let renderer: ComArc<IRendererAbi> = unknown.query().unwrap();
    let factory: ComArc<ITextureFactoryAbi> = unknown.query().unwrap();
    let groups: ComArc<IRenderResourceGroupFactoryAbi> = unknown.query().unwrap();
    for key in [identity(&renderer), identity(&groups), identity(&factory)] {
        assert_eq!(key, identity(&unknown));
    }
    let controller = framebuffer_group(&groups, RenderGroupLimits::default(), RenderGroupPermissions::default());
    let resources = controller.resources().into_result().unwrap();
    let driver = renderer.driver_identity().into_result().unwrap();
    assert_eq!(identity(&driver), identity(&factory.driver_identity().into_result().unwrap()));
    assert_eq!(identity(&driver), identity(&groups.driver_identity().into_result().unwrap()));
    assert_eq!(identity(&driver), identity(&resources.driver_identity().into_result().unwrap()));
    let initialized = factory
        .create_texture(Size { width: 1, height: 1 }, InitialGpuData::None)
        .map_err(|error| error.status)
        .unwrap();
    assert_eq!(initialized.size().into_result().unwrap(), Size { width: 1, height: 1 });
    assert_eq!(identity(&driver), identity(&initialized.driver_identity().into_result().unwrap()));
    assert!(driver.query::<IRendererAbi>().is_err());
    assert!(driver.query::<IRenderHostAbi>().is_err());
    drop(initialized);
    let broker = unknown
        .query::<IPlatformWindowAbi>()
        .unwrap()
        .graphics_host()
        .into_result()
        .unwrap()
        .recording_broker()
        .into_result()
        .unwrap();
    let root = Rect { x: 0, y: 0, width: 64, height: 64 };
    let block = graphics(&resources, &broker, RenderViewRoot { local: root, target: root });
    let background = factory
        .create_texture(
            Size { width: 1, height: 1 },
            InitialGpuData::Some(neocogi_platform::render::source::Bytes::source([0, 255, 0, 255].to_vec()).as_com_ref()),
        )
        .map_err(|error| error.status)
        .unwrap();
    let spare = factory
        .create_texture(
            Size { width: 1, height: 1 },
            InitialGpuData::Some(neocogi_platform::render::source::Bytes::source([0; 4].to_vec()).as_com_ref()),
        )
        .map_err(|error| error.status)
        .unwrap();
    let spare_key = identity(&spare);
    let input = Rc::new(Input {
        empty: ComArc::new(Empty),
        renderer: renderer.clone(),
        editing: resources.clone(),
        retire: RefCell::new(Some(spare)),
        device: device.clone(),
        reentries: Cell::new(0),
    });
    let stream: ComArc<IRenderStreamAbi> = ComArc::new(Stream { block, input: input.clone() });
    renderer.render(info(), stream.as_com_ref()).map_err(|error| error.status).unwrap();
    assert_eq!(input.reentries.get(), 1);
    {
        let owner = device.upgrade().unwrap();
        assert!(!owner.textures.borrow().contains_key(&spare_key));
        assert!(owner.prepared_is_empty());
        #[cfg(feature = "glow")]
        {
            let mut access = owner.access().unwrap();
            let pixels = access.state().gpu.last_pixels();
            assert_eq!(&pixels[(32 * 64 + 32) * 4..][..4], &[0, 0, 255, 255]);
            assert_eq!(&pixels[(2 * 64 + 2) * 4..][..4], &[0, 255, 0, 255]);
        }
    }
    // The foreign scene has a valid ABI but belongs to a different native window/context.
    let foreign = platform.window("COM foreign resource owner", SIZE).unwrap();
    let foreign_device = Rc::downgrade(&foreign.device);
    let foreign = ComArc::<neocogi_com_sdk::IUnknown>::new(foreign);
    let foreign_groups: ComArc<IRenderResourceGroupFactoryAbi> = foreign.query().unwrap();
    let foreign_controller = framebuffer_group(&foreign_groups, RenderGroupLimits::default(), RenderGroupPermissions::default());
    let foreign_resources = foreign_controller.resources().into_result().unwrap();
    let foreign_broker = foreign
        .query::<IPlatformWindowAbi>()
        .unwrap()
        .graphics_host()
        .into_result()
        .unwrap()
        .recording_broker()
        .into_result()
        .unwrap();
    let foreign_block = graphics(&foreign_resources, &foreign_broker, RenderViewRoot { local: root, target: root });
    let foreign_factory: ComArc<ITextureFactoryAbi> = foreign.query().unwrap();
    let foreign_texture = foreign_factory
        .create_texture(
            Size { width: 1, height: 1 },
            InitialGpuData::Some(neocogi_platform::render::source::Bytes::source([0; 4].to_vec()).as_com_ref()),
        )
        .map_err(|error| error.status)
        .unwrap();
    let graphics_host = unknown.query::<IPlatformWindowAbi>().unwrap().graphics_host().into_result().unwrap();
    let ui_domain = framebuffer_group(
        &graphics_host.query().unwrap(),
        RenderGroupLimits::default(),
        RenderGroupPermissions {
            import_images: true,
            ..RenderGroupPermissions::none()
        },
    );
    assert!(matches!(
        graphics_host
            .import_texture(ui_domain.resources().into_result().unwrap().as_com_ref(), foreign_texture.as_com_ref())
            .map_err(|error| error.status),
        Err(RENDER_E_OWNER)
    ));
    drop((ui_domain, graphics_host, foreign_texture));
    let foreign_stream = ComArc::<IRenderStreamAbi>::new(Stream {
        block: foreign_block,
        input: input.clone(),
    });
    let failure = renderer.render_result(info(), foreign_stream.as_com_ref()).into_result().unwrap();
    let failure = check_outcome(&failure, "render").unwrap_err();
    assert_eq!(failure.status, RENDER_E_OWNER);
    assert!(failure.message.contains("frame preparation"));
    drop(foreign_stream);
    // A failed frame must not poison the next explicit native submission.
    renderer.render(info(), stream.as_com_ref()).map_err(|error| error.status).unwrap();
    // Replaying sealed data and replacing it with another immutable block must keep ordering
    // and native lifetime valid without retaining any public shader/pipeline owner.
    for _ in 0..4 {
        renderer.render(info(), stream.as_com_ref()).map_err(|error| error.status).unwrap();
    }
    let replacement = graphics(&resources, &broker, RenderViewRoot { local: root, target: root });
    drop(stream);
    let stream = ComArc::<IRenderStreamAbi>::new(Stream { block: replacement, input: input.clone() });
    for _ in 0..3 {
        renderer.render(info(), stream.as_com_ref()).map_err(|error| error.status).unwrap();
    }
    drop((foreign_resources, foreign_controller, foreign_groups, foreign_broker, foreign_factory, foreign));
    assert!(foreign_device.upgrade().is_none());
    let physical = Rc::downgrade(&device.upgrade().unwrap().access().unwrap().state().gpu.core());
    drop((stream, input, resources, controller, groups, broker, factory, renderer, unknown, platform));
    assert!(device.upgrade().is_none(), "immutable images must release the driver facade");
    assert!(physical.upgrade().is_some(), "image retains its physical native lifetime");
    drop(background);
    assert!(physical.upgrade().is_none(), "metadata and weak registry cannot retain the physical core");
}

#[com_object(persist = false, interfaces(IInputSink))]
/// Concrete destination observes delivery, optionally reentering the same native window once.
struct InputProbe {
    /// Reentry target belongs to this short-lived test sink, never to a platform registration.
    window: Option<ComArc<IPlatformWindowAbi>>,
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
fn input_delivery(unknown: &ComArc<IUnknown>, (native, host): (sdl2::video::Window, Rc<NativeHost>)) {
    let window: ComArc<IPlatformWindowAbi> = unknown.query().unwrap();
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
/// Foreign byte callbacks must observe the same detached native transaction as stream callbacks.
struct InitialReentry {
    /// Rendering here must reject before acquiring or clearing another target.
    renderer: ComArc<IRendererAbi>,
    /// Zero-block stream needs no logical graphics resource ownership.
    empty: ComArc<IRenderStreamAbi>,
    /// Proves the actual generated source getter executed, rather than merely receiving Busy early.
    calls: Rc<Cell<u32>>,
}
impl IGpuDataSource for InitialReentry {
    fn byte_count(&self) -> ComResult<u64, NcStatus> {
        self.calls.set(self.calls.get() + 1);
        assert_eq!(
            self.renderer
                .render(RenderInfo { block_count: 0, ..info() }, self.empty.as_com_ref())
                .map_err(|error| error.status),
            Err(RENDER_E_BUSY)
        );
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
    let native = platform.window("initial source reentry", SIZE).unwrap();
    let window = ComArc::<neocogi_com_sdk::IUnknown>::new(native);
    let renderer: ComArc<IRendererAbi> = window.query().unwrap();
    let factory: ComArc<ITextureFactoryAbi> = window.query().unwrap();
    let empty: ComArc<IRenderStreamAbi> = ComArc::new(Empty);
    let calls = Rc::new(Cell::new(0));
    let source: ComArc<IGpuDataSourceAbi> = ComArc::new(InitialReentry {
        renderer: renderer.clone(),
        empty: empty.clone(),
        calls: calls.clone(),
    });
    let image = factory
        .create_texture(Size { width: 1, height: 1 }, InitialGpuData::Some(source.as_com_ref()))
        .map_err(|error| error.status)
        .unwrap();
    assert!(calls.get() > 0);
    assert_eq!(image.size().into_result().unwrap(), Size { width: 1, height: 1 });
    renderer
        .render(RenderInfo { block_count: 0, ..info() }, empty.as_com_ref())
        .map_err(|error| error.status)
        .unwrap();
}
