//! Exercise both linked entry points across the generated COM boundary.
use super::*;
use crate::platform::tests::native_session;
use neocogi_com_sdk::{NC_E_DROPPED, NC_E_NOINTERFACE};

/// Independent switchable provider, retaining only an acquisition source.
#[com_object(persist = false, interfaces(IHostWindow))]
struct Host {
    /// A real physical generation with one active presenter.
    source: ComArc<IDrawableSourceAbi>,
    /// Host observations survive the application window and root.
    state: Rc<State>,
}
/// Test observations outlive host callbacks without a borrow across COM.
#[derive(Default)]
struct State {
    /// Fail registration after successful renderer construction.
    fail: Cell<bool>,
    /// Count actual route attempts, including deliberate rejection.
    attempts: Cell<usize>,
    /// Only the exclusive registration may clear the active route.
    active: Cell<bool>,
    /// Registration must drop before the presentation reservation.
    released: Cell<usize>,
    /// IME used the same extent as the application.
    ime: Cell<Option<Size>>,
    /// Return a legitimate, independent clipboard on the second query.
    independent: Cell<bool>,
}
/// This object has no renderer reference, so the assertion in Drop can
/// distinguish early release of presentation from correct field order.
#[com_object(persist=false,interfaces(IWindowRegistration),ownership=exclusive)]
struct Route {
    /// Reacquisition checks presentation ownership during teardown.
    source: ComArc<IDrawableSourceAbi>,
    /// Shared only with this host and the test.
    state: Rc<State>,
}
impl IWindowRegistration for Route {}
impl Drop for Route {
    fn drop(&mut self) {
        assert!(self.state.active.replace(false));
        let report = self.source.acquire_result(binding::profile().drawable).into_result().unwrap();
        assert_eq!(report.status().into_result().unwrap(), PLATFORM_E_BUSY.code());
        self.state.released.set(self.state.released.get() + 1);
    }
}
impl IHostWindow for Host {
    fn drawable_source(&self) -> ComResult<ComArc<IDrawableSourceAbi>, NcStatus> {
        ComResult::Ok(self.source.clone())
    }
    fn register_input(&self) -> ComResult<ComBox<IWindowRegistrationAbi>, NcStatus> {
        self.state.attempts.set(self.state.attempts.get() + 1);
        if self.state.fail.get() {
            return ComResult::Err(NC_E_DROPPED);
        }
        if self.state.active.replace(true) {
            return ComResult::Err(PLATFORM_E_BUSY);
        }
        ComResult::Ok(ComBox::new(Route {
            state: self.state.clone(),
            source: self.source.clone(),
        }))
    }
    fn clipboard(&self) -> ComResult<ComArc<ITextClipboardAbi>, NcStatus> {
        if self.state.independent.get() {
            ComResult::Ok(ComArc::new(Text))
        } else {
            ComResult::Ok(ComArc::new(Excess))
        }
    }
    fn poll(&self, destination: ComRef<'_, IInputSinkAbi>, extent: ComRef<'_, IWindowExtentAbi>) -> ComResult<PollStatus, NcStatus> {
        ComResult::from_fn(|| {
            assert!(extent.size().into_result()?.width > 0);
            destination.input(UiInput::Cancel, NcCopyFromBufferOffset::new(0, &[])).into_result()?;
            Ok(PollStatus::Event)
        })
    }
    fn text_input(&self, _: TextInputArea, extent: ComRef<'_, IWindowExtentAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.state.ime.set(Some(extent.size().into_result()?));
            Ok(())
        })
    }
}

/// A clipboard with an extra, forbidden projection must never escape.
#[com_object(persist = false, interfaces(ITextClipboard, IDrawable))]
struct Excess;
impl IDrawable for Excess {
    fn pixel_size(&self) -> ComResult<Size, NcStatus> {
        panic!("inspection must not use the drawable")
    }
}
impl ITextClipboard for Excess {
    fn read(&self, _: SharedBorrow<'_, IClipboardCompletionAbi>) -> ComResult<(), NcStatus> {
        panic!("unexpected read")
    }
    fn write(&self, _: NcCopyFromBufferOffset<'_, u8>, _: SharedBorrow<'_, IClipboardCompletionAbi>) -> ComResult<(), NcStatus> {
        panic!("unexpected write")
    }
}

