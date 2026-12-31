//! Observe compiler and recorder allocations across the generated COM resource factory.
use neocogi_com_sdk::{com_object, ComArc, ComBox, ComOption, ComRef, ComResult, NcCopyFromBufferOffset, NcStatus, NC_E_OUT_OF_RANGE};
use neocogi_platform::gpu::{abi::*, source::Bytes};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    rc::Rc,
};

/// Requests to this process's Rust allocator on this thread.
/// Reallocation replaces the old layout. Net and peak are signed deltas from
/// the start of the scope, not resident memory or driver-private allocations.
#[derive(Clone, Copy, Debug, Default)]
struct Heap {
    alloc: usize,
    alloc_zeroed: usize,
    realloc: usize,
    dealloc: usize,
    failed: usize,
    requested_bytes: usize,
    released_bytes: usize,
    largest: usize,
    net_bytes: isize,
    peak_bytes: isize,
}

impl Heap {
    fn requests(self) -> usize {
        self.alloc + self.alloc_zeroed + self.realloc
    }
}

thread_local! {
    static CURRENT: Cell<Option<Heap>> = const { Cell::new(None) };
}

/// Observe only this scope, restoring any enclosing observer even on unwind.
fn measured<T>(run: impl FnOnce() -> T) -> (T, Heap) {
    struct Restore(Option<Heap>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CURRENT.set(self.0);
        }
    }
    let _restore = Restore(CURRENT.replace(Some(Heap::default())));
    let value = run();
    (value, CURRENT.take().unwrap())
}

/// Allocation observer delegates all storage and failure behavior to the system allocator.
struct Allocator;
#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

/// No observer allocation, lock or panic, including during thread-local teardown.
fn observe(received: usize, released: usize, successful: bool, counter: fn(&mut Heap) -> &mut usize) {
    let _ = CURRENT.try_with(|cell| {
        if let Some(mut heap) = cell.get() {
            let calls = counter(&mut heap);
            *calls = calls.saturating_add(1);
            heap.requested_bytes = heap.requested_bytes.saturating_add(received);
            heap.largest = heap.largest.max(received);
            if successful {
                heap.released_bytes = heap.released_bytes.saturating_add(released);
                heap.net_bytes = heap.net_bytes.saturating_sub(released as isize).saturating_add(received as isize);
                heap.peak_bytes = heap.peak_bytes.max(heap.net_bytes);
            } else {
                heap.failed = heap.failed.saturating_add(1);
            }
            cell.set(Some(heap));
        }
    });
}

// SAFETY: every request and deallocation is forwarded unchanged. Observation owns no memory.
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        observe(layout.size(), 0, !pointer.is_null(), |h| &mut h.alloc);
        pointer
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc_zeroed(layout) };
        observe(layout.size(), 0, !pointer.is_null(), |h| &mut h.alloc_zeroed);
        pointer
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let replacement = unsafe { System.realloc(pointer, layout, size) };
        observe(size, layout.size(), !replacement.is_null(), |h| &mut h.realloc);
        replacement
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) };
        observe(0, layout.size(), true, |h| &mut h.dealloc);
    }
}

/// A tiny valid input expands to over 32 KiB when zero-initialized arrays are emitted in GLSL.
const EXPANDING: &str = r#"(module
  (fragment fs ((p vec4 (builtin position))) (returns vec4 (location 0))
    (var values (array vec4 4096))
    (set (index values (u32 (. p x))) (vec4 0.25))
    (return (index values 0))))"#;

/// The device must stop output expansion before allocating the artifact it cannot admit.
#[test]
fn generated_output_obeys_remaining_device_quota_before_large_allocation() {
    let mut device = neocogi_platform::gpu::testing::device_with_target(
        neocogi_com_sdk::ComArc::new(
            neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::GlslEs300).unwrap(),
        ),
        neocogi_platform::render::shader::ShaderTarget::GlslEs300,
        RenderBudget {
            live_bytes: 8192,
            transfer_bytes: 0,
            feedback_bytes: 0,
            ..Default::default()
        },
    )
    .unwrap();

    let source = Bytes::source(EXPANDING.as_bytes().to_vec());
    let (result, heap) = measured(|| {
        device
            .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
            .map_err(|error| error.status)
    });
    let largest = heap.largest;
    assert!(matches!(result, Err(NC_E_OUT_OF_RANGE)));
    // Leave room for compiler scratch allocations: this measures actual early rejection,
    // rather than merely observing the status returned after an unbounded String grows.
    assert!(largest <= 256 * 1024, "compiler requested {largest} bytes before quota rejection");
    assert_eq!(device.live_bytes().unwrap(), 0);
    let root: neocogi_com_sdk::ComArc<neocogi_platform::render::abi::ShaderCompilerAbi> = neocogi_com_sdk::ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::GlslEs300).unwrap(),
    );
    let report = root
        .compile(
            neocogi_platform::render::abi::ShaderCompileRequest {
                stage: GpuShaderStage::Fragment,
                max_output_bytes: 4194304,
            },
            NcCopyFromBufferOffset::new(0, EXPANDING.as_bytes()),
            NcCopyFromBufferOffset::new(0, b"fs"),
        )
        .unwrap();
    let artifact = neocogi_platform::render::shader::PreparedShader::new(
        report,
        GpuShaderStage::Fragment,
        neocogi_platform::render::shader::ShaderTarget::GlslEs300,
        b"fs",
        4194304,
    )
    .unwrap()
    .copy()
    .unwrap();
    assert!(
        artifact.code.glsl().unwrap().len() > 32 * 1024,
        "the fixture must exercise real output amplification"
    );
}

