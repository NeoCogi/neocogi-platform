//! Observe compiler and recorder allocations across the generated COM resource factory.
use neocogi_com_sdk::{NcCopyFromBufferOffset, NC_E_OUT_OF_RANGE};
use neocogi_platform::gpu::{abi::*, source::Bytes};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

thread_local! {
    /// Only this regression thread participates; other harness allocations are irrelevant.
    static OBSERVING: Cell<bool> = const { Cell::new(false) };
    /// Largest allocation or reallocation requested during compilation.
    static LARGEST: Cell<usize> = const { Cell::new(0) };
    /// Allocations, zeroed allocations and reallocations inside the measured region.
    static REQUESTS: Cell<usize> = const { Cell::new(0) };
}

/// Allocation observer delegates all storage and failure behavior to the system allocator.
struct Allocator;
#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

/// Never allocates or panics, including during thread-local teardown.
fn observe(size: usize) {
    if OBSERVING.try_with(Cell::get).unwrap_or(false) {
        let _ = LARGEST.try_with(|largest| largest.set(largest.get().max(size)));
        let _ = REQUESTS.try_with(|requests| requests.set(requests.get().saturating_add(1)));
    }
}

// SAFETY: every request and deallocation is forwarded unchanged; observation owns no memory.
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        observe(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        observe(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        observe(size);
        unsafe { System.realloc(pointer, layout, size) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) };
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
    LARGEST.with(|largest| largest.set(0));
    OBSERVING.with(|observing| observing.set(true));
    let result = device
        .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .map_err(|error| error.status);
    OBSERVING.with(|observing| observing.set(false));
    let largest = LARGEST.with(Cell::get);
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
            let _page = testing::bind_uniform(&mut device, &mut view, stage, 0, &[0; 16]).unwrap();
            REQUESTS.set(0);
            OBSERVING.set(true);
            for _ in 0..count {
                if clear {
                    device.clear_color(view.as_com_mut(), 0xff445566).into_result().unwrap();
                } else {
                    device.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
                }
            }
            device.end_view(view.as_com_mut()).into_result().unwrap();
            OBSERVING.set(false);
            let requests = REQUESTS.get();
            let columns = if clear { 1 } else { 2 };
            let ceiling = columns * (2 + count.next_power_of_two().ilog2() as usize) + 1;
            eprintln!("recording clear={clear} commands={count} allocation requests={requests}");
            assert!(
                requests <= ceiling,
                "expected at most {ceiling} allocations for {count} commands, observed {requests}"
            );
            let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
            device.end_frame(frame.as_com_mut()).into_result().unwrap();
            assert_eq!(device.block_snapshot(owner.as_com_ref()).unwrap().commands().len(), count);
            drop(owner);
            drop(view);
            assert_eq!(device.recording_usage().unwrap(), (0, 0));
        }
    }
}