/// A separate clipboard must remain usable even after host teardown.
#[com_object(persist = false, interfaces(ITextClipboard))]
struct Text;
impl ITextClipboard for Text {
    fn read(&self, receiver: SharedBorrow<'_, IClipboardCompletionAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| receiver.try_retain()?.complete(0, NcCopyFromBufferOffset::new(0, b"external")).into_result())
    }
    fn write(&self, _: NcCopyFromBufferOffset<'_, u8>, _: SharedBorrow<'_, IClipboardCompletionAbi>) -> ComResult<(), NcStatus> {
        panic!("unexpected write")
    }
}
/// Observe the forwarded read without an edge to the original host.
#[com_object(persist = false, interfaces(IClipboardCompletion))]
struct Receipt {
    /// Exact invocation count.
    calls: Rc<Cell<usize>>,
}
impl IClipboardCompletion for Receipt {
    fn complete(&self, status: i32, text: NcCopyFromBufferOffset<'_, u8>) -> ComResult<(), NcStatus> {
        assert_eq!(status, 0);
        assert_eq!(text.as_slice(), b"external");
        self.calls.set(self.calls.get() + 1);
        ComResult::Ok(())
    }
}

/// A recursive poll is rejected while a synchronous size query succeeds.
#[com_object(persist = false, interfaces(IInputSink))]
struct Sink {
    /// Held only for the duration of the input test.
    window: Rc<ComBox<IPlatformWindowAbi>>,
    /// The application observes the same size as the IME callback.
    size: Size,
}
impl IInputSink for Sink {
    fn input(&self, _: UiInput, _: NcCopyFromBufferOffset<'_, u8>) -> ComResult<(), NcStatus> {
        assert_eq!(self.window.size().into_result().unwrap(), self.size);
        let nested: ComArc<IInputSinkAbi> = ComArc::new(Self {
            window: self.window.clone(),
            size: self.size,
        });
        assert_eq!(self.window.poll(nested.as_com_ref()).into_result(), Err(PLATFORM_E_BUSY));
        ComResult::Ok(())
    }
}

/// A dependent access to a Device buffer needs a successful completion.
/// Keep submission failure distinct from a timeout or asynchronous failure.
fn wait_transfer(window: &mut ComBox<IApplicationHostAbi>, work: &ComBox<crate::render::abi::IGpuSubmissionAbi>, label: &str) {
    use crate::render::abi::GpuCompletion;
    check_outcome(work, label).unwrap();
    let mut queue = window.completion().into_result().unwrap();
    assert_eq!(
        queue.wait(work.as_com_ref(), 5_000_000_000).into_result(),
        Ok(GpuCompletion::Complete),
        "{label}"
    );
}