/// Count the complete recording and sealing path through generated COM calls.
/// The one-time pipeline setup and tracing fixtures must stay outside the count.
#[test]
fn recording_growth_depends_on_arrays_instead_of_command_count() {
    use neocogi_platform::gpu::{source::PipelineDesc, testing};
    use neocogi_platform::render::{compiler::CompilerObject, shader::ShaderTarget};
    let mut device = testing::device(neocogi_com_sdk::ComArc::new(CompilerObject::new(ShaderTarget::Wgsl).unwrap()));
    let surface = device.framebuffer().unwrap();
    let source = Bytes::source(
        br#"(module
        (struct Offset (v vec4))
        (uniform offset Offset vertex 0)
        (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
          (return (+ (vec4 (f32 i) 0.0 0.0 1.0) (. offset v))))
        (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))"#
            .to_vec(),
    );
    let vs = device
        .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fs = device
        .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    let stage = GpuShaderStage::Vertex;
    let desc = PipelineDesc {
        bindings: vec![GpuShaderBinding {
            stage,
            slot: 0,
            kind: GpuBindingKind::Uniform(16),
        }],
        ..Default::default()
    }
    .source()
    .unwrap();
    let pipeline = device
        .create_pipeline(surface.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let rect = Rect { x: 0, y: 0, width: 32, height: 32 };
    for clear in [true, false] {
        for count in [1usize, 10, 100, 1_000] {
            let mut frame = device.begin_frame().into_result().unwrap();
            let mut view = device
                .begin_view(frame.as_com_mut(), surface.as_com_ref(), RenderViewRoot { local: rect, target: rect })
                .into_result()
                .unwrap();
            device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
            let page = testing::bind_uniform(&mut device, &mut view, stage, 0, &[0; 16]).unwrap();
            let (_, heap) = measured(|| {
                for _ in 0..count {
                    if clear {
                        device.clear_color(view.as_com_mut(), 0xff445566).into_result().unwrap();
                    } else {
                        device.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
                    }
                }
                device.end_view(view.as_com_mut()).into_result().unwrap();
            });
            let requests = heap.requests();
            let columns = if clear { 1 } else { 2 };
            let ceiling = columns * (2 + count.next_power_of_two().ilog2() as usize) + 1;
            eprintln!("recording clear={clear} commands={count} allocation requests={requests} {heap:?}");
            assert!(
                requests <= ceiling,
                "expected at most {ceiling} allocations for {count} commands, observed {requests}"
            );
            let (_, release) = measured(|| {
                let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
                device.end_frame(frame.as_com_mut()).into_result().unwrap();
                assert_eq!(device.block_command_count(owner.as_com_ref()).unwrap(), count);
                drop((owner, view, frame, page));
                device.maintain().unwrap();
                assert_eq!(device.recording_usage().unwrap(), (0, 0));
            });
            eprintln!("take, end, drop and maintain clear={clear} commands={count} {release:?}");
        }
    }
}