/// Round-trip an aligned, nonzero append offset through all four copy directions.
/// The odd width uses per-row native copies on wgpu. The same append
/// must also work after the first transfer has released its upload data.
fn direct_transfers(window: &mut ComBox<IApplicationHostAbi>) {
    use crate::render::abi::*;
    use neocogi_com_sdk::{ComOption, NcCopyFromBufferOffset, NcOutputBuffer};
    for width in [64u32, 63] {
        let len = width as usize * 8;
        let data: Vec<_> = (0..len).map(|n| (n * 13 + n / 256) as u8).collect();
        let mut encoder = window.encoder().into_result().unwrap();
        let _prefix = encoder.append_buffer(GpuBufferUsage::VERTEX, NcCopyFromBufferOffset::new(0, &[99; 12])).into_result().unwrap();
        let input = encoder.append_buffer(GpuBufferUsage::NONE, NcCopyFromBufferOffset::new(0, &data)).into_result().unwrap();
        let buffer = GpuBufferDesc { usage: GpuBufferUsage::VERTEX | GpuBufferUsage::UNIFORM, byte_len: len as u64 };
        let desc = GpuTextureDesc {
            usage: GpuTextureUsage::COPY_SRC | GpuTextureUsage::COPY_DST | GpuTextureUsage::SAMPLED,
            ..GpuTextureDesc::sampled_2d(Size { width: width as i32, height: 2 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Device)
        };
        let region = GpuTextureRegion { x: 0, y: 0, z: 0, mip: 0, width, height: 2, depth: 1 };
        let layout = GpuImageLayout::tightly_packed(width as u64 * 4, 2).unwrap();
        let mut device = window.device().into_result().unwrap();
        let mut a = device.create_texture(desc, ComOption::None).into_result().unwrap();
        let mut b = device.create_texture(desc, ComOption::None).into_result().unwrap();
        let mut packed = device.create_writable_buffer(buffer).into_result().unwrap();
        let mut out = device.create_writable_buffer(buffer).into_result().unwrap();
        let mut queue = window.transfer().into_result().unwrap();
        let before = crate::gpu::endpoint::DIRECT_COPIES.get();
        let unpack = queue.copy_buffer_to_texture_result(input.query_ref::<IGpuBufferAbi>().unwrap(), layout, a.as_com_mut(), region).into_result().unwrap();
        let copy = queue.copy_texture_result(a.as_com_ref(), b.as_com_mut(), GpuTextureCopy { src: region, dst: region }).into_result().unwrap();
        let pack = queue.copy_texture_to_buffer_result(b.as_com_ref(), region, packed.as_com_mut(), layout).into_result().unwrap();
        drop((a, b));
        for proof in [unpack, copy, pack] {
            wait_transfer(window, &proof, "direct image transfer");
        }
        let linear = window.transfer().into_result().unwrap().copy_buffer_result(
            packed.query_ref::<IGpuBufferAbi>().unwrap(), out.as_com_mut(),
            GpuBufferCopy { src_offset: 0, dst_offset: 0, byte_len: len as u64 },
        ).into_result().unwrap();
        drop(packed);
        wait_transfer(window, &linear, "direct buffer transfer");
        let count = crate::gpu::endpoint::DIRECT_COPIES.get() - before;
        assert_eq!(count, 4, "all four commands must stay on the device");
        let read = window.transfer().into_result().unwrap().read_writable_buffer_result(
            out.as_com_ref(), GpuBufferRange { offset: 0, byte_len: len as u64 },
        ).into_result().unwrap();
        drop(out);
        wait_transfer(window, &read, "direct buffer read");
        let mut bytes = NcOutputBuffer::new();
        window.completion().into_result().unwrap().readback(read.as_com_ref(), bytes.output(0, len)).into_result().unwrap();
        assert_eq!(bytes.as_slice(), data);

        // Reuse this exact logical slice as a copy source after retirement.
        let mut again = window.device().into_result().unwrap().create_writable_buffer(buffer).into_result().unwrap();
        let replay = window.transfer().into_result().unwrap().copy_buffer_result(
            input.query_ref::<IGpuBufferAbi>().unwrap(), again.as_com_mut(),
            GpuBufferCopy { src_offset: 0, dst_offset: 0, byte_len: len as u64 },
        ).into_result().unwrap();
        drop(input);
        wait_transfer(window, &replay, "resident append replay");
        let read = window.transfer().into_result().unwrap().read_writable_buffer_result(
            again.as_com_ref(), GpuBufferRange { offset: 0, byte_len: len as u64 },
        ).into_result().unwrap();
        wait_transfer(window, &read, "resident append snapshot");
        let mut bytes = NcOutputBuffer::new();
        window.completion().into_result().unwrap().readback(read.as_com_ref(), bytes.output(0, len)).into_result().unwrap();
        assert_eq!(bytes.as_slice(), data);
    }
}

/// Differentially check preservation, cold zero storage and byte alignment.
/// Odd extents exercise physical tail isolation across all public usage sets.
fn linear_revisions(window: &mut ComBox<IApplicationHostAbi>) {
    use crate::render::abi::*;
    use neocogi_com_sdk::NcOutputBuffer;
    let mut random = 12345u32;
    let mut next = |max: usize| {
        random = random.wrapping_mul(1664525).wrapping_add(1013904223);
        (random >> 8) as usize % max
    };
    for usage in [GpuBufferUsage::NONE, GpuBufferUsage::VERTEX, GpuBufferUsage::UNIFORM, GpuBufferUsage::VERTEX | GpuBufferUsage::UNIFORM] {
        let desc = GpuBufferDesc { byte_len: 37, usage };
        let data = (1..=37u8).collect::<Vec<_>>();
        let source = crate::render::source::Bytes::source(data.clone());
        let input = window.encoder().into_result().unwrap().create_immutable_buffer(desc, source.as_com_ref()).into_result().unwrap();
        let mut dst = window.device().into_result().unwrap().create_writable_buffer(desc).into_result().unwrap();
        let mut expected = [0u8; 37];
        for iteration in 0..18 {
            if iteration > 0 {
                let len = match iteration { 1 => 37, 2 => 1, _ => 1 + next(36) };
                let from = next(38 - len);
                let at = if iteration == 2 { 36 } else { next(38 - len) };
                let (from, at, len) = if cfg!(feature = "wgpu") && iteration > 2 {
                    (from / 4 * 4, at / 4 * 4, len / 4 * 4)
                } else {
                    (from, at, len)
                };
                let len = if len == 0 { 1 } else { len };
                let work = window.transfer().into_result().unwrap().copy_buffer_result(
                    input.query_ref::<IGpuBufferAbi>().unwrap(), dst.as_com_mut(),
                    GpuBufferCopy { src_offset: from as u64, dst_offset: at as u64, byte_len: len as u64 },
                ).into_result().unwrap();
                if cfg!(feature = "wgpu") && len % 4 != 0 {
                    assert_eq!(work.status().into_result(), Ok(RENDER_E_UNSUPPORTED.code()));
                    assert!(!work.accepted().into_result().unwrap());
                } else {
                    wait_transfer(window, &work, "linear patch");
                    expected[at..at + len].copy_from_slice(&data[from..from + len]);
                }
            }
            let read = window.transfer().into_result().unwrap().read_writable_buffer_result(
                dst.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 37 },
            ).into_result().unwrap();
            wait_transfer(window, &read, "linear revision");
            let mut bytes = NcOutputBuffer::new();
            window.completion().into_result().unwrap().readback(read.as_com_ref(), bytes.output(0, 37)).into_result().unwrap();
            assert_eq!(bytes.as_slice(), expected, "iteration {iteration}");
        }
    }
}

/// Exercise ordered image work on a real driver. Release the source,
/// texture and buffer owners before waiting for any completion.
fn texture_transfers(window: &mut ComBox<IApplicationHostAbi>) {
    use crate::render::abi::*;
    use neocogi_com_sdk::{ComOption, NcOutputBuffer};
    let desc = GpuTextureDesc {
        usage: GpuTextureUsage::COPY_SRC,
        ..GpuTextureDesc::sampled_2d(Size { width: 2, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static)
    };
    let data = crate::render::source::Bytes::source(vec![0, 0, 0, 0, 255, 255, 255, 255]);
    let source = window
        .device()
        .into_result()
        .unwrap()
        .create_texture(desc, Some(data.as_com_ref()).into())
        .into_result()
        .unwrap();
    let mut texture = window
        .device()
        .into_result()
        .unwrap()
        .create_texture(
            GpuTextureDesc {
                update: GpuTextureUpdate::Device,
                usage: GpuTextureUsage::SAMPLED | GpuTextureUsage::COPY_SRC | GpuTextureUsage::COPY_DST,
                ..desc
            },
            ComOption::None,
        )
        .into_result()
        .unwrap();
    let mut packed = window
        .device()
        .into_result()
        .unwrap()
        .create_writable_buffer(GpuBufferDesc {
                usage: GpuBufferUsage::NONE,
                byte_len: 7,
            })
        .into_result()
        .unwrap();
    let mut queue = window.transfer().into_result().unwrap();
    let base = GpuTextureRegion {
        mip: 0,
        x: 0,
        y: 0,
        z: 0,
        width: 2,
        height: 1,
        depth: 1,
    };
    let last = GpuTextureRegion { x: 1, width: 1, ..base };
    let layout = GpuImageLayout { offset: 1, row_bytes: 4, slice_bytes: 4 };
    let copy = queue
        .copy_texture_result(source.as_com_ref(), texture.as_com_mut(), GpuTextureCopy { src: base, dst: base })
        .into_result()
        .unwrap();
    let rejected = queue.copy_texture_to_buffer_result(texture.as_com_ref(), last, packed.as_com_mut(), layout).into_result().unwrap();
    assert_eq!(rejected.status().into_result(), Ok(RENDER_E_UNSUPPORTED.code()));
    assert!(!rejected.accepted().into_result().unwrap());
    let pack = queue
        .copy_texture_to_buffer_result(texture.as_com_ref(), last, packed.as_com_mut(), GpuImageLayout { offset: 0, ..layout })
        .into_result()
        .unwrap();
    let pixels = queue.read_texture_result(texture.as_com_ref(), last, layout).into_result().unwrap();
    drop((source, texture));
    for work in [&copy, &pack] {
        wait_transfer(window, work, "texture transfer");
    }
    let buffer = window
        .transfer()
        .into_result()
        .unwrap()
        .read_writable_buffer_result(packed.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 7 })
        .into_result()
        .unwrap();
    drop(packed);
    for work in [&pixels, &buffer] {
        wait_transfer(window, work, "texture readback");
    }
    let mut completion = window.completion().into_result().unwrap();
    for (read, count) in [(&pixels, 5), (&buffer, 7)] {
        let mut bytes = NcOutputBuffer::new();
        completion.readback(read.as_com_ref(), bytes.output(0, count)).into_result().unwrap();
        assert_eq!(bytes.as_slice(), if count == 5 { &[0, 255, 255, 255, 255][..] } else { &[255, 255, 255, 255, 0, 0, 0] });
    }
}