/// Compare real COM destructors with identical bare channel traffic. The
/// standard library chooses the message block size. Collection must not allocate.
#[test]
fn sampler_release_burst_allocates_only_for_channel_messages() {
    use neocogi_platform::gpu::testing;
    use neocogi_platform::render::{compiler::CompilerObject, shader::ShaderTarget};
    let mut device = testing::device(ComArc::new(CompilerObject::new(ShaderTarget::Wgsl).unwrap()));
    let mut owners = Vec::with_capacity(512);
    let (sender, receiver) = std::sync::mpsc::channel::<u32>();
    for _ in 0..2 {
        for _ in 0..512 {
            owners.push(device.create_sampler(GpuSamplerDesc::default()).into_result().unwrap());
        }
        assert_eq!(device.live_bytes().unwrap(), 512 * size_of::<GpuSamplerDesc>() as u64);
        let (_, release) = measured(|| {
            owners.truncate(384);
            owners.reverse();
            owners.clear();
        });
        let (_, channel) = measured(|| {
            for slot in 0..512 {
                sender.send(slot).unwrap();
            }
        });
        assert_eq!(receiver.try_iter().count(), 512);
        assert_eq!(release.requests(), channel.requests(), "{release:?}");
        assert_eq!(release.requested_bytes, channel.requested_bytes, "{release:?}");
        let (remaining, cleanup) = measured(|| device.live_bytes().unwrap());
        assert_eq!(remaining, 0);
        assert_eq!(cleanup.requests(), 0, "{cleanup:?}");
        eprintln!("512 samplers release={release:?} collection={cleanup:?}");
    }
}

/// One immutable block lent in callback order, with no trace allocation.
#[com_object(persist = false, interfaces(IRenderStream))]
struct Repeat {
    /// Single reusable public block.
    owner: ComBox<IRenderViewBlockAbi>,
    /// Next expected index in the ordered stream.
    calls: Rc<Cell<u32>>,
}

impl IRenderStream for Repeat {
    fn view(&self, _: u64, index: u32) -> ComResult<ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        if self.calls.replace(index.saturating_add(1)) != index {
            return ComResult::Err(neocogi_com_sdk::NC_E_INVALID_ARG);
        }
        ComResult::Ok(self.owner.as_com_ref())
    }
}

/// Report first use and an entire warm run separately. Caller-side setup
/// and diagnostic formatting are excluded. Every iteration includes cleanup.
fn warm(name: &str, mut run: impl FnMut()) -> (Heap, Heap) {
    let (_, first) = measured(&mut run);
    let (_, steady) = measured(|| {
        for _ in 0..1_000 {
            run();
        }
    });
    eprintln!("{name} first={first:?} warm_1000={steady:?}");
    (first, steady)
}