/// A successful or abandoned report owns exactly one route. The retained
/// host can issue a new generation only after the last renderer drops.
#[test]
#[ignore = "requires a native graphics device"]
fn linked_window_and_graphics_share_reservation_but_not_input() {
    let _session = native_session();
    let root = PlatformObject::new();
    let request = requirements(&root).unwrap();
    assert_eq!(request, binding::profile().drawable);
    assert!(root.host.borrow().upgrade().is_none());
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    let physical = sdl::create(&video, "external", Size { width: 48, height: 48 }, request).unwrap();
    let hidden = || physical.window_flags() & sdl2::sys::SDL_WindowFlags::SDL_WINDOW_HIDDEN as u32;
    let initial = hidden();
    let source = sdl::source(&physical, request).unwrap();
    let state = Rc::<State>::default();
    let host: ComArc<IHostWindowAbi> = ComArc::new(Host {
        source: source.clone(),
        state: state.clone(),
    });
    // SAFETY: trusted SDL generation with independent route and no external use.
    let attach = || unsafe { attach_window(&root, &host) };
    // SAFETY: the same exclusive source and owner thread as above.
    let graphics = || unsafe { attach_graphics(&root, source.as_com_ref()) }.unwrap();
    state.fail.set(true);
    assert_eq!(attach().err(), Some(NC_E_DROPPED));
    assert!(!state.active.get());
    state.fail.set(false);
    for boundary in [WindowAllocation::Owner, WindowAllocation::Report] {
        FAIL_ALLOCATION.set(Some(boundary));
        assert_eq!(attach().err(), Some(neocogi_com_sdk::NC_E_OUT_OF_MEMORY));
        assert!(!state.active.get());
        assert!(FAIL_ALLOCATION.get().is_none());
    }
    assert_eq!(state.released.get(), 2);
    let unused = attach().unwrap();
    check_outcome(&unused, "attach").unwrap();
    assert!(state.active.get());
    assert_eq!(graphics().take_device().into_result().err(), Some(PLATFORM_E_BUSY));
    assert_eq!(attach().unwrap().take_host().into_result().err(), Some(PLATFORM_E_BUSY));
    assert_eq!(state.attempts.get(), 4);
    drop(unused);
    assert_eq!(hidden(), initial);
    assert!(!state.active.get());
    assert_eq!(state.released.get(), 3);
    let mut result = attach().unwrap();
    let mut application = result.take_host().into_result().unwrap();
    let window = Rc::new(application.take_initial_window().into_result().unwrap());
    assert_eq!(
        application
            .create_window(NcCopyFromBufferOffset::new(0, b"peer"), Size { width: 8, height: 8 })
            .err()
            .unwrap()
            .status,
        RENDER_E_UNSUPPORTED
    );
    assert_eq!(result.take_host().into_result().err(), Some(RENDER_E_STATE));
    assert!(state.active.get());
    assert_eq!(host.register_input().into_result().err(), Some(PLATFORM_E_BUSY));
    assert_eq!(window.clipboard().into_result().err(), Some(NC_E_INVALID_ARG));
    state.independent.set(true);
    let clipboard = window.clipboard().into_result().unwrap();
    crate::platform::tests::assert_no_bootstrap(&clipboard.query().unwrap());
    let size = window.size().into_result().unwrap();
    let sink: ComArc<IInputSinkAbi> = ComArc::new(Sink { window: window.clone(), size });
    assert_eq!(window.poll(sink.as_com_ref()).into_result().unwrap(), PollStatus::Event);
    window.text_input(TextInputArea::None).into_result().unwrap();
    assert_eq!(state.ime.get(), Some(size));
    drop(sink);
    let window = Rc::try_unwrap(window).ok().unwrap();
    let drawable = window.surface().into_result().unwrap();
    let original = application.as_raw().object;
    let address = application.device().into_result().unwrap().as_raw().object;
    assert_ne!(address, original);
    let first = application.device().into_result().unwrap().driver_identity().into_result().unwrap();
    // Each failed consuming query must restore the identical owner. Only
    // a scoped application method can lend one of the device's six interfaces.
    macro_rules! projection {
        ($name:ident,$interface:ty) => {{
            let (status, owner) = application.query::<$interface>().err().unwrap();
            assert_eq!(status, NC_E_NOINTERFACE);
            assert_eq!(owner.as_raw().object, original);
            application = owner;
            assert_eq!(application.query_mut::<$interface>().err(), Some(NC_E_NOINTERFACE));
            let view = application.$name().into_result().unwrap();
            assert_eq!(view.as_raw().object, address);
            assert_eq!(identity(&view.driver_identity().into_result().unwrap()), identity(&first));
        }};
    }
    projection!(device, IRenderDeviceAbi);
    projection!(host, IRenderHostAbi);
    projection!(encoder, IRenderEncoderAbi);
    projection!(targets, IRenderTargetsAbi);
    projection!(transfer, IRenderTransferAbi);
    projection!(completion, IRenderCompletionAbi);
    let report = application.device().into_result().unwrap().capabilities().into_result().unwrap();
    let side = report.limits().into_result().unwrap().max_2d;
    assert!(side >= 2048);
    // Insert work through the linked COM entry point and keep an old receipt
    // alive while a second physical generation takes over the drawable.
    use crate::render::abi::{GpuFeature, GpuSupport, IRenderCompletionAbi, IRenderTransferAbi};
    use crate::render::abi::{GpuCompletion, RENDER_E_BUSY};
    let fence_support = report.feature(GpuFeature::Fence).into_result().unwrap();
    use crate::render::abi::IRenderEncoderAbi;
    let support = report.feature(GpuFeature::BufferAppend).into_result().unwrap();

    let extent = application.device().into_result().unwrap().extent(drawable.as_com_ref()).into_result().unwrap();
    assert_ne!(extent.as_raw().object, address);
    assert_eq!(identity(&extent.driver_identity().into_result().unwrap()), identity(&first));
    assert!(extent.query::<IRenderEncoderAbi>().is_err());
    assert!(extent.query::<IRenderTransferAbi>().is_err());
    assert_eq!(report.feature(GpuFeature::BufferCopy).into_result().unwrap(), GpuSupport::Native);
    assert_eq!(report.feature(GpuFeature::TextureCopy).into_result().unwrap(), GpuSupport::Native);
    {
        assert_eq!(
            support,
            if cfg!(any(feature = "glow", feature = "vulkan")) {
                GpuSupport::Native
            } else {
                GpuSupport::Emulated
            }
        );
        let projection = application.encoder().into_result().unwrap();
        assert_eq!(projection.as_raw().object, address);
        assert_eq!(identity(&first), identity(&projection.driver_identity().into_result().unwrap()));
        // Append through the borrowed encoder and use the final logical slice.
        use crate::render::abi::{GpuBufferDesc, IGpuBufferAbi, GpuBufferRange};
        use neocogi_com_sdk::{NcCopyFromBufferOffset, NcOutputBuffer};
        let mut encoder = application.encoder().into_result().unwrap();
        // Read two overlapping odd intervals of a cold, copy-only input.
        // Results belong to independent receipts and survive owner release.
        let data = crate::render::source::Bytes::source((0u8..14).collect());
        let cold = encoder.create_immutable_buffer(
            GpuBufferDesc { byte_len: 14, usage: GpuBufferUsage::NONE }, data.as_com_ref(),
        ).into_result().unwrap();
        drop(data);
        let mut queue = application.transfer().into_result().unwrap();
        let reads = [1, 7].map(|offset| {
            queue
                .read_immutable_buffer_result(cold.as_com_ref(), GpuBufferRange { offset, byte_len: 14 - offset })
                .into_result()
                .unwrap()
        });
        drop(cold);
        for i in [1, 0, 1] {
            wait_transfer(&mut application, &reads[i], "cold buffer snapshot");
            let start = [1u8, 7][i];
            let mut out = NcOutputBuffer::new();
            application
                .completion()
                .into_result()
                .unwrap()
                .readback(reads[i].as_com_ref(), out.output(0, (14 - start) as usize))
                .into_result()
                .unwrap();
            assert_eq!(out.as_slice(), (start..14).collect::<Vec<_>>());
        }
        let mut encoder = application.encoder().into_result().unwrap();
        let mut inputs = Vec::new();
        for value in 1..=3 {
            let mut input = [0; 16];
            input[4..7].fill(value);
            inputs.push(encoder.append_buffer(GpuBufferUsage::UNIFORM, NcCopyFromBufferOffset::new(0, &input)).into_result().unwrap());
        }
        let buffer = inputs.pop().unwrap().upcast::<IGpuBufferAbi>();
        texture_transfers(&mut application);
        direct_transfers(&mut application);
        linear_revisions(&mut application);
        let issue = crate::gpu::testing::transfers::rectangles(&mut application.device().into_result().unwrap());
        let reads = issue(&mut application.transfer().into_result().unwrap());
        for (read, expected) in reads {
            wait_transfer(&mut application, &read, "rectangular image snapshot");
            let mut out = NcOutputBuffer::new();
            application
                .completion()
                .into_result()
                .unwrap()
                .readback(read.as_com_ref(), out.output(0, expected.len()))
                .into_result()
                .unwrap();
            assert_eq!(out.as_slice(), expected);
        }
        // Submit a partial copy and a disjoint self-copy through the
        // selected physical device. Retiring the input cannot affect the read.
        use crate::render::abi::GpuBufferCopy;
        let desc = GpuBufferDesc {
            byte_len: 13,
            usage: GpuBufferUsage::VERTEX | GpuBufferUsage::UNIFORM,
        };
        let mut dst = application.device().into_result().unwrap().create_writable_buffer(desc).into_result().unwrap();
        let mut transfer = application.transfer().into_result().unwrap();
        assert_eq!(transfer.as_raw().object, address);
        let first = transfer
            .copy_buffer_result(
                buffer.as_com_ref(),
                dst.as_com_mut(),
                GpuBufferCopy {
                    src_offset: 4,
                    dst_offset: 0,
                    byte_len: 4,
                },
            )
            .into_result()
            .unwrap();
        drop(buffer);
        wait_transfer(&mut application, &first, "partial copy");
        let prior = application
            .transfer()
            .into_result()
            .unwrap()
            .read_writable_buffer_result(dst.as_com_ref(), GpuBufferRange { offset: 1, byte_len: 11 })
            .into_result()
            .unwrap();
        let second = application
            .transfer()
            .into_result()
            .unwrap()
            .copy_within_buffer_result(
                dst.as_com_mut(),
                GpuBufferCopy {
                    src_offset: 0,
                    dst_offset: 8,
                    byte_len: 4,
                },
            )
            .into_result()
            .unwrap();
        let current = dst;
        wait_transfer(&mut application, &second, "disjoint self-copy");
        let read = application
            .transfer()
            .into_result()
            .unwrap()
            .read_writable_buffer_result(current.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 13 })
            .into_result()
            .unwrap();
        drop(current);
        wait_transfer(&mut application, &read, "linear readback");
        wait_transfer(&mut application, &prior, "prior revision");
        let mut completion = application.completion().into_result().unwrap();
        let mut bytes = NcOutputBuffer::new();
        completion.readback(read.as_com_ref(), bytes.output(0, 13)).into_result().unwrap();
        assert_eq!(bytes.as_slice(), &[3, 3, 3, 0, 0, 0, 0, 0, 3, 3, 3, 0, 0]);
        completion.readback(prior.as_com_ref(), bytes.output(0, 11)).into_result().unwrap();
        assert_eq!(bytes.as_slice(), &[3, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0]);

        // Repeated copies rotate the existing device storage.
        let mut small = application
            .device()
            .into_result()
            .unwrap()
            .create_writable_buffer(GpuBufferDesc { byte_len: 8, ..desc })
            .into_result()
            .unwrap();
        for _ in 0..9 {
            let copy = application
                .transfer()
                .into_result()
                .unwrap()
                .copy_within_buffer_result(
                    small.as_com_mut(),
                    GpuBufferCopy {
                        src_offset: 0,
                        dst_offset: 4,
                        byte_len: 4,
                    },
                )
                .into_result()
                .unwrap();
            wait_transfer(&mut application, &copy, "bounded self-copy");
        }
    }
    let fence = {
        assert_eq!(fence_support, GpuSupport::Native);
        let mut queue = application.completion().into_result().unwrap();
        assert_eq!(address, queue.as_raw().object);
        let fence = queue.fence_result().into_result().unwrap();
        assert_eq!(fence.status().into_result(), Ok(neocogi_com_sdk::NC_OK.code()));
        let work = fence.as_com_ref();
        assert_eq!(queue.completion_result(work).into_result().err(), Some(RENDER_E_BUSY));
        queue.wait_gpu(work).into_result().unwrap();
        assert!(matches!(queue.poll(work).into_result(), Ok(GpuCompletion::Pending | GpuCompletion::Complete)));
        assert_eq!(queue.wait(work, 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
        let completed = queue.completion_result(work).into_result().unwrap();
        check_outcome(&completed, "fence").unwrap();
        drop(queue.fence_result().into_result().unwrap());
        fence
    };
    application.device().into_result().unwrap().maintain_result().into_result().unwrap();
    assert_eq!(graphics().take_device().into_result().err(), Some(PLATFORM_E_BUSY));
    drop((drawable, window, application));
    assert_eq!(hidden(), initial);
    assert!(!state.active.get());
    assert_eq!(state.released.get(), 4);
    assert_eq!(extent.size().into_result().err(), Some(neocogi_com_sdk::NC_E_DROPPED));
    // A capability export remains readable and does not reserve the drawable.
    assert_eq!(report.limits().into_result().unwrap().max_2d, side);
    let endpoint = graphics().take_device().into_result().unwrap();
    let mut endpoint = endpoint;
    // This fence had completed before the original device shut down.
    // Its detached result requires no operation on the new driver.
    assert_eq!(
        endpoint.query_mut::<IRenderCompletionAbi>().unwrap().poll(fence.as_com_ref()).into_result(),
        Ok(GpuCompletion::Complete)
    );
    assert_ne!(identity(&first), identity(&endpoint.driver_identity().into_result().unwrap()));
    assert!(endpoint.query_ref::<IPlatformWindowAbi>().is_err());
    assert!(endpoint.query_ref::<IHostWindowAbi>().is_err());
    assert_eq!(state.attempts.get(), 6);
    assert!(root.host.borrow().upgrade().is_none());
    let weak = source.downgrade();
    drop((source, host, root, physical));
    assert!(weak.upgrade().unwrap().is_none());
    let calls = Rc::new(Cell::new(0));
    let receipt: ComArc<IClipboardCompletionAbi> = ComArc::new(Receipt { calls: calls.clone() });
    clipboard.read(SharedBorrow::from_arc(&receipt)).into_result().unwrap();
    assert_eq!(calls.get(), 1);
    let drawable = endpoint.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    assert_eq!(endpoint.extent(drawable.as_com_ref()).into_result().unwrap().size().into_result().unwrap(), size);
}

/// Attach and present using the same COM API for EGL and native WSI.
/// A failed frame leaves the presenter available for a following frame.
///
/// # Safety
/// The fixture must satisfy attach_graphics on this thread.
#[cfg(target_os = "linux")]
pub(super) unsafe fn exercise(root: &PlatformObject, source: &ComArc<IDrawableSourceAbi>) -> ComBox<IRenderDeviceAbi> {
    // SAFETY: the fixture supplies a dedicated physical generation.
    let attach = || unsafe { attach_graphics(root, source.as_com_ref()) }.unwrap();
    let mut result = attach();
    check_outcome(&result, "external graphics").unwrap();
    assert_eq!(attach().take_device().into_result().err(), Some(PLATFORM_E_BUSY));
    let mut endpoint = result.take_device().into_result().unwrap();
    assert_eq!(result.take_device().into_result().err(), Some(RENDER_E_STATE));

    let stream: ComArc<IRenderStreamAbi> = ComArc::new(crate::platform::tests::Empty);
    let drawable = endpoint.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let size = endpoint.extent(drawable.as_com_ref()).into_result().unwrap().size().into_result().unwrap();
    let info = RenderInfo {
        size,
        invocation: 1,
        block_count: 0,
        clear: 0xff2030a0,
    };
    assert!(
        endpoint
            .render_window(drawable.as_com_ref(), RenderInfo { block_count: 1, ..info }, stream.as_com_ref())
            .is_err()
    );
    endpoint
        .render_window(drawable.as_com_ref(), RenderInfo { invocation: 2, ..info }, stream.as_com_ref())
        .unwrap();
    assert!(root.host.borrow().upgrade().is_none());
    endpoint
}