/// The linked CPU driver exercises the same COM registrations, callback
/// validation and charges as production up to native preparation. This
/// measures replay admission and cancellation without claiming GPU timings.
#[test]
#[ignore = "opt-in CPU storage measurements, run with --release and --nocapture"]
fn warm_recording_and_repeated_block_admission() {
    use neocogi_platform::gpu::testing::{self, Backend, TestDevice};
    use neocogi_platform::render::{compiler::CompilerObject, shader::ShaderTarget};
    let target = ShaderTarget::Wgsl;
    let mut gpu = testing::device_with_target(
        ComArc::new(CompilerObject::new(target).unwrap()),
        target,
        RenderBudget {
            pending_bytes: 64 << 20,
            ..Default::default()
        },
    )
    .unwrap();
    let surface = gpu.framebuffer().unwrap();
    let size = gpu.synchronize_size().into_result().unwrap();
    let rect = Rect { x: 0, y: 0, width: 32, height: 32 };
    let root = RenderViewRoot { local: rect, target: rect };
    let (cold, hot) = warm("begin and cancel", || {
        let mut frame = gpu.begin_frame().into_result().unwrap();
        let mut view = gpu.begin_view(frame.as_com_mut(), surface.as_com_ref(), root).into_result().unwrap();
        gpu.cancel_view(view.as_com_mut()).into_result().unwrap();
        gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
        drop((frame, view));
        gpu.maintain().unwrap();
        assert_eq!(gpu.recording_usage().unwrap(), (0, 0));
    });
    // The 64-state stack belongs to the device after the first view.
    let stack = 64 * size_of::<neocogi_platform::gpu::scope::ViewState>();
    assert!(cold.largest >= stack && hot.largest < stack);
    assert_eq!(hot.net_bytes, 0);

    // An invalid end rejects the view. Abort that recording, then exercise
    // the same shape with a complete, releasable block.
    for abort in [true, false] {
        let name = if abort {
            "mismatched query and abort"
        } else {
            "16 completed query intervals"
        };
        let (_, steady) = warm(name, || {
            let mut frame = gpu.begin_frame().into_result().unwrap();
            let mut view = gpu.begin_view(frame.as_com_mut(), surface.as_com_ref(), root).into_result().unwrap();
            for operation in 0..16 {
                let index = gpu
                    .begin_query(view.as_com_mut(), GpuQuery::AnySamplesPassedConservative)
                    .into_result()
                    .unwrap();
                assert_eq!(index, operation);
                if abort && operation == 15 {
                    assert_eq!(gpu.end_query(view.as_com_mut(), index + 1).into_result(), Err(RENDER_E_STATE));
                    assert_eq!(gpu.end_query(view.as_com_mut(), index).into_result(), Err(RENDER_E_STATE));
                    break;
                }
                gpu.end_query(view.as_com_mut(), index).into_result().unwrap();
            }
            if abort {
                gpu.abort_frame(frame.as_com_mut()).into_result().unwrap();
            } else {
                gpu.end_view(view.as_com_mut()).into_result().unwrap();
                let owner = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
                gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
                drop(owner);
            }
            drop((view, frame));
            gpu.maintain().unwrap();
            assert_eq!(gpu.recording_usage().unwrap(), (0, 0));
        });
        assert_eq!(steady.net_bytes, 0);
    }

    let clear = |gpu: &mut TestDevice<Backend>, frame: &mut ComBox<IRenderRecordingFrameAbi>| {
        let mut view = gpu.begin_view(frame.as_com_mut(), surface.as_com_ref(), root).into_result().unwrap();
        gpu.clear_color(view.as_com_mut(), 0xff445566).into_result().unwrap();
        gpu.end_view(view.as_com_mut()).into_result().unwrap();
        gpu.take_block(frame.as_com_mut()).into_result().unwrap()
    };
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let owner = clear(&mut gpu, &mut frame);
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    drop(frame);
    assert_eq!(gpu.block_command_count(owner.as_com_ref()).unwrap(), 1);
    let storage = gpu.recording_usage().unwrap().0;
    let calls = Rc::new(Cell::new(0));
    let stream = ComArc::<IRenderStreamAbi>::new(Repeat { owner, calls: calls.clone() });
    let add = |gpu: &mut TestDevice<Backend>, batch: &mut ComBox<IRenderBatchAbi>, count| {
        calls.set(0);
        let pass = GpuPassInfo::window(size, 1, count, [0.; 4]);
        assert_eq!(
            gpu.add_window_pass(batch.as_com_mut(), pass, stream.as_com_ref(), ComOption::None)
                .into_result(),
            Ok(0)
        );
        assert_eq!(calls.get(), count);
    };
    let mut reference = None;
    for count in [1, 10, 100, 1_000] {
        let mut batch = gpu.create_batch().into_result().unwrap();
        let (_, heap) = measured(|| add(&mut gpu, &mut batch, count));
        let charged = gpu.recording_usage().unwrap().0 - storage;
        let repeated = u64::from(count) * (storage + size_of::<usize>() as u64);
        let fixed = (heap.requests(), charged.checked_sub(repeated).unwrap());
        assert_eq!(*reference.get_or_insert(fixed), fixed, "per-occurrence allocation or charge drift");
        drop(batch);
        gpu.maintain().unwrap();
        assert_eq!(gpu.recording_usage().unwrap(), (storage, 0));
        eprintln!("admit one sealed block occurrences={count} extra_pending_bytes={charged} {heap:?}");
    }
    warm("admit 1000 occurrences and release the builder", || {
        let mut batch = gpu.create_batch().into_result().unwrap();
        add(&mut gpu, &mut batch, 1_000);
        drop(batch);
        gpu.maintain().unwrap();
        assert_eq!(gpu.recording_usage().unwrap(), (storage, 0));
    });
    let witness = Rc::downgrade(&calls);
    drop(calls);
    assert_eq!(witness.strong_count(), 1);
    let (_, release) = measured(|| {
        drop(stream);
        gpu.maintain().unwrap();
        assert_eq!(witness.strong_count(), 0);
        drop(witness);
        assert_eq!(gpu.recording_usage().unwrap(), (0, 0));
    });
    eprintln!("sealed block drops=1 {release:?}");

    // Keep all blocks live independently in a preallocated caller array.
    // Use the live byte count to verify retirement after each group of drops.
    const VIEWS: usize = 100;
    let mut owners = Vec::with_capacity(VIEWS);
    warm("100 independent views and 100 block drops", || {
        let mut frame = gpu.begin_frame().into_result().unwrap();
        for _ in 0..VIEWS {
            owners.push(clear(&mut gpu, &mut frame));
        }
        gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
        drop(frame);
        assert_eq!(gpu.recording_usage().unwrap(), (VIEWS as u64 * storage, 0));
        owners.truncate(VIEWS / 2);
        assert_eq!(gpu.recording_usage().unwrap(), (owners.len() as u64 * storage, 0));
        owners.clear();
        gpu.maintain().unwrap();
        assert_eq!(gpu.recording_usage().unwrap(), (0, 0));
    });
}
