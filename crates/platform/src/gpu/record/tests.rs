//! Actual generated recorder ABI tests cover admission, lifetime, ordering and immutable draws.
use super::*;
mod release;
use crate::render::geometry::{create_geometry, GpuGeometryDesc, GpuVertexStream, GpuIndexDesc, GpuIndexData};
use neocogi_com_sdk::ComArc;
use crate::gpu::testing::{device as new_device, FAIL_AFTER};
type Fixture = crate::gpu::testing::TestDevice<crate::gpu::testing::Backend>;
use neocogi_com_sdk::{ComResult, NcCopyFromBufferOffset, ComInlineValue, NcOutputWriter, NC_E_DROPPED};

#[com_object(persist = false, interfaces(IGpuDataSource))]
/// Independently callable exact byte producer, without access to renderer internals.
struct Bytes {
    data: Vec<u8>,
}
impl IGpuDataSource for Bytes {
    /// Fixed total length.
    fn byte_count(&self) -> ComResult<u64, NcStatus> {
        ComResult::Ok(self.data.len() as u64)
    }
    /// Initialize the complete requested prefix.
    fn read(&self, output: NcOutputWriter<'_, u8>) -> ComResult<(), NcStatus> {
        copy(&self.data, output).into()
    }
}
/// Typed source constructor; bytes remain owned until the synchronous surface copy ends.
fn bytes(data: Vec<u8>) -> ComArc<IGpuDataSourceAbi> {
    ComArc::new(Bytes { data })
}

/// Exact initialized output copied through generated thunks, not a native slice alias.
fn copy<T: ComInlineValue>(data: &[T], mut output: NcOutputWriter<'_, T>) -> Result<(), NcStatus> {
    let start = usize::try_from(output.offset()).map_err(|_| NC_E_OUT_OF_RANGE)?;
    let end = start.checked_add(output.capacity()).ok_or(NC_E_OUT_OF_RANGE)?;
    output.extend_from_slice(data.get(start..end).ok_or(NC_E_OUT_OF_RANGE)?)
}

#[com_object(persist = false, interfaces(IGpuPipelineSource))]
/// Pipeline descriptor reader owned by the recording fixture.
struct PipelineSource {
    /// Counts derive from the arrays in fixture construction.
    info: GpuPipelineInfo,
    /// Explicit stream stepping.
    layouts: Vec<GpuVertexBufferLayout>,
    /// Explicit attribute footprints.
    attributes: Vec<GpuVertexAttribute>,
    /// Exact stage resource expectations.
    bindings: Vec<GpuShaderBinding>,
}
impl IGpuPipelineSource for PipelineSource {
    /// Fixed header snapshot.
    fn info(&self) -> ComResult<GpuPipelineInfo, NcStatus> {
        ComResult::Ok(self.info)
    }
    /// Exact stream output.
    fn vertex_buffers(&self, output: NcOutputWriter<'_, GpuVertexBufferLayout>) -> ComResult<(), NcStatus> {
        copy(&self.layouts, output).into()
    }
    /// Exact attribute output.
    fn attributes(&self, output: NcOutputWriter<'_, GpuVertexAttribute>) -> ComResult<(), NcStatus> {
        copy(&self.attributes, output).into()
    }
    /// Exact binding output.
    fn bindings(&self, output: NcOutputWriter<'_, GpuShaderBinding>) -> ComResult<(), NcStatus> {
        copy(&self.bindings, output).into()
    }
    /// This fixture declares no transform feedback.
    fn feedback_varyings(&self, _: NcOutputWriter<'_, GpuFeedbackVarying>) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
}

/// Translated visible panel, distinct from its widget-local root origin.
fn root() -> RenderViewRoot {
    RenderViewRoot {
        local: Rect { x: 5, y: 7, width: 100, height: 80 },
        target: Rect { x: 10, y: 20, width: 100, height: 80 },
    }
}

/// Dropping a view handle leaves unfinished recording under host control.
#[test]
fn dropping_unfinished_view_preserves_recording_until_host_expiry() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();

    device.clear_color(view.as_com_mut(), 0xff112233).into_result().unwrap();
    let pending = device.recording_usage().unwrap().0;
    assert!(pending > 0);
    assert_eq!(device.recording_usage().unwrap().1, 1);
    drop(view);
    assert_eq!(device.view_state(frame.as_com_mut()).into_result().unwrap(), RenderViewState::Recording);
    assert_eq!(device.recording_usage().unwrap(), (pending, 0));
    assert_eq!(
        device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().err(),
        Some(RENDER_E_BUSY)
    );
    assert_eq!(device.end_frame(frame.as_com_mut(),), ComResult::Err(RENDER_E_STATE));
    device.expire_view(frame.as_com_mut()).into_result().unwrap();
    assert_eq!(device.recording_usage().unwrap(), (0, 0));
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
}

/// The first command error survives both explicit cancellation and view handle destruction.
#[test]
fn cancel_and_drop_preserve_rejection_and_its_first_status() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();

    device.clear_color(view.as_com_mut(), 0xff112233).into_result().unwrap();
    assert_eq!(device.clear_depth(view.as_com_mut(), f32::NAN), ComResult::Err(NC_E_INVALID_ARG));
    assert_eq!(device.recording_usage().unwrap().0, 0);
    assert_eq!(device.cancel_view(view.as_com_mut(),), ComResult::Err(NC_E_INVALID_ARG));
    assert_eq!(device.cancel_view(view.as_com_mut(),), ComResult::Err(NC_E_INVALID_ARG));
    assert_eq!(device.view_state(frame.as_com_mut()).into_result().unwrap(), RenderViewState::Rejected);
    assert_eq!(device.clear_color(view.as_com_mut(), 0), ComResult::Err(NC_E_INVALID_ARG));
    assert_eq!(device.end_view(view.as_com_mut(),), ComResult::Err(NC_E_INVALID_ARG));
    drop(view);
    assert_eq!(device.view_state(frame.as_com_mut()).into_result().unwrap(), RenderViewState::Rejected);
    assert_eq!(device.recording_usage().unwrap(), (0, 0));
    assert_eq!(device.end_frame(frame.as_com_mut(),), ComResult::Err(NC_E_INVALID_ARG));
    device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    assert_eq!(device.view_state(frame.as_com_mut()), ComResult::Err(NC_E_DROPPED));
}

/// Healthy cancellation releases payload immediately and is the only view abandonment success.
#[test]
fn healthy_cancel_is_idempotent_and_finish_survives_view_handle_drop() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();

    device.clear_color(view.as_com_mut(), 0xff112233).into_result().unwrap();
    device.cancel_view(view.as_com_mut()).into_result().unwrap();
    device.cancel_view(view.as_com_mut()).into_result().unwrap();
    assert_eq!(device.view_state(frame.as_com_mut()).into_result().unwrap(), RenderViewState::Cancelled);
    assert_eq!(device.recording_usage().unwrap().0, 0);
    drop(view);
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();

    device.end_view(view.as_com_mut()).into_result().unwrap();
    assert_eq!(device.cancel_view(view.as_com_mut(),), ComResult::Err(RENDER_E_STATE));
    drop(view);
    assert_eq!(device.view_state(frame.as_com_mut()).into_result().unwrap(), RenderViewState::Committed);
    let block = device.take_block(frame.as_com_mut()).into_result().unwrap();
    assert_eq!(device.take_block(frame.as_com_mut()).into_result().err(), Some(RENDER_E_STATE));
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    drop(block);
    assert_eq!(device.recording_usage().unwrap(), (0, 0));
}
/// Upload complete position records for the test vertex shader.
fn positions(device: &mut Fixture, data: Vec<u8>) -> ComBox<IGpuBufferPageAbi> {
    let desc = GpuBufferDesc {
        byte_len: data.len() as u64,
        usage: GpuBufferUsage::VERTEX,
        memory: GpuMemory::Device,
    };
    let owner = device
        .create_buffer(desc, neocogi_com_sdk::ComOption::Some(bytes(data).as_com_ref()))
        .into_result()
        .unwrap();
    device.current_buffer_page(owner.as_com_ref()).into_result().unwrap()
}

/// A non-indexed triangle can predate its pipeline and outlive its vertex handle.
fn triangle(device: &mut Fixture, vertices: &ComBox<IGpuBufferPageAbi>) -> ComBox<IGpuGeometryAbi> {
    let streams = [Some(GpuVertexStream {
        page: vertices.as_com_ref(),
        offset: 0,
        stride: 12,
        element_count: 3,
    })];
    create_geometry(
        &mut device.encoder(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &streams,
            indices: None,
            ranges: &[GpuDrawRange { first: 0, count: 3 }],
        },
    )
    .unwrap()
}

/// Client-side explicit f32 layout; no generated struct is reinterpreted.
fn floats(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|value| value.to_le_bytes()).collect()
}

/// Ordinary shader with one float3 stream and no semantic transforms.
const VERTICES: &str = r#"(module
  (vertex vs ((position vec3 (location 0))) (returns vec4 (builtin position)) (return (vec4 position 1.0)))
  (fragment fs () (returns vec4 (location 0)) (return (vec4 0.2 0.4 0.8 1.0))))"#;
/// A generic procedural pipeline needs no vertex-buffer binding at all.
const PROCEDURAL: &str = r#"(module
  (vertex vs ((index u32 (builtin vertex_index))) (returns vec4 (builtin position))
    (return (vec4 (f32 (% index 2u)) 0.0 0.5 1.0)))
  (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))"#;

/// No implicit commands are inserted for either target kind.
#[test]
fn empty_views_do_not_clear_depth_and_color_only_targets_reject_depth_clears() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let color_only = device
        .create_surface(RenderSurfaceDesc::Image(Size { width: 16, height: 16 }))
        .into_result()
        .unwrap();
    let depth_enabled = device.framebuffer().unwrap();
    for (resources, clear_depth) in [(&color_only, false), (&depth_enabled, true)] {
        assert!(resources.query::<IRenderHostAbi>().is_err());
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), resources.as_com_ref(), root()).into_result().unwrap();
        if clear_depth {
            device.clear_depth(view.as_com_mut(), 1.0).into_result().unwrap();
        }
        device.end_view(view.as_com_mut()).into_result().unwrap();
        let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
        let block = device.block_snapshot(owner.as_com_ref()).unwrap();
        if clear_depth {
            assert!(matches!(block.commands.as_slice(), [Command::ClearDepth { depth: 1.0, .. }]));
        } else {
            assert!(block.commands.is_empty());
        }
        device.end_frame(frame.as_com_mut()).into_result().unwrap();
    }
    let resources = color_only.clone();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), resources.as_com_ref(), root()).into_result().unwrap();
    assert_eq!(device.clear_depth(view.as_com_mut(), 1.0), ComResult::Err(NC_E_INVALID_ARG));
    assert!(device.take_block(frame.as_com_mut()).into_result().is_err());
}

/// Color-only targets cannot execute pipeline depth tests or writes.
#[test]
fn color_only_pipeline_admission_excludes_depth_state() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let resources = device
        .create_surface(RenderSurfaceDesc::Image(Size { width: 16, height: 16 }))
        .into_result()
        .unwrap();
    let source = crate::gpu::source::Bytes::source(PROCEDURAL.as_bytes().to_vec());
    let vs = device
        .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fs = device
        .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    for state in [
        GpuPipelineInfo {
            depth: GpuDepthState { write: true, ..Default::default() },
            ..Default::default()
        },
        GpuPipelineInfo {
            depth: GpuDepthState {
                compare: GpuCompare::LessEqual,
                ..Default::default()
            },
            ..Default::default()
        },
    ] {
        let desc = crate::gpu::source::PipelineDesc { state, ..Default::default() }.source().unwrap();
        assert!(matches!(
            device.create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref()),
            ComResult::Err(NC_E_INVALID_ARG)
        ));
    }
    let desc = crate::gpu::source::PipelineDesc::default().source().unwrap();
    assert!(
        device
            .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
            .into_result()
            .is_ok()
    );
}

/// Pipeline construction captures shader artifacts while the public shader owners are local.
fn make_pipeline(
    device: &mut Fixture,
    surface: &ComArc<IRenderSurfaceAbi>,
    code: &str,
    layouts: Vec<GpuVertexBufferLayout>,
    attributes: Vec<GpuVertexAttribute>,
    bindings: Vec<GpuShaderBinding>,
) -> ComBox<IGpuPipelineAbi> {
    primitive_pipeline(device, surface, code, layouts, attributes, bindings, Default::default())
}

/// Install a specific input assembly while keeping the same shader entry points.
fn primitive_pipeline(
    device: &mut Fixture,
    surface: &ComArc<IRenderSurfaceAbi>,
    code: &str,
    layouts: Vec<GpuVertexBufferLayout>,
    attributes: Vec<GpuVertexAttribute>,
    bindings: Vec<GpuShaderBinding>,
    primitive: GpuPrimitiveState,
) -> ComBox<IGpuPipelineAbi> {
    let source = bytes(code.as_bytes().to_vec());
    let vertex = device
        .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fragment = device
        .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    let info = GpuPipelineInfo {
        primitive,
        vertex_buffer_count: layouts.len() as u32,
        attribute_count: attributes.len() as u32,
        binding_count: bindings.len() as u32,
        ..GpuPipelineInfo::default()
    };
    let source: ComArc<IGpuPipelineSourceAbi> = ComArc::new(PipelineSource { info, layouts, attributes, bindings });
    device
        .create_pipeline(surface.as_com_ref(), source.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
        .into_result()
        .unwrap()
}
/// Standard float3 test layout, still owned entirely by the test fixture.
fn vertex_pipeline(device: &mut Fixture, surface: &ComArc<IRenderSurfaceAbi>) -> ComBox<IGpuPipelineAbi> {
    make_pipeline(
        device,
        surface,
        VERTICES,
        vec![GpuVertexBufferLayout {
            slot: 0,
            stride: 12,
            step: GpuStepMode::Vertex,
        }],
        vec![GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32, 3, GpuVertexConversion::Float)],
        Vec::new(),
    )
}

/// Shared 64-byte vertex uniform for capture and replay tests.
fn transform_pipeline(gpu: &mut Fixture, surface: &ComArc<IRenderSurfaceAbi>) -> ComBox<IGpuPipelineAbi> {
    let stage = GpuShaderStage::Vertex;
    make_pipeline(
        gpu,
        surface,
        r#"(module
        (struct Transform (a vec4) (b vec4) (c vec4) (d vec4))
        (uniform transform Transform vertex 0)
        (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
          (let p ((array vec2 3) (vec2 -1.0 -1.0) (vec2 3.0 -1.0) (vec2 -1.0 3.0)))
          (return (+ (vec4 (index p i) 0.0 1.0) (. transform a))))
        (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))"#,
        vec![],
        vec![],
        vec![GpuShaderBinding {
            stage,
            slot: 0,
            kind: GpuBindingKind::Uniform(64),
        }],
    )
}

/// Measure the actual ranges retained by one hundred draws, then ask
/// the backend for each one twice. Only one prefix refresh may occur.
#[test]
fn hundred_draws_share_one_refresh_and_replay_without_uploading() {
    use crate::gpu::testing::{Preparation, RefreshProbe};
    use neocogi_com_sdk::ComOption;
    let mut gpu = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let core = gpu.core();
    let surface = gpu.framebuffer().unwrap();
    let stage = GpuShaderStage::Vertex;
    let pipeline = transform_pipeline(&mut gpu, &surface);
    const LEN: u64 = 25_408;
    let mut upload = gpu
        .create_buffer(
            GpuBufferDesc {
                byte_len: LEN,
                usage: GpuBufferUsage::UNIFORM,
                memory: GpuMemory::Upload,
            },
            ComOption::None,
        )
        .into_result()
        .unwrap();
    assert_eq!(gpu.linear_backing_bytes().unwrap(), LEN * 3 * if cfg!(feature = "wgpu") { 3 } else { 2 });

    // The CPU fixture creates native storage lazily. Prime one slot and
    // keep the two others pinned so this test exercises a resident slot.
    let mut acquire = || gpu.acquire_upload_page(upload.as_com_mut()).into_result().unwrap();
    let mut prior = acquire();
    let _second = acquire();
    let _third = acquire();
    gpu.append_buffer(prior.as_com_mut(), NcCopyFromBufferOffset::new(0, &[255; 64]))
        .into_result()
        .unwrap();
    gpu.seal_upload_page(prior.as_com_mut()).into_result().unwrap();
    let native = gpu.page_snapshot(prior.as_com_ref()).unwrap().native(&mut Preparation::new(&core)).unwrap();
    drop((prior, native));
    let allocations = core.created();
    let mut page = gpu.acquire_upload_page(upload.as_com_mut()).into_result().unwrap();
    // The CPU fence returns Pending exactly once. Recording must leave
    // that first poll for the caller, even across a hundred appends.
    let fence = gpu.completion().fence_result().into_result().unwrap();
    let retirements = gpu.retirements();
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let mut view = gpu.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let mut peak = 0;
    for i in 0..100u8 {
        let range = gpu
            .append_buffer(page.as_com_mut(), NcCopyFromBufferOffset::new(0, &[i; 64]))
            .into_result()
            .unwrap();
        assert_eq!((range.offset, range.byte_len), (u64::from(i) * 256, 64));
        gpu.bind_uniform_buffer(view.as_com_mut(), stage, 0, page.as_com_ref(), range)
            .into_result()
            .unwrap();
        gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
        peak = peak.max(gpu.recording_usage().unwrap().0);
    }
    assert_eq!(
        gpu.append_buffer(page.as_com_mut(), NcCopyFromBufferOffset::new(0, &[0; 64]))
            .into_result()
            .err(),
        Some(NC_E_OUT_OF_RANGE)
    );
    assert_eq!(gpu.retirements(), retirements);
    assert_eq!(gpu.completion().poll(fence.as_com_ref()).into_result(), Ok(GpuCompletion::Pending));
    assert_eq!(gpu.completion().poll(fence.as_com_ref()).into_result(), Ok(GpuCompletion::Complete));
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    gpu.seal_upload_page(page.as_com_mut()).into_result().unwrap();
    let block = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    drop((page, upload, owner));
    let mut probe = RefreshProbe {
        bytes: vec![255; LEN as usize],
        ..Default::default()
    };
    for _ in 0..2 {
        let mut count = 0;
        for draw in block.draws() {
            let data = &draw.uniforms[0].data;
            assert_eq!(data.offset() as usize, count * 256);
            let _ = data.buffer.native(&mut Preparation::with_probe(&core, &mut probe)).unwrap();
            assert_eq!(&probe.bytes[count * 256..count * 256 + 64], &[count as u8; 64]);
            count += 1;
        }
        assert_eq!(count, 100);
        assert_eq!(core.created(), allocations);
        assert_eq!(probe.attempts.as_slice(), std::slice::from_ref(&(0..LEN as usize)));
    }
    assert!(probe.bytes[64..256].iter().all(|b| *b == 0));
    eprintln!("100 draws, peak pending recording bytes {peak}");
}

/// Multiple initialized ranges can share one generation through replay.
#[test]
fn same_frame_uniform_draws_capture_only_the_requested_revisions() {
    let mut gpu = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let resources = gpu.framebuffer().unwrap();
    let owner = crate::gpu::testing::sampled::uniform_update_block(&mut gpu, &resources);
    let block = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    let draws: Vec<_> = block.draws().map(|draw| &draw.uniforms[0].data.buffer).collect();
    assert_eq!(draws.len(), 8);
    assert!(draws[..7].iter().all(|v| Rc::ptr_eq(v, draws[0])));
    assert_ne!(draws[0].key.storage, draws[7].key.storage);
    let offsets: Vec<_> = block.draws().map(|d| d.uniforms[0].data.offset()).collect();
    assert_eq!(offsets, [0, 256, 512, 768, 1024, 1280, 1280, 0]);
}

/// Retargeting does not alter the first command. Its page remains open until
/// the first preparation, even if the frame has ended.
#[test]
fn two_vertex_ranges_share_a_page_and_one_automatic_seal() {
    let mut gpu = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let surface = gpu.framebuffer().unwrap();
    let pipeline = vertex_pipeline(&mut gpu, &surface);
    let mut buffer = gpu
        .create_buffer(
            GpuBufferDesc {
                byte_len: 80,
                usage: GpuBufferUsage::VERTEX,
                memory: GpuMemory::Upload,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let mut page = crate::gpu::testing::upload_page(&mut gpu, buffer.as_com_mut(), &[1; 36]).unwrap();
    let mut geometry = triangle(&mut gpu, &page);
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let mut view = gpu.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let span = GpuVertexStreamInfo { offset: 36, stride: 12, element_count: 3 };
    let change = |gpu: &mut Fixture, mesh: &mut ComBox<IGpuGeometryAbi>, page: &ComBox<IGpuBufferPageAbi>, s| {
        gpu.set_geometry_stream(mesh.as_com_mut(), 0, page.as_com_ref(), s).into_result()
    };
    assert_eq!(change(&mut gpu, &mut geometry, &page, span), Err(NC_E_OUT_OF_RANGE));
    gpu.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1).into_result().unwrap();
    gpu.append_buffer(page.as_com_mut(), NcCopyFromBufferOffset::new(0, &[2; 36]))
        .into_result()
        .unwrap();
    assert_eq!(
        change(&mut gpu, &mut geometry, &page, GpuVertexStreamInfo { stride: 8, ..span }),
        Err(NC_E_INVALID_ARG)
    );
    change(&mut gpu, &mut geometry, &page, span).unwrap();
    gpu.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1).into_result().unwrap();
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    gpu.append_buffer(page.as_com_mut(), NcCopyFromBufferOffset::new(0, &[3; 4]))
        .into_result()
        .unwrap();
    let block = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    let offsets: Vec<_> = block.draws().map(|d| d.vertex_buffers[0].offset).collect();
    assert_eq!(offsets, [0, 36]);
    assert_eq!(
        gpu.append_buffer(page.as_com_mut(), NcCopyFromBufferOffset::new(0, &[4])).into_result().err(),
        Some(RENDER_E_STATE)
    );
    drop((geometry, page));
    let _a = gpu.acquire_upload_page(buffer.as_com_mut()).into_result().unwrap();
    let _b = gpu.acquire_upload_page(buffer.as_com_mut()).into_result().unwrap();
    assert_eq!(gpu.acquire_upload_page(buffer.as_com_mut()).into_result().err(), Some(RENDER_E_BUSY));
    drop(block);
    assert_eq!(gpu.acquire_upload_page(buffer.as_com_mut()).into_result().err(), Some(RENDER_E_BUSY));
    drop(owner);
    gpu.acquire_upload_page(buffer.as_com_mut()).into_result().unwrap();
}

#[test]
fn draws_snapshot_versions_in_order_and_finished_owner_drop_preserves_the_block() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let pipeline = vertex_pipeline(&mut device, &surface);
    let mut vertices = device
        .create_buffer(
            GpuBufferDesc {
                byte_len: 36,
                usage: GpuBufferUsage::VERTEX,
                memory: GpuMemory::Upload,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();

    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
    device.clear_depth(view.as_com_mut(), 1.0).into_result().unwrap();

    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let first = crate::gpu::testing::upload_page(&mut device, vertices.as_com_mut(), &[0; 36]).unwrap();
    let mut geometry = triangle(&mut device, &first);
    device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1).into_result().unwrap();
    let page = crate::gpu::testing::upload_page(&mut device, vertices.as_com_mut(), &floats(&[0.25; 9])).unwrap();
    device
        .set_geometry_stream(
            geometry.as_com_mut(),
            0,
            page.as_com_ref(),
            GpuVertexStreamInfo { offset: 0, stride: 12, element_count: 3 },
        )
        .into_result()
        .unwrap();
    drop((page, first));
    device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1).into_result().unwrap();
    device.end_view(view.as_com_mut()).into_result().unwrap();
    assert_eq!(device.view_state(frame.as_com_mut()).into_result().unwrap(), RenderViewState::Committed);
    drop(view);
    drop(geometry);
    drop(vertices);
    drop(pipeline);
    assert!(device.end_frame(frame.as_com_mut(),).into_result().is_err()); // The host still needs to take the sealed block.
    let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
    assert!(device.take_block(frame.as_com_mut()).into_result().is_err());
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    let block = device.block_snapshot(owner.as_com_ref()).unwrap();
    assert_eq!(block.commands.len(), 3); // One root depth init plus two generic draws.
    let a = block.draw_at(1).unwrap();
    let b = block.draw_at(2).unwrap();
    assert!(!Rc::ptr_eq(&a.vertex_buffers[0].buffer, &b.vertex_buffers[0].buffer));
    assert_eq!(&a.vertex_buffers[0].buffer.bytes.as_slice()[..4], &0.0f32.to_le_bytes());
    assert_eq!(&b.vertex_buffers[0].buffer.bytes.as_slice()[..4], &0.25f32.to_le_bytes());
    assert_eq!(a.viewport.x, 10);
    assert_eq!(a.viewport.width, 100);
}

/// Native lowering retains capacity without retaining a block, view handle or target.
#[test]
fn command_capacity_stays_reserved_until_the_last_native_copy_drops() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();

    device.clear_color(view.as_com_mut(), 0xffabcdef).into_result().unwrap();
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    let block = device.block_snapshot(owner.as_com_ref()).unwrap();
    let charges = block.retain_capacity();
    let before = device.recording_usage().unwrap().0;
    assert!(before > 0);
    let retained = charges.clone();
    drop((block, owner, view, frame, charges));
    assert_eq!(device.recording_usage().unwrap(), (before, 0));
    drop(retained);
    assert_eq!(device.recording_usage().unwrap(), (0, 0));
}

/// A binding holds a weak reference. Dropping the owner before drawing makes the draw fail.
#[test]
fn weak_bindings_do_not_keep_resource_owners_alive() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let pipeline = vertex_pipeline(&mut device, &surface);
    let vertices = positions(&mut device, floats(&[0.0; 9]));
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();

    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let geometry = triangle(&mut device, &vertices);
    drop(vertices);
    drop(pipeline);
    // A later registration must not revive an expired binding, even on address reuse.
    let _replacement = vertex_pipeline(&mut device, &surface);
    assert!(matches!(
        device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1),
        ComResult::Err(NC_E_DROPPED)
    ));
    assert_eq!(device.view_state(frame.as_com_mut()).into_result().unwrap(), RenderViewState::Rejected);
    assert_eq!(device.recording_usage().unwrap().0, 0);
    assert!(device.end_view(view.as_com_mut(),).into_result().is_err());
    assert_eq!(device.cancel_view(view.as_com_mut(),), ComResult::Err(NC_E_DROPPED));
    assert_eq!(device.end_frame(frame.as_com_mut(),), ComResult::Err(NC_E_DROPPED));
    device.abort_frame(frame.as_com_mut()).into_result().unwrap();
}

/// Session expiry releases command storage. Only dropping a handle frees its view slot.
#[test]
fn expired_view_handles_count_against_the_limit_until_dropped() {
    let mut device = Fixture::with_compiler_and_budget(
        crate::gpu::testing::Core::new(),
        ComArc::new(neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap()),
        RenderBudget { live_views: 2, ..RenderBudget::default() },
    );
    let surface = device.framebuffer().unwrap();

    let mut retained = Vec::new();
    for expected in 1..=2 {
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();

        device.clear_color(view.as_com_mut(), 0xff123456).into_result().unwrap();
        assert!(device.recording_usage().unwrap().0 > 0);
        device.expire_view(frame.as_com_mut()).into_result().unwrap();
        device.end_frame(frame.as_com_mut()).into_result().unwrap();
        assert_eq!(device.recording_usage().unwrap(), (0, expected));
        assert!(matches!(device.clear_color(view.as_com_mut(), 0), ComResult::Err(NC_E_DROPPED)));
        retained.push(view);
    }
    let mut frame = device.begin_frame().into_result().unwrap();
    assert!(matches!(
        device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()),
        ComResult::Err(NC_E_OUT_OF_RANGE)
    ));
    let pending = 0;

    // Cancelling an expired handle leaves both slots occupied. Dropping it frees just one.
    let mut stale = retained.pop().unwrap();
    assert_eq!(device.reset(stale.as_com_mut(),), ComResult::Err(NC_E_DROPPED));
    assert_eq!(device.cancel_view(stale.as_com_mut(),), ComResult::Err(NC_E_DROPPED));
    assert_eq!(device.recording_usage().unwrap(), (pending, 2));
    drop(stale);
    assert_eq!(device.recording_usage().unwrap(), (pending, 1));

    // Releasing a handle makes its quota available on the same frame.
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
    assert_eq!(device.recording_usage().unwrap().1, 2);
    device.cancel_view(view.as_com_mut()).into_result().unwrap();
    assert_eq!(device.recording_usage().unwrap(), (0, 2));
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    drop(view);
    assert_eq!(device.recording_usage().unwrap(), (0, 1));
    drop(retained);
    assert_eq!(device.recording_usage().unwrap(), (0, 0));
}

/// Abandoned CPU traversals restore admission without needing a native render call.
#[test]
fn frame_drop_aborts_pending_work_and_old_finished_drop_cannot_abort_a_new_frame() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();

    let mut first = device.begin_frame().into_result().unwrap();
    assert!(device.begin_frame().into_result().is_err());
    let mut view = device.begin_view(first.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();

    device.abort_frame(first.as_com_mut()).into_result().unwrap();
    assert!(device.view_info(view.as_com_mut(),).into_result().is_err());
    assert_eq!(device.recording_usage().unwrap().0, 0);
    let mut next = device.begin_frame().into_result().unwrap();
    drop(first); // Must not reset the next frame's active flag.
    assert!(device.begin_frame().into_result().is_err());
    device.end_frame(next.as_com_mut()).into_result().unwrap();
    let mut final_frame = device.begin_frame().into_result().unwrap();
    let mut final_view = device.begin_view(final_frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();

    drop(final_frame);
    assert!(matches!(device.clear_color(final_view.as_com_mut(), 0), ComResult::Err(NC_E_DROPPED)));
    assert!(device.end_view(view.as_com_mut(),).into_result().is_err());
}

/// Attempts span distinct targets, including cancelled work and explicit regional clears.
#[test]
fn attempted_work_counts_across_cancellations_and_sequential_views() {
    let mut device = Fixture::with_compiler_and_budget(
        crate::gpu::testing::Core::new(),
        ComArc::new(neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap()),
        RenderBudget {
            frame_draws: 3,
            ..RenderBudget::default()
        },
    );
    let surface = device.framebuffer().unwrap();

    let mut frame = device.begin_frame().into_result().unwrap();
    let mut a = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
    device.clear_depth(a.as_com_mut(), 1.0).into_result().unwrap();
    device.clear_color(a.as_com_mut(), 0).into_result().unwrap(); // Root init + clear = 2 attempts.
    device.cancel_view(a.as_com_mut()).into_result().unwrap();
    let second = device
        .create_surface(RenderSurfaceDesc::Image(Size { width: 64, height: 64 }))
        .into_result()
        .unwrap();
    let mut b = device.begin_view(frame.as_com_mut(), second.as_com_ref(), root()).into_result().unwrap();
    device.clear_color(b.as_com_mut(), 0).into_result().unwrap();
    assert!(matches!(device.clear_color(b.as_com_mut(), 0), ComResult::Err(NC_E_OUT_OF_RANGE)));
    assert_eq!(device.cancel_view(b.as_com_mut(),), ComResult::Err(NC_E_OUT_OF_RANGE));
    assert!(device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().is_err());
    device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    let mut next = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(next.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();

    device.clear_depth(view.as_com_mut(), 0.25).into_result().unwrap();
    device.cancel_view(view.as_com_mut()).into_result().unwrap();
    device.end_frame(next.as_com_mut()).into_result().unwrap();
}

/// Explicit nested depth/color clears carry their bounded target rectangles and exact values.
#[test]
fn scoped_clears_flatten_clips_and_reset_does_not_clear_attachment_depth() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
    device.clear_depth(view.as_com_mut(), 1.0).into_result().unwrap();

    device
        .push_view(view.as_com_mut(), Rect { x: 20, y: 10, width: 50, height: 40 })
        .into_result()
        .unwrap();
    device
        .push_clip(
            view.as_com_mut(),
            Rect {
                x: -1000,
                y: -1000,
                width: i32::MAX,
                height: i32::MAX,
            },
        )
        .into_result()
        .unwrap();
    device.clear_color(view.as_com_mut(), 0xff332211).into_result().unwrap();
    device.clear_depth(view.as_com_mut(), 0.25).into_result().unwrap();
    device.reset(view.as_com_mut()).into_result().unwrap();
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    let block = device.block_snapshot(owner.as_com_ref()).unwrap();
    assert_eq!(block.commands.len(), 3);
    let Command::ClearColor { rgba, clip, .. } = block.commands[1] else {
        panic!("regional color")
    };
    assert_eq!(rgba, 0xff332211);
    assert_eq!((clip.x, clip.y, clip.width, clip.height), (30, 30, 50, 40));
    let Command::ClearDepth { depth, clip, .. } = block.commands[2] else {
        panic!("regional depth")
    };
    assert_eq!(depth, 0.25);
    assert_eq!((clip.x, clip.y, clip.width, clip.height), (30, 30, 50, 40));
}

/// A sealed block owns its exact target after the original surface drops.
#[test]
fn dropping_the_surface_preserves_a_sealed_view_and_its_commands() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let account = device.account().unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();

    device.clear_color(view.as_com_mut(), 0xff123456).into_result().unwrap();
    device.end_view(view.as_com_mut()).into_result().unwrap();
    drop(surface);
    assert_eq!(device.view_state(frame.as_com_mut()).into_result().unwrap(), RenderViewState::Committed);
    assert!(account.pending_bytes() > 0);
    let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    let captured = device.block_snapshot(owner.as_com_ref()).unwrap();
    captured.admit_on(&device.core()).unwrap();
    assert!(matches!(captured.commands.as_slice(), [Command::ClearColor { .. }]));
    drop(owner);
    device.maintain().unwrap();
    assert!(account.pending_bytes() > 0);
    drop(captured);
    assert_eq!(account.pending_bytes(), 0);
}

/// Runtime authority is object identity, not interface compatibility or a guessed owner number.
#[test]
fn other_device_blocks_factories_and_client_qi_cannot_recover_host_authority() {
    #[com_object(persist = false, interfaces(IRenderViewBlock), ownership = exclusive)]
    /// Correct interface, no registered renderer provenance.
    struct Forged;
    impl IRenderViewBlock for Forged {}
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let mut other = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let foreign = other.framebuffer().unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    assert!(matches!(
        device.begin_view(frame.as_com_mut(), foreign.as_com_ref(), root()),
        ComResult::Err(RENDER_E_OWNER)
    ));
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();

    assert!(view.query_ref::<IRenderEncoderAbi>().is_err());
    assert!(view.query_ref::<IRenderHostAbi>().is_err());
    assert!(view.query_ref::<IRenderDeviceAbi>().is_err());
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
    assert!(matches!(other.block_snapshot(owner.as_com_ref()), Err(RENDER_E_OWNER)));
    let forged: ComBox<IRenderViewBlockAbi> = ComBox::new(Forged);
    assert!(matches!(device.block_snapshot(forged.as_com_ref()), Err(RENDER_E_OWNER)));
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
}

/// Zero-instance calls still consume the selected range’s element budget.
#[test]
fn zero_instance_work_is_charged_and_disabled_restart_preserves_max_indices() {
    let mut device = Fixture::with_compiler_and_budget(
        crate::gpu::testing::Core::new(),
        ComArc::new(neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap()),
        RenderBudget {
            frame_elements: 6,
            ..RenderBudget::default()
        },
    );
    let surface = device.framebuffer().unwrap();
    let pipeline = make_pipeline(&mut device, &surface, PROCEDURAL, Vec::new(), Vec::new(), Vec::new());
    let geometry = create_geometry(
        &mut device.encoder(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[0; 10]),
                sets_per_page: 0,
            }),
            ranges: &[GpuDrawRange { first: 0, count: 10 }],
        },
    )
    .unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();

    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    assert!(matches!(
        device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 0),
        ComResult::Err(NC_E_OUT_OF_RANGE)
    ));
    assert_eq!(device.cancel_view(view.as_com_mut(),), ComResult::Err(NC_E_OUT_OF_RANGE));
    assert_eq!(device.end_frame(frame.as_com_mut(),), ComResult::Err(NC_E_OUT_OF_RANGE));
    device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    create_geometry(
        &mut device.encoder(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[u16::MAX, 0, 1]),
                sets_per_page: 0,
            }),
            ranges: &[GpuDrawRange { first: 0, count: 3 }],
        },
    )
    .unwrap();
}

/// Pipeline layouts combine independently created buffers; draw admission validates every stream.
#[test]
fn invalid_range_instance_binding_procedural_input_and_depth_reject_atomically() {
    for case in 0..5 {
        let mut device = new_device(ComArc::new(
            neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
        ));
        let surface = device.framebuffer().unwrap();
        let pipeline = vertex_pipeline(&mut device, &surface);
        let vertices = positions(&mut device, floats(&[0.0; 9]));
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();

        device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        let geometry = triangle(&mut device, &vertices);
        let error = match case {
            0 => device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 1, 1),
            1 => device.bind_instance_buffer(
                view.as_com_mut(),
                16,
                vertices.as_com_ref(),
                GpuVertexStreamInfo { offset: 0, stride: 12, element_count: 3 },
            ),
            2 => device.draw(view.as_com_mut(), 4, 1, 0),
            3 => device.clear_depth(view.as_com_mut(), f32::NAN),
            _ => device.clear_depth(view.as_com_mut(), 1.25),
        };
        assert!(error.into_result().is_err());
        let first = error.into_result().unwrap_err();
        assert_eq!(device.recording_usage().unwrap().0, 0);
        assert!(device.reset(view.as_com_mut(),).into_result().is_err());
        assert!(device.end_view(view.as_com_mut(),).into_result().is_err());
        assert_eq!(device.cancel_view(view.as_com_mut(),), ComResult::Err(first));
        assert_eq!(device.end_frame(frame.as_com_mut(),), ComResult::Err(first));
        device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    }
}

/// A balanced finish and explicit cancellation are distinct terminal outcomes.
#[test]
fn unbalanced_stack_and_root_pop_reject_even_after_cancel() {
    for unbalanced in [false, true] {
        let mut device = new_device(ComArc::new(
            neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
        ));
        let surface = device.framebuffer().unwrap();
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();

        if unbalanced {
            device
                .push_clip(view.as_com_mut(), Rect { x: 0, y: 0, width: 10, height: 10 })
                .into_result()
                .unwrap();
            assert!(device.end_view(view.as_com_mut(),).into_result().is_err());
        } else {
            assert!(device.pop(view.as_com_mut(),).into_result().is_err());
        }
        assert!(device.take_block(frame.as_com_mut()).into_result().is_err());
        let first = device.end_frame(frame.as_com_mut()).into_result().unwrap_err();
        assert_eq!(device.cancel_view(view.as_com_mut(),), ComResult::Err(first));
        assert_eq!(device.view_state(frame.as_com_mut()).into_result().unwrap(), RenderViewState::Rejected);
        assert_eq!(device.end_frame(frame.as_com_mut(),), ComResult::Err(first));
        device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    }
}

/// Per-instance streams need their own coverage; vertex count cannot certify their bounds.
#[test]
fn instance_streams_are_validated_independently_and_capture_each_binding() {
    for valid in [false, true] {
        let mut device = new_device(ComArc::new(
            neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
        ));
        let surface = device.framebuffer().unwrap();
        let pipeline = paired_pipeline(&mut device, &surface, GpuStepMode::Instance { divisor: 1 }, 8);
        let vertices = positions(&mut device, floats(&[0.0; 9]));
        let count = if valid { 3 } else { 2 };
        let offsets = positions(&mut device, vec![0; count as usize * 8]);
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
        device.clear_depth(view.as_com_mut(), 1.0).into_result().unwrap();

        device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        let geometry = triangle(&mut device, &vertices);
        device
            .bind_instance_buffer(
                view.as_com_mut(),
                15,
                offsets.as_com_ref(),
                GpuVertexStreamInfo {
                    offset: 8,
                    stride: 8,
                    element_count: count - 1,
                },
            )
            .into_result()
            .unwrap();
        assert_eq!(
            device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 2).into_result().is_ok(),
            valid
        );
        if valid {
            device.end_view(view.as_com_mut()).into_result().unwrap();
            let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
            let block = device.block_snapshot(owner.as_com_ref()).unwrap();
            let draw = block.draw_at(1).unwrap();
            assert_eq!(draw.vertex_buffers.len(), 2);
            assert_eq!(draw.vertex_buffers.iter().find(|v| v.slot == 15).unwrap().offset, 8);
            assert!(matches!(draw.range, DrawRange::Vertices { instances: 2, .. }));
        } else {
            assert_eq!(device.cancel_view(view.as_com_mut(),), ComResult::Err(NC_E_OUT_OF_RANGE));
            assert_eq!(device.end_frame(frame.as_com_mut(),), ComResult::Err(NC_E_OUT_OF_RANGE));
            device.abort_frame(frame.as_com_mut()).into_result().unwrap();
        }
        if valid {
            device.end_frame(frame.as_com_mut()).into_result().unwrap();
        }
    }
}

/// Uniform pushes and texture updates between draws cannot rewrite earlier recorded data.
#[test]
fn sampled_and_uniform_versions_are_captured_per_draw() {
    const CODE: &str = r#"(module
  (struct Tint (color vec4))
  (uniform tint Tint fragment 0)
  (texture image fragment 0)
  (struct Out (position vec4 (builtin position)) (uv vec2 (location 0)))
  (vertex vs ((position vec3 (location 0))) (returns Out) (return (Out (vec4 position 1.0) (vec2 0.5))))
  (fragment fs ((input Out)) (returns vec4 (location 0))
    (return (* (sample image (. input uv)) (. tint color)))))"#;
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let pipeline = make_pipeline(
        &mut device,
        &surface,
        CODE,
        vec![GpuVertexBufferLayout {
            slot: 0,
            stride: 12,
            step: GpuStepMode::Vertex,
        }],
        vec![GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32, 3, GpuVertexConversion::Float)],
        vec![
            GpuShaderBinding {
                stage: GpuShaderStage::Fragment,
                slot: 0,
                kind: GpuBindingKind::Uniform(16),
            },
            GpuShaderBinding {
                stage: GpuShaderStage::Fragment,
                slot: 0,
                kind: GpuBindingKind::SampledTexture(GpuSampledType::FLOAT_2D),
            },
        ],
    );
    let vertices = positions(&mut device, floats(&[0.0; 9]));
    let mut texture = device
        .create_texture(
            GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Streamed),
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    crate::gpu::testing::write_pixels(&mut device, texture.as_com_mut(), Rect { x: 0, y: 0, width: 1, height: 1 }, &[255; 4]).unwrap();
    let sampler = device.create_sampler(GpuSamplerDesc::default()).into_result().unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
    device.clear_depth(view.as_com_mut(), 1.0).into_result().unwrap();

    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    use crate::gpu::resource::VALIDATED;
    VALIDATED.set(0);
    let streams = [Some(GpuVertexStream {
        page: vertices.as_com_ref(),
        offset: 0,
        stride: 12,
        element_count: 3,
    })];
    let geometry = create_geometry(
        &mut device.encoder(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &streams,
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[0, 1, 2]),
                sets_per_page: 1,
            }),
            ranges: &[GpuDrawRange { first: 0, count: 3 }],
        },
    )
    .unwrap();
    assert_eq!(VALIDATED.get(), 3);
    device
        .bind_texture(
            view.as_com_mut(),
            GpuShaderStage::Fragment,
            0,
            texture.as_com_ref(),
            Default::default(),
            sampler.as_com_ref(),
        )
        .into_result()
        .unwrap();
    let a = floats(&[1.0; 4]);
    let mut uniform = device
        .create_buffer(
            GpuBufferDesc {
                byte_len: 272,
                usage: GpuBufferUsage::UNIFORM,
                memory: GpuMemory::Upload,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let page = crate::gpu::testing::upload_page(&mut device, uniform.as_com_mut(), &[&[0; 256][..], &a].concat()).unwrap();
    device
        .bind_uniform_buffer(
            view.as_com_mut(),
            GpuShaderStage::Fragment,
            0,
            page.as_com_ref(),
            GpuBufferRange { offset: 256, byte_len: 16 },
        )
        .into_result()
        .unwrap();
    device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1).into_result().unwrap();
    device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1).into_result().unwrap();
    crate::gpu::testing::write_pixels(&mut device, texture.as_com_mut(), Rect { x: 0, y: 0, width: 1, height: 1 }, &[0; 4]).unwrap();
    device
        .bind_texture(
            view.as_com_mut(),
            GpuShaderStage::Fragment,
            0,
            texture.as_com_ref(),
            GpuTextureView {
                swizzle: [GpuSwizzle::One; 4],
                ..Default::default()
            },
            sampler.as_com_ref(),
        )
        .into_result()
        .unwrap();
    let b = floats(&[0.5; 4]);
    let next = crate::gpu::testing::upload_page(&mut device, uniform.as_com_mut(), &[&[0; 256][..], &b].concat()).unwrap();
    device
        .bind_uniform_buffer(
            view.as_com_mut(),
            GpuShaderStage::Fragment,
            0,
            next.as_com_ref(),
            GpuBufferRange { offset: 256, byte_len: 16 },
        )
        .into_result()
        .unwrap();
    device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1).into_result().unwrap();
    assert_eq!(VALIDATED.get(), 3);
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
    let block = device.block_snapshot(owner.as_com_ref()).unwrap();
    drop((page, next, uniform, texture, sampler, vertices, geometry, pipeline));
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    let [first, repeat, last] = [1, 2, 3].map(|i| block.draw_at(i).unwrap());
    assert_eq!(block.commands().len(), 4);
    {
        let blocks = [&first, &repeat, &last].map(|draw| {
            assert_eq!(draw.uniforms.len(), 2);
            let private = &draw.uniforms[1];
            assert_eq!((private.stage, private.slot), (GpuShaderStage::Fragment, 12));
            assert_eq!((private.data.offset(), private.data.byte_len()), (0, 144));
            &private.data
        });
        assert!(Rc::ptr_eq(&blocks[0].buffer, &blocks[1].buffer));
        assert!(!Rc::ptr_eq(&blocks[0].buffer, &blocks[2].buffer));
        for (block, code) in blocks.into_iter().zip([0o3210u32, 0o3210, 0o5555]) {
            let mut expected = [0u8; 144];
            expected[..4].copy_from_slice(&1u32.to_ne_bytes());
            expected[64..68].copy_from_slice(&code.to_ne_bytes());
            expected[132..136].copy_from_slice(&1f32.to_ne_bytes());
            expected[136..140].copy_from_slice(&1f32.to_ne_bytes());
            assert_eq!(block.bytes(), expected);
        }
    }
    let ranges = [&first, &repeat, &last].map(|draw| &draw.uniforms[0].data);
    assert!(Rc::ptr_eq(&ranges[0].buffer, &ranges[1].buffer));
    assert!(!Rc::ptr_eq(&ranges[0].buffer, &ranges[2].buffer));
    for (data, expected) in ranges.into_iter().zip([&a, &a, &b]) {
        assert_eq!((data.offset(), data.byte_len()), (256, 16));
        assert_eq!(data.bytes(), expected);
    }
    assert_eq!(first.textures[0].texture.pixels().unwrap(), [255; 4]);
    assert_eq!(last.textures[0].texture.pixels().unwrap(), [0; 4]);
    drop((block, owner));
    assert_eq!(device.recording_usage().unwrap().0, 0);
    assert_eq!(device.live_bytes().unwrap(), 0);
}

/// Measure recorder capacity independently of the storage formula.
#[test]
fn pending_draw_capacity_tracks_the_selected_binding_kinds() {
    use crate::gpu::testing::Backend;
    use std::mem::size_of;
    let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let baseline = {
        let surface = device.framebuffer().unwrap();
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();

        let pending = device.recording_usage().unwrap().0;
        device.cancel_view(view.as_com_mut()).into_result().unwrap();
        device.end_frame(frame.as_com_mut()).into_result().unwrap();
        pending
    };
    for (uniform, sampled, expression) in [
        (false, false, "(vec4 1.0)"),
        (true, false, "(. tint color)"),
        (false, true, "(sample image (vec2 0.5))"),
        (true, true, "(* (sample image (vec2 0.5)) (. tint color))"),
    ] {
        let code = format!(
            "(module (struct Tint (color vec4)) (uniform tint Tint fragment 0) (texture image fragment 0)
          (vertex vs ((p vec3 (location 0))) (returns vec4 (builtin position)) (return (vec4 p 1.0)))
          (fragment fs () (returns vec4 (location 0)) (return {expression})))"
        );
        let draw = size_of::<Command<Backend>>()
            + size_of::<VertexBinding<Backend>>()
            + usize::from(uniform) * size_of::<UniformBinding<Backend>>()
            + usize::from(sampled) * size_of::<SampledBinding<Backend>>()
            + usize::from(sampled) * size_of::<UniformBinding<Backend>>();
        let exact = baseline + draw as u64;
        // With all binding classes present the first draw reserves four
        // independent columns. Fail each, including after earlier moves.
        let faults = (0..if uniform && sampled { 4 } else { 0 }).map(|n| (false, Some(n)));
        for (short, fault) in [(false, None), (true, None)].into_iter().chain(faults) {
            let mut device = Fixture::with_compiler_and_budget(
                crate::gpu::testing::Core::new(),
                ComArc::new(crate::render::compiler::CompilerObject::new(ShaderTarget::Wgsl).unwrap()),
                RenderBudget {
                    pending_bytes: exact - u64::from(short),
                    ..Default::default()
                },
            );
            let surface = device.framebuffer().unwrap();
            let stage = GpuShaderStage::Fragment;
            let mut bindings = Vec::new();
            if uniform {
                bindings.push(GpuShaderBinding {
                    stage,
                    slot: 0,
                    kind: GpuBindingKind::Uniform(16),
                });
            }
            if sampled {
                bindings.push(GpuShaderBinding {
                    stage,
                    slot: 0,
                    kind: GpuBindingKind::SampledTexture(GpuSampledType::FLOAT_2D),
                });
            }
            let pipeline = make_pipeline(
                &mut device,
                &surface,
                &code,
                vec![GpuVertexBufferLayout {
                    slot: 0,
                    stride: 12,
                    step: GpuStepMode::Vertex,
                }],
                vec![GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32, 3, GpuVertexConversion::Float)],
                bindings,
            );
            let vertices = positions(&mut device, vec![0; 36]);
            let mut frame = device.begin_frame().into_result().unwrap();
            let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();

            device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
            let geometry = triangle(&mut device, &vertices);
            let _uniform = uniform.then(|| crate::gpu::testing::bind_uniform(&mut device, &mut view, stage, 0, &[0; 16]).unwrap());
            let _pair = sampled.then(|| {
                let texture = device
                    .create_texture(
                        GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Streamed),
                        neocogi_com_sdk::ComOption::None,
                    )
                    .into_result()
                    .unwrap();
                let sampler = device.create_sampler(GpuSamplerDesc::default()).into_result().unwrap();
                device
                    .bind_texture(view.as_com_mut(), stage, 0, texture.as_com_ref(), Default::default(), sampler.as_com_ref())
                    .into_result()
                    .unwrap();
                (texture, sampler)
            });
            let pending = |device: &mut Fixture| device.recording_usage().unwrap().0;
            assert_eq!(pending(&mut device), baseline);
            if short || fault.is_some() {
                let expected = if short { NC_E_OUT_OF_RANGE } else { NC_E_OUT_OF_MEMORY };
                FAIL_AFTER.set(fault);
                assert_eq!(device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1), ComResult::Err(expected));
                assert!(FAIL_AFTER.take().is_none());
                assert_eq!(device.end_view(view.as_com_mut()), ComResult::Err(expected));
                assert_eq!(device.view_state(frame.as_com_mut()).into_result().unwrap(), RenderViewState::Rejected);
                device.abort_frame(frame.as_com_mut()).into_result().unwrap();
            } else {
                device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1).into_result().unwrap();
                assert_eq!(pending(&mut device), exact);
                device.cancel_view(view.as_com_mut()).into_result().unwrap();
                device.end_frame(frame.as_com_mut()).into_result().unwrap();
            }
            assert_eq!(pending(&mut device), 0);
        }
    }
}

/// Overlapping ranges cannot multiply validation cost. The block retains its
/// original index versions even when the caller releases the entire mesh.
#[test]
fn draw_work_is_independent_of_the_number_of_indices() {
    use crate::gpu::resource::VALIDATED;
    for (short, sets_per_page) in [true, false].into_iter().flat_map(|short| [0, 1].map(|k| (short, k))) {
        let mut device = new_device(ComArc::new(
            neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
        ));
        let surface = device.framebuffer().unwrap();
        let vertices = positions(&mut device, floats(&[0.5; 9]));
        let streams = [Some(GpuVertexStream {
            page: vertices.as_com_ref(),
            offset: 0,
            stride: 12,
            element_count: 3,
        })];
        let ranges = [
            GpuDrawRange { first: 0, count: 3 },
            GpuDrawRange { first: 3, count: 3 },
            GpuDrawRange { first: 1, count: 3 },
        ];
        let desc = if short {
            GpuGeometryDesc {
                primitive: Default::default(),
                streams: &streams,
                indices: Some(GpuIndexDesc {
                    data: GpuIndexData::U16(&[0, 1, 2, 0, 2, 1]),
                    sets_per_page,
                }),
                ranges: &ranges,
            }
        } else {
            GpuGeometryDesc {
                primitive: Default::default(),
                streams: &streams,
                indices: Some(GpuIndexDesc {
                    data: GpuIndexData::U32(&[0, 1, 2, 0, 2, 1]),
                    sets_per_page,
                }),
                ranges: &ranges,
            }
        };
        VALIDATED.set(0);
        let mut geometry = create_geometry(&mut device.encoder(), desc).unwrap();
        assert_eq!(VALIDATED.get(), 6);
        drop(vertices);
        assert_eq!(VALIDATED.get(), 6);
        let patch = |device: &mut Fixture, geometry: &mut ComBox<IGpuGeometryAbi>| {
            if short {
                device.append_indices_u16(geometry.as_com_mut(), NcCopyFromBufferOffset::new(0, &[0, 1, 2, 1, 0, 2]))
            } else {
                device.append_indices_u32(geometry.as_com_mut(), NcCopyFromBufferOffset::new(0, &[0, 1, 2, 1, 0, 2]))
            }
        };
        // Exercise preserving edits before capture and streamed replacement between draws.
        let initial = 6;
        assert_eq!(VALIDATED.get(), initial);
        let pipeline = vertex_pipeline(&mut device, &surface);
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
        device.clear_depth(view.as_com_mut(), 1.0).into_result().unwrap();
        device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        for i in 0..1000 {
            device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), i % 3, 1).into_result().unwrap();
        }
        assert_eq!(VALIDATED.get(), initial);
        if sets_per_page == 0 {
            assert_eq!(patch(&mut device, &mut geometry), ComResult::Err(RENDER_E_PERMISSION));
        } else if sets_per_page > 0 {
            assert_eq!(patch(&mut device, &mut geometry), ComResult::Ok(()));
        }
        device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 1, 1).into_result().unwrap();
        assert_eq!(VALIDATED.get(), if sets_per_page == 0 { 6 } else { 12 });
        drop(geometry);
        device.end_view(view.as_com_mut()).into_result().unwrap();
        let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
        device.end_frame(frame.as_com_mut()).into_result().unwrap();
        let block = device.block_snapshot(owner.as_com_ref()).unwrap();
        assert_eq!(block.commands.len(), 1002);
        let a = block.draw_at(2).unwrap();
        let b = block.draw_at(1001).unwrap();
        assert!(matches!(b.range, DrawRange::Indices { first: 3, count: 3, instances: 1 }));
        assert_eq!(&a.vertex_buffers[0].buffer.bytes.as_slice()[..4], &0.5f32.to_le_bytes());
        let a = &a.index.as_ref().unwrap().buffer;
        let b = &b.index.as_ref().unwrap().buffer;
        assert_eq!(Rc::ptr_eq(a, b), sets_per_page == 0);
        let encode = |indices: [u32; 6]| -> Vec<u8> {
            if short {
                indices.into_iter().flat_map(|i| (i as u16).to_le_bytes()).collect()
            } else {
                indices.into_iter().flat_map(u32::to_le_bytes).collect()
            }
        };
        let original = encode([0, 1, 2, 0, 2, 1]);
        let replaced = encode([0, 1, 2, 1, 0, 2]);
        assert_eq!(a.bytes.as_slice(), original);
        assert_eq!(b.bytes.as_slice(), if sets_per_page == 0 { original } else { replaced });
    }
}

/// Reuse the same sparse pipeline with the second attribute supplied either
/// per vertex or per instance. Reverse declaration order to exercise slot lookup.
fn paired_pipeline(device: &mut Fixture, surface: &ComArc<IRenderSurfaceAbi>, step: GpuStepMode, stride: u32) -> ComBox<IGpuPipelineAbi> {
    paired_layout(device, surface, GpuStepMode::Vertex, step, stride, 0)
}

/// Choose each slot's step independently and slide the second attribute within its record.
fn paired_layout(
    device: &mut Fixture,
    surface: &ComArc<IRenderSurfaceAbi>,
    first_step: GpuStepMode,
    step: GpuStepMode,
    stride: u32,
    offset: u32,
) -> ComBox<IGpuPipelineAbi> {
    const CODE: &str = r#"(module
  (vertex vs ((position vec3 (location 0)) (offset vec2 (location 1))) (returns vec4 (builtin position))
    (return (vec4 (+ (. position xy) offset) (. position z) 1.0)))
  (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))"#;
    make_pipeline(
        device,
        surface,
        CODE,
        vec![
            GpuVertexBufferLayout { slot: 15, stride, step },
            GpuVertexBufferLayout { slot: 0, stride: 12, step: first_step },
        ],
        vec![
            GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32, 3, GpuVertexConversion::Float),
            GpuVertexAttribute::stream(1, 15, offset, GpuVertexFormat::Float32, 2, GpuVertexConversion::Float),
        ],
        Vec::new(),
    )
}

/// Both shader inputs advance per instance. Even the largest portable index
/// must leave their bounds and offsets independent of the geometry's count.
#[test]
fn instance_only_draws_resolve_each_binding_and_skip_empty_commands() {
    use crate::gpu::resource::VALIDATED;
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let mut bytes = vec![0; 60];
    bytes[24] = 7;
    let positions = positions(&mut device, bytes);
    let make = |device: &mut Fixture, offset: usize, value| {
        let mut bytes = vec![0; 24];
        bytes[offset] = value;
        let mut owner = device
            .create_buffer(
                GpuBufferDesc {
                    byte_len: 24,
                    memory: GpuMemory::Upload,
                    usage: GpuBufferUsage::VERTEX,
                },
                neocogi_com_sdk::ComOption::None,
            )
            .into_result()
            .unwrap();
        crate::gpu::testing::upload_page(device, owner.as_com_mut(), &bytes).unwrap()
    };
    let first = make(&mut device, 8, 3);
    let second = make(&mut device, 0, 9);
    let ranges = [GpuDrawRange { first: 0, count: 3 }, GpuDrawRange { first: 3, count: 0 }];
    VALIDATED.set(0);
    let mesh = create_geometry(
        &mut device.encoder(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U32(&[0x00ff_ffff, 1, 2]),
                sets_per_page: 1,
            }),
            ranges: &ranges,
        },
    )
    .unwrap();
    assert_eq!(VALIDATED.get(), 3);
    let pipeline = paired_layout(
        &mut device,
        &surface,
        GpuStepMode::Instance { divisor: 1 },
        GpuStepMode::Instance { divisor: 1 },
        8,
        0,
    );
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
    device.clear_depth(view.as_com_mut(), 1.0).into_result().unwrap();
    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    device
        .bind_instance_buffer(
            view.as_com_mut(),
            0,
            positions.as_com_ref(),
            GpuVertexStreamInfo { offset: 24, stride: 12, element_count: 3 },
        )
        .into_result()
        .unwrap();
    device
        .bind_instance_buffer(
            view.as_com_mut(),
            15,
            first.as_com_ref(),
            GpuVertexStreamInfo { offset: 8, stride: 8, element_count: 2 },
        )
        .into_result()
        .unwrap();

    assert_eq!(VALIDATED.get(), 3);
    device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 1, 8).into_result().unwrap();
    device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 0).into_result().unwrap();
    device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 2).into_result().unwrap();
    device
        .bind_instance_buffer(
            view.as_com_mut(),
            15,
            second.as_com_ref(),
            GpuVertexStreamInfo { offset: 0, stride: 8, element_count: 3 },
        )
        .into_result()
        .unwrap();
    device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 3).into_result().unwrap();
    assert_eq!(VALIDATED.get(), 3);
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    let block = device.block_snapshot(owner.as_com_ref()).unwrap();
    let [a, b] = [1, 2].map(|i| block.draw_at(i).unwrap());
    assert_eq!(block.commands().len(), 3);
    let [a_position, b_position] = [&a, &b].map(|draw| draw.vertex_buffers.iter().find(|stream| stream.slot == 0).unwrap());
    let [a_offset, b_offset] = [&a, &b].map(|draw| draw.vertex_buffers.iter().find(|stream| stream.slot == 15).unwrap());
    assert!(matches!(a.range, DrawRange::Indices { instances: 2, .. }));
    assert!(matches!(b.range, DrawRange::Indices { instances: 3, .. }));
    assert!(Rc::ptr_eq(&a_position.buffer, &b_position.buffer));
    assert!(!Rc::ptr_eq(&a_offset.buffer, &b_offset.buffer));
    for (stream, offset, byte) in [(a_position, 24, 7), (b_position, 24, 7), (a_offset, 8, 3), (b_offset, 0, 9)] {
        assert_eq!(stream.offset, offset);
        assert_eq!(stream.buffer.bytes.as_slice()[offset as usize], byte);
    }

    // An empty draw still checks the pipeline's required instance inputs.
    for (binding, expire, ordinal, instances, error) in [
        (Some(&positions), false, 0, 1, NC_E_INVALID_ARG),
        (Some(&first), false, 0, 3, NC_E_OUT_OF_RANGE),
        (None, false, 1, 8, RENDER_E_STATE),
        (None, false, 0, 0, RENDER_E_STATE),
        (None, true, 1, 8, NC_E_DROPPED),
        (None, true, 0, 0, NC_E_DROPPED),
    ] {
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
        device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        device
            .bind_instance_buffer(
                view.as_com_mut(),
                0,
                positions.as_com_ref(),
                GpuVertexStreamInfo { offset: 24, stride: 12, element_count: 3 },
            )
            .into_result()
            .unwrap();
        if let Some(buffer) = binding {
            device
                .bind_instance_buffer(
                    view.as_com_mut(),
                    15,
                    buffer.as_com_ref(),
                    GpuVertexStreamInfo {
                        offset: 8,
                        stride: if error == NC_E_INVALID_ARG { 12 } else { 8 },
                        element_count: 2,
                    },
                )
                .into_result()
                .unwrap();
        } else if expire {
            let expired = make(&mut device, 0, 5);
            device
                .bind_instance_buffer(
                    view.as_com_mut(),
                    15,
                    expired.as_com_ref(),
                    GpuVertexStreamInfo { offset: 8, stride: 8, element_count: 2 },
                )
                .into_result()
                .unwrap();
            drop(expired);
        }
        assert_eq!(
            device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), ordinal, instances),
            ComResult::Err(error)
        );
        device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    }
    assert_eq!(VALIDATED.get(), 3);
}

/// A geometry reference preserves storage without reviving a view's weak binding.
/// The same physical buffer can provide both streams or belong to two meshes.
#[test]
fn shared_vertex_storage_outlives_only_the_public_bindings_that_own_it() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let mut bytes = vec![0; 48];
    bytes[12..16].copy_from_slice(&0.5f32.to_le_bytes());
    let v = positions(&mut device, bytes);
    let a = triangle(&mut device, &v);
    let mut streams = [None; 16];
    streams[0] = Some(GpuVertexStream {
        page: v.as_com_ref(),
        offset: 0,
        stride: 12,
        element_count: 4,
    });
    streams[15] = Some(GpuVertexStream {
        page: v.as_com_ref(),
        offset: 12,
        stride: 12,
        element_count: 3,
    });
    let b = create_geometry(
        &mut device.encoder(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &streams,
            indices: None,
            ranges: &[GpuDrawRange { first: 0, count: 3 }],
        },
    )
    .unwrap();
    let ordinary = vertex_pipeline(&mut device, &surface);
    let instances = paired_pipeline(&mut device, &surface, GpuStepMode::Instance { divisor: 1 }, 12);
    let vertices = paired_pipeline(&mut device, &surface, GpuStepMode::Vertex, 12);
    let shifted = paired_layout(&mut device, &surface, GpuStepMode::Vertex, GpuStepMode::Vertex, 12, 4);
    let mismatch = paired_pipeline(&mut device, &surface, GpuStepMode::Vertex, 8);

    // Slot 15 belongs to the view for this pipeline. A valid instance binding
    // cannot make a second vertex stream at the same slot legal.
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
    device
        .bind_instance_buffer(
            view.as_com_mut(),
            15,
            v.as_com_ref(),
            GpuVertexStreamInfo { offset: 12, stride: 12, element_count: 3 },
        )
        .into_result()
        .unwrap();
    device.bind_pipeline(view.as_com_mut(), instances.as_com_ref()).into_result().unwrap();
    device.draw_geometry(view.as_com_mut(), a.as_com_ref(), 0, 3).into_result().unwrap();
    assert_eq!(device.draw_geometry(view.as_com_mut(), b.as_com_ref(), 0, 3), ComResult::Err(NC_E_INVALID_ARG));
    assert_eq!(device.cancel_view(view.as_com_mut()), ComResult::Err(NC_E_INVALID_ARG));
    device.abort_frame(frame.as_com_mut()).into_result().unwrap();

    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
    device.bind_pipeline(view.as_com_mut(), instances.as_com_ref()).into_result().unwrap();
    device
        .bind_instance_buffer(
            view.as_com_mut(),
            15,
            v.as_com_ref(),
            GpuVertexStreamInfo { offset: 12, stride: 12, element_count: 3 },
        )
        .into_result()
        .unwrap();
    device.draw_geometry(view.as_com_mut(), a.as_com_ref(), 0, 3).into_result().unwrap();
    let expired = v.as_com_ref().as_raw().object as usize;
    drop(v);
    let replacement = positions(&mut device, floats(&[1.0; 12]));
    device.reuse_page_address(expired, replacement.as_com_ref());
    // A vertex-stepped slot must ignore a stale instance at the same slot.
    device.bind_pipeline(view.as_com_mut(), vertices.as_com_ref()).into_result().unwrap();
    device.draw_geometry(view.as_com_mut(), b.as_com_ref(), 0, 1).into_result().unwrap();
    device.bind_pipeline(view.as_com_mut(), ordinary.as_com_ref()).into_result().unwrap();
    device.draw_geometry(view.as_com_mut(), a.as_com_ref(), 0, 1).into_result().unwrap();
    device.bind_pipeline(view.as_com_mut(), instances.as_com_ref()).into_result().unwrap();
    assert_eq!(device.draw_geometry(view.as_com_mut(), a.as_com_ref(), 0, 1), ComResult::Err(NC_E_DROPPED));
    drop(replacement);
    device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    for (pipeline, mesh, error) in [
        (&ordinary, &b, NC_E_INVALID_ARG),
        (&vertices, &a, RENDER_E_STATE),
        (&mismatch, &b, NC_E_INVALID_ARG),
    ] {
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
        device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        assert_eq!(device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 0), ComResult::Err(error));
        device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    }
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
    device.clear_depth(view.as_com_mut(), 1.0).into_result().unwrap();
    for (pipeline, mesh) in [(&ordinary, &a), (&vertices, &b), (&shifted, &b)] {
        device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1).into_result().unwrap();
    }
    drop((a, b));
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    let block = device.block_snapshot(owner.as_com_ref()).unwrap();
    let draw = block.draw_at(2).unwrap();
    assert_eq!(draw.vertex_buffers.len(), 2);
    let second = draw.vertex_buffers.iter().find(|binding| binding.slot == 15).unwrap();
    let changed = block.draw_at(3).unwrap();
    let shifted = changed.vertex_buffers.iter().find(|binding| binding.slot == 15).unwrap();
    assert_eq!(draw.pipeline.attributes()[1].offset, 0);
    assert_eq!(changed.pipeline.attributes()[1].offset, 4);
    assert_eq!(shifted.offset, second.offset);
    assert!(Rc::ptr_eq(&shifted.buffer, &second.buffer));
    assert_eq!(second.offset, 12);
    assert_eq!(&second.buffer.bytes.as_slice()[12..16], &0.5f32.to_le_bytes());
}

/// Invalid ordinals consume one attempt without trusting a count. A valid
/// range consumes its full work even if clipping, cancellation or validation
/// later prevents a command from reaching the backend.
#[test]
fn each_geometry_attempt_is_charged_once_before_capture() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let mut foreign = Fixture::new(device.core()).unwrap();
    let pipeline = vertex_pipeline(&mut device, &surface);
    let v = positions(&mut device, floats(&[0.0; 9]));
    let good = triangle(&mut device, &v);
    let mismatch = create_geometry(
        &mut device.encoder(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: None,
            ranges: &[GpuDrawRange { first: 0, count: 3 }],
        },
    )
    .unwrap();
    let other = create_geometry(
        &mut foreign.encoder(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: None,
            ranges: &[GpuDrawRange { first: 0, count: 3 }],
        },
    )
    .unwrap();
    for (mesh, ordinal, instances, result, work) in [
        (&good, 1, 1, ComResult::Err(NC_E_OUT_OF_RANGE), 0),
        (&other, 0, 2, ComResult::Err(RENDER_E_OWNER), 0),
        (&mismatch, 0, 2, ComResult::Err(RENDER_E_STATE), 6),
        (&good, 0, 0, ComResult::Ok(()), 3),
        (&good, 0, 4, ComResult::Ok(()), 12),
    ] {
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
        device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        device
            .push_clip(view.as_com_mut(), Rect { x: 512, y: 512, width: 1, height: 1 })
            .into_result()
            .unwrap();
        assert_eq!(device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), ordinal, instances), result);
        assert_eq!(device.cancel_view(view.as_com_mut()), result);
        assert_eq!(device.render_state().audit_attempts(), (1, work));
        device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    }
}

impl<B: NativeResources> RenderState<B> {
    /// Read cumulative debits even after a rejected command.
    pub(crate) fn audit_attempts(&self) -> (u32, u64) {
        let Recording::Recording { work, .. } = &self.recording else {
            panic!("expected an open frame")
        };
        (work.draws, work.elements)
    }
}

/// A bound stream cannot read beyond the initialized prefix.
#[test]
fn instance_extent_uses_initialized_bytes_not_capacity() {
    let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let surface = device.framebuffer().unwrap();
    for (usage, error) in [(GpuBufferUsage::UNIFORM, RENDER_E_PERMISSION), (GpuBufferUsage::VERTEX, NC_E_OUT_OF_RANGE)] {
        let mut buffer = device
            .create_buffer(
                GpuBufferDesc {
                    byte_len: 64,
                    usage,
                    memory: GpuMemory::Upload,
                },
                neocogi_com_sdk::ComOption::None,
            )
            .into_result()
            .unwrap();
        let page = crate::gpu::testing::upload_page(&mut device, buffer.as_com_mut(), &[0; 15]).unwrap();
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
        assert_eq!(
            device
                .bind_instance_buffer(
                    view.as_com_mut(),
                    1,
                    page.as_com_ref(),
                    GpuVertexStreamInfo { offset: 0, stride: 8, element_count: 2 }
                )
                .into_result(),
            Err(error)
        );
        device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    }
}

/// Ten thousand draws reuse one compiled strip. Its command keeps its old
/// count even when a later edit joins the segments of the same geometry.
#[test]
fn strip_admission_charges_input_and_never_rechecks_indices() {
    let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let surface = device.framebuffer().unwrap();
    let primitive = GpuPrimitiveState {
        topology: GpuPrimitiveTopology::TriangleStrip,
        restart: true,
    };
    let pipeline = primitive_pipeline(&mut device, &surface, PROCEDURAL, vec![], vec![], vec![], primitive);
    VALIDATED.set(0);
    let mut mesh = create_geometry(
        &mut device.encoder(),
        GpuGeometryDesc {
            streams: &[],
            primitive,
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U8(&[0, 1, 2, 3, 255, 4, 5, 6]),
                sets_per_page: 1,
            }),
            ranges: &[GpuDrawRange { first: 0, count: 8 }],
        },
    )
    .unwrap();
    assert_eq!(VALIDATED.get(), 8);
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
    device.clear_depth(view.as_com_mut(), 1.0).into_result().unwrap();
    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    for _ in 0..10000 {
        device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1).into_result().unwrap();
    }
    assert_eq!(VALIDATED.get(), 8);
    device
        .append_indices_u8(mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, &[0, 1, 2, 3, 2, 4, 5, 6]))
        .into_result()
        .unwrap();
    device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1).into_result().unwrap();
    assert_eq!(VALIDATED.get(), 16);
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    drop(mesh);
    let block = device.block_snapshot(owner.as_com_ref()).unwrap();
    let a = block.draw_at(1).unwrap();
    let b = block.draw_at(block.commands.len() - 1).unwrap();
    assert!(matches!(a.range, DrawRange::Indices { count: 9, .. }));
    assert!(matches!(b.range, DrawRange::Indices { count: 18, .. }));
    assert_ne!(a.index.as_ref().unwrap().buffer.key, b.index.as_ref().unwrap().buffer.key);
}

/// Reuse the ramp by complete input range. Changing first must also change
/// the generated vertex IDs. Direct draws reject a restart-enabled pipeline.
#[test]
fn procedural_fans_preserve_first_and_reject_mismatched_assembly() {
    let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let surface = device.framebuffer().unwrap();
    let primitive = GpuPrimitiveState {
        topology: GpuPrimitiveTopology::TriangleFan,
        restart: false,
    };
    let pipeline = primitive_pipeline(&mut device, &surface, PROCEDURAL, vec![], vec![], vec![], primitive);
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let (_, counts) = crate::gpu::testing::derived::measure(|| {
        for first in [7, 7, 9] {
            device.draw(view.as_com_mut(), 4, 2, first).into_result().unwrap();
        }
    });
    assert_eq!((counts.ramps, counts.ramp_hits), (2, 1));
    assert_eq!((counts.assembled_ranges, counts.assembled_bytes), (2, 2 * 6 * 4));
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    let block = device.block_snapshot(owner.as_com_ref()).unwrap();
    let captures: Vec<_> = block
        .commands
        .iter()
        .filter_map(|cmd| {
            if let Command::Draw(d) = cmd {
                assert!(matches!(d.range, DrawRange::Indices { count: 6, instances: 2, .. }));
                Some(&d.index.as_ref().unwrap().buffer)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(captures.len(), 3);
    assert!(Rc::ptr_eq(captures[0], captures[1]));
    assert!(!Rc::ptr_eq(captures[0], captures[2]));
    assert_eq!(
        captures[2]
            .bytes
            .as_slice()
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_le_bytes)
            .collect::<Vec<_>>(),
        [9, 10, 11, 9, 11, 12]
    );
    let mesh = create_geometry(
        &mut device.encoder(),
        GpuGeometryDesc {
            streams: &[],
            primitive,
            indices: None,
            ranges: &[GpuDrawRange { first: 7, count: 4 }],
        },
    )
    .unwrap();
    for (state, error) in [
        (GpuPrimitiveState { restart: true, ..primitive }, RENDER_E_STATE),
        (GpuPrimitiveState::default(), NC_E_INVALID_ARG),
    ] {
        let other = primitive_pipeline(&mut device, &surface, PROCEDURAL, vec![], vec![], vec![], state);
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
        device.bind_pipeline(view.as_com_mut(), other.as_com_ref()).into_result().unwrap();
        let result = if state.restart {
            device.draw(view.as_com_mut(), 4, 1, 0)
        } else {
            device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1)
        };
        assert_eq!(result, ComResult::Err(error));
        device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    }
}

/// Native list assembly and CPU expansion must reject the same instance
/// overrun, including when no primitive survives the segment boundary.
#[test]
fn all_marker_and_incomplete_ranges_still_require_instance_capacity() {
    let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let surface = device.framebuffer().unwrap();
    let v = positions(&mut device, floats(&[1.0; 3]));
    let primitive = GpuPrimitiveState {
        topology: GpuPrimitiveTopology::TriangleStrip,
        restart: true,
    };
    let code = r#"(module
      (vertex vs ((position vec3 (location 0))) (returns vec4 (builtin position))
        (return (vec4 position 1.0)))
      (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))"#;
    let pipeline = primitive_pipeline(
        &mut device,
        &surface,
        code,
        vec![GpuVertexBufferLayout {
            slot: 0,
            stride: 12,
            step: GpuStepMode::Instance { divisor: 1 },
        }],
        vec![GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32, 3, GpuVertexConversion::Float)],
        vec![],
        primitive,
    );
    let mesh = create_geometry(
        &mut device.encoder(),
        GpuGeometryDesc {
            primitive,
            streams: &[],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U8(&[0, 1, 255, 255, 255]),
                sets_per_page: 0,
            }),
            ranges: &[
                GpuDrawRange { first: 0, count: 2 },
                GpuDrawRange { first: 2, count: 3 },
                GpuDrawRange { first: 5, count: 0 },
            ],
        },
    )
    .unwrap();
    for ordinal in [0, 1] {
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
        device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        device
            .bind_instance_buffer(
                view.as_com_mut(),
                0,
                v.as_com_ref(),
                GpuVertexStreamInfo { offset: 0, stride: 12, element_count: 1 },
            )
            .into_result()
            .unwrap();
        device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 2, 2).into_result().unwrap();
        assert_eq!(
            device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), ordinal, 2),
            ComResult::Err(NC_E_OUT_OF_RANGE)
        );
        device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    }
}

/// Exercise prefix growth, byte offsets, aliased slots and a same-address
/// dynamic edit. A previous draw must retain its exact converted records.
#[test]
fn converted_instance_streams_cache_only_matching_revisions_and_spans() {
    use crate::gpu::vertex::DIRECT_INSTANCE;
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let code = r#"(module
        (vertex vs ((position vec3 (location 0)) (d vec2 (location 1))) (returns vec4 (builtin position))
          (return (vec4 (+ (. position xy) d) (. position z) 1.0)))
        (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))"#;
    let pipeline = make_pipeline(
        &mut device,
        &surface,
        code,
        vec![
            GpuVertexBufferLayout {
                slot: 0,
                stride: 12,
                step: GpuStepMode::Vertex,
            },
            GpuVertexBufferLayout {
                slot: 1,
                stride: 3,
                step: GpuStepMode::Instance { divisor: 2 },
            },
        ],
        vec![
            GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32, 3, GpuVertexConversion::Float),
            GpuVertexAttribute::stream(1, 1, 0, GpuVertexFormat::Uint8, 3, GpuVertexConversion::Float),
        ],
        vec![],
    );
    let mut data = device
        .create_buffer(
            GpuBufferDesc {
                usage: GpuBufferUsage::VERTEX,
                byte_len: 38,
                memory: GpuMemory::Upload,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let mut input = [0; 38];
    input[1..13].copy_from_slice(&[1, 2, 255, 3, 4, 255, 5, 6, 255, 7, 8, 255]);
    let mut original = crate::gpu::testing::upload_page(&mut device, data.as_com_mut(), &input).unwrap();
    let mut mesh = create_geometry(
        &mut device.encoder(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[Some(GpuVertexStream {
                page: original.as_com_ref(),
                offset: 1,
                stride: 12,
                element_count: 3,
            })],
            indices: None,
            ranges: &[GpuDrawRange { first: 0, count: 3 }],
        },
    )
    .unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let account = device.account().unwrap();
    let span = GpuVertexStreamInfo { offset: 1, stride: 3, element_count: 3 };
    device
        .bind_instance_buffer(view.as_com_mut(), 1, original.as_com_ref(), span)
        .into_result()
        .unwrap();
    let before = account.live_bytes();
    device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 0).into_result().unwrap();
    assert_eq!(account.live_bytes(), before);
    let (_, growth) = crate::gpu::testing::derived::measure(|| {
        for n in [1, 5, 4] {
            device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, n).into_result().unwrap();
        }
    });
    assert_eq!((growth.conversions, growth.conversion_hits), (3, 3));
    assert_eq!(growth.converted_bytes, 36 + if DIRECT_INSTANCE { 24 } else { 40 });
    assert_eq!(growth.conversion_prefix_bytes, 8);
    assert_eq!(account.live_bytes() - before, 36 + 8 + if DIRECT_INSTANCE { 24 } else { 40 });
    device
        .bind_instance_buffer(view.as_com_mut(), 1, original.as_com_ref(), GpuVertexStreamInfo { offset: 4, ..span })
        .into_result()
        .unwrap();
    device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 5).into_result().unwrap();
    let charged = account.live_bytes();
    input[4] = 9;
    let revised = crate::gpu::testing::upload_page(&mut device, data.as_com_mut(), &input).unwrap();
    device
        .set_geometry_stream(
            mesh.as_com_mut(),
            0,
            revised.as_com_ref(),
            GpuVertexStreamInfo { offset: 1, stride: 12, element_count: 3 },
        )
        .into_result()
        .unwrap();
    device
        .bind_instance_buffer(view.as_com_mut(), 1, revised.as_com_ref(), GpuVertexStreamInfo { offset: 4, ..span })
        .into_result()
        .unwrap();
    assert_eq!(account.live_bytes(), charged);
    device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 5).into_result().unwrap();
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    let block = device.block_snapshot(owner.as_com_ref()).unwrap();
    // Every stream in the first draws was converted. Its source must
    // nonetheless be sealed, and stay pinned through replay.
    assert_eq!(
        device
            .append_buffer(original.as_com_mut(), NcCopyFromBufferOffset::new(0, &[0]))
            .into_result()
            .err(),
        Some(RENDER_E_STATE)
    );
    let draws: Vec<_> = block.draws().collect();
    assert_eq!(draws.len(), 5);
    let stream = |i: usize, slot: usize| &draws[i].vertex_buffers[slot].buffer;
    assert!(Rc::ptr_eq(stream(1, 1), stream(2, 1)));
    assert!(Rc::ptr_eq(stream(0, 0), stream(3, 0)));
    assert_eq!(stream(0, 0).bytes.as_slice()[3], 3);
    assert_eq!(stream(4, 0).bytes.as_slice()[3], 9);
    for (i, head) in [(0, 1.), (1, 1.), (2, 1.), (3, 3.), (4, 9.)] {
        assert_eq!(&stream(i, 1).bytes.as_slice()[..8], &floats(&[head, if i < 3 { 2. } else { 4. }]));
    }
    let expected = if DIRECT_INSTANCE {
        floats(&[1., 2., 3., 4., 5., 6.])
    } else {
        floats(&[1., 2., 1., 2., 3., 4., 3., 4., 5., 6.])
    };
    assert_eq!(stream(1, 1).bytes.as_slice(), expected);

    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    device
        .bind_instance_buffer(view.as_com_mut(), 1, original.as_com_ref(), span)
        .into_result()
        .unwrap();
    assert_eq!(
        device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 7).into_result(),
        Err(NC_E_OUT_OF_RANGE)
    );
    device.abort_frame(frame.as_com_mut()).into_result().unwrap();
}

/// A page or geometry may outlive its parent and recreate a conversion
/// after collection. Retain the pipeline across more than one full cache.
#[test]
fn converted_pages_and_orphaned_geometry_release_each_exact_revision() {
    let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let surface = device.framebuffer().unwrap();
    let pipeline = paired_pipeline(&mut device, &surface, GpuStepMode::Instance { divisor: 1 }, 8);
    let account = device.account().unwrap();
    let initial = (account.live_bytes(), account.linear_bytes());
    let span = GpuVertexStreamInfo { offset: 1, stride: 12, element_count: 3 };
    for i in 0..65 {
        let page = positions(&mut device, vec![i; 37]);
        let mut mesh = create_geometry(
            &mut device.encoder(),
            GpuGeometryDesc {
                primitive: Default::default(),
                streams: &[Some(GpuVertexStream {
                    page: page.as_com_ref(),
                    offset: span.offset,
                    stride: span.stride,
                    element_count: span.element_count,
                })],
                indices: None,
                ranges: &[GpuDrawRange { first: 0, count: 3 }],
            },
        )
        .unwrap();
        drop(page);
        let geometry_bytes = device.live_bytes().unwrap();
        let (instance, parent) = if i % 3 == 0 {
            // The historical page can die while the owner still retains
            // its physical slot. Convert it only after switching revisions.
            let desc = GpuBufferDesc {
                byte_len: 12,
                memory: GpuMemory::Device,
                usage: GpuBufferUsage::VERTEX | GpuBufferUsage::COPY_DST,
            };
            let mut owner = device.create_buffer(desc, neocogi_com_sdk::ComOption::None).into_result().unwrap();
            let old = device.current_buffer_page(owner.as_com_ref()).into_result().unwrap();
            let src = GpuBufferDesc {
                memory: GpuMemory::Upload,
                usage: GpuBufferUsage::COPY_SRC,
                ..desc
            };
            let mut upload = device.create_buffer(src, neocogi_com_sdk::ComOption::None).into_result().unwrap();
            let page = crate::gpu::testing::upload_page(&mut device, upload.as_com_mut(), &[i; 12]).unwrap();
            let copy = GpuBufferCopy {
                src_offset: 0,
                dst_offset: 0,
                byte_len: 12,
            };
            let work = device
                .transfer()
                .copy_buffer_result(page.as_com_ref(), owner.as_com_mut(), copy)
                .into_result()
                .unwrap();
            let mut queue = device.completion();
            let _ = queue.poll(work.as_com_ref()).into_result().unwrap();
            assert_eq!(queue.poll(work.as_com_ref()).into_result(), Ok(GpuCompletion::Complete));
            (old, Some(owner))
        } else {
            (positions(&mut device, vec![i; 9]), None)
        };
        // Collect all dropped owners before conversion.
        let before = device.live_bytes().unwrap();
        let retained = if parent.is_some() { before - geometry_bytes } else { 0 };
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
        device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        device
            .bind_instance_buffer(
                view.as_com_mut(),
                15,
                instance.as_com_ref(),
                GpuVertexStreamInfo { offset: 1, stride: 8, element_count: 1 },
            )
            .into_result()
            .unwrap();
        device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1).into_result().unwrap();
        device.end_view(view.as_com_mut()).into_result().unwrap();
        let block = device.take_block(frame.as_com_mut()).into_result().unwrap();
        device.end_frame(frame.as_com_mut()).into_result().unwrap();
        assert_eq!(account.live_bytes(), before + 44);
        if i % 2 == 0 {
            drop(block);
            let next = positions(&mut device, vec![i; 37]);
            device.set_geometry_stream(mesh.as_com_mut(), 0, next.as_com_ref(), span).into_result().unwrap();
            assert_eq!(device.live_bytes().unwrap(), before + 8);
            drop((mesh, instance, next));
        } else {
            drop((mesh, instance));
            // Evict both cache entries, but a sealed draw still owns its copies.
            assert!(device.live_bytes().unwrap() >= initial.0 + 44);
            drop(block);
        }
        // The next ordinary resource admission itself must reclaim dead owners.
        let probe = positions(&mut device, vec![0; 8]);
        assert_eq!(account.live_bytes(), initial.0 + retained + 8);
        drop((parent, probe));
        assert_eq!(device.live_bytes().unwrap(), initial.0);
        assert_eq!(account.linear_bytes(), initial.1);
    }
}

/// Keep the pipeline and mesh live. Retiring a converted draw must leave
/// room for unrelated bytes immediately after each successful source edit.
#[test]
fn failed_conversion_and_replaced_revisions_release_the_cache_budget() {
    {
        let mut device = Fixture::with_budget(
            crate::gpu::testing::Core::new(),
            RenderBudget {
                live_bytes: 65536,
                transfer_bytes: 1,
                feedback_bytes: 0,
                ..Default::default()
            },
        )
        .unwrap();
        let surface = device.framebuffer().unwrap();
        let pipeline = paired_pipeline(&mut device, &surface, GpuStepMode::Instance { divisor: 1 }, 8);
        let usage = GpuBufferUsage::VERTEX;
        let mut buffer = device
            .create_buffer(
                GpuBufferDesc {
                    byte_len: 37,
                    usage,
                    memory: GpuMemory::Upload,
                },
                neocogi_com_sdk::ComOption::None,
            )
            .into_result()
            .unwrap();
        let page = crate::gpu::testing::upload_page(&mut device, buffer.as_com_mut(), &[0; 37]).unwrap();
        let mesh = create_geometry(
            &mut device.encoder(),
            GpuGeometryDesc {
                primitive: Default::default(),
                streams: &[Some(GpuVertexStream {
                    page: page.as_com_ref(),
                    offset: 1,
                    stride: 12,
                    element_count: 3,
                })],
                indices: None,
                ranges: &[GpuDrawRange { first: 0, count: 3 }],
            },
        )
        .unwrap();
        let account = device.account().unwrap();
        let baseline = account.live_bytes();
        let draw = |device: &mut Fixture, buffer: &ComBox<IGpuBufferPageAbi>, expected: Result<(), NcStatus>| {
            let mut frame = device.begin_frame().into_result().unwrap();
            let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
            device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
            device
                .bind_instance_buffer(
                    view.as_com_mut(),
                    15,
                    buffer.as_com_ref(),
                    GpuVertexStreamInfo { offset: 1, stride: 8, element_count: 1 },
                )
                .into_result()
                .unwrap();
            assert_eq!(device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1).into_result(), expected);
            device.abort_frame(frame.as_com_mut()).into_result().unwrap();
        };
        // Slot 15 fits exactly, slot 0 then fails. No partial cache is admitted.
        let limit = account.bytes(account.remaining_bytes() as usize - 8).unwrap();
        draw(&mut device, &page, Err(NC_E_OUT_OF_RANGE));
        assert_eq!(account.remaining_bytes(), 8);
        drop(positions(&mut device, vec![0; 8]));
        drop(limit);
        assert_eq!(device.live_bytes().unwrap(), baseline);

        for _ in 0..9 {
            draw(&mut device, &page, Ok(()));
            assert_eq!(account.live_bytes(), baseline + 44);
        }
        drop((mesh, page, buffer));
        assert!(device.live_bytes().unwrap() < baseline);
    }
}

/// A failed command rejects the current view. Use a fresh frame per
/// rejection so every boundary reaches its own class and stage check.
#[test]
fn first_missing_binding_in_each_stage_is_rejected() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let limits = device.capabilities().into_result().unwrap().limits().into_result().unwrap();
    let texture = device
        .create_texture(
            GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Dynamic),
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let sampler = device.create_sampler(GpuSamplerDesc::default()).into_result().unwrap();
    for stage in [GpuShaderStage::Vertex, GpuShaderStage::Fragment] {
        for sampled in [true, false] {
            let mut frame = device.begin_frame().into_result().unwrap();
            let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
            let status = if sampled {
                let last = limits.textures_per_stage - 1;
                device
                    .bind_texture(view.as_com_mut(), stage, last, texture.as_com_ref(), Default::default(), sampler.as_com_ref())
                    .into_result()
                    .unwrap();
                device.bind_texture(
                    view.as_com_mut(),
                    stage,
                    last + 1,
                    texture.as_com_ref(),
                    Default::default(),
                    sampler.as_com_ref(),
                )
            } else {
                let last = limits.uniform_blocks_per_stage - 1;
                let buffer = crate::gpu::testing::bind_uniform(&mut device, &mut view, stage, last, &[0; 16]).unwrap();
                device.bind_uniform_buffer(
                    view.as_com_mut(),
                    stage,
                    last + 1,
                    buffer.as_com_ref(),
                    GpuBufferRange { offset: 0, byte_len: 16 },
                )
            };
            assert_eq!(status.into_result(), Err(NC_E_INVALID_ARG));
        }
    }
}

/// Exercise all six minification choices, the two magnification
/// filters, open enum tags and exceptional bounds through generated COM.
#[test]
fn sampler_state_validation_precedes_registration() {
    use neocogi_com_sdk::ComOption;
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));

    let default = GpuSamplerDesc::default();
    let mut create = |desc| device.create_sampler(desc).into_result().map(drop);
    for min_filter in [GpuFilter::Nearest, GpuFilter::Linear] {
        for mag_filter in [GpuFilter::Nearest, GpuFilter::Linear] {
            for mipmap_filter in [GpuMipmapFilter::None, GpuMipmapFilter::Nearest, GpuMipmapFilter::Linear] {
                let d = GpuSamplerDesc {
                    min_filter,
                    mag_filter,
                    mipmap_filter,
                    ..default
                };
                assert_eq!(create(d), Ok(()));
                for address_w in [GpuAddressMode::Clamp, GpuAddressMode::Repeat, GpuAddressMode::Mirror] {
                    assert_eq!(
                        create(GpuSamplerDesc {
                            address_w,
                            min_lod: -1.,
                            max_lod: -1.,
                            ..d
                        }),
                        Ok(())
                    );
                }
            }
        }
    }
    for op in 0..=GpuCompare::Always.0 {
        assert_eq!(
            create(GpuSamplerDesc {
                compare: ComOption::Some(GpuCompare(op)),
                ..default
            }),
            Ok(())
        );
    }
    for malformed in [
        GpuSamplerDesc { min_filter: GpuFilter(2), ..default },
        GpuSamplerDesc { mag_filter: GpuFilter(2), ..default },
        GpuSamplerDesc { address_u: GpuAddressMode(3), ..default },
        GpuSamplerDesc { address_v: GpuAddressMode(3), ..default },
        GpuSamplerDesc { address_w: GpuAddressMode(3), ..default },
        GpuSamplerDesc {
            mipmap_filter: GpuMipmapFilter(3),
            ..default
        },
        GpuSamplerDesc {
            compare: ComOption::Some(GpuCompare(8)),
            ..default
        },
    ] {
        assert_eq!(create(malformed), Err(neocogi_com_sdk::NC_E_INVALID_TAG));
    }
    assert_eq!(create(GpuSamplerDesc { min_lod: 1., max_lod: 0., ..default }), Err(NC_E_INVALID_ARG));
    for n in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(create(GpuSamplerDesc { min_lod: n, ..default }), Err(NC_E_INVALID_ARG));
        assert_eq!(create(GpuSamplerDesc { max_lod: n, ..default }), Err(NC_E_INVALID_ARG));
    }
    assert_eq!(create(default), Ok(()));
}

/// Valid sampler state can still conflict with the bound color format.
/// The COM call rejects the view immediately, even if no draw follows.
#[test]
fn color_texture_rejects_incompatible_sampler() {
    let default = GpuSamplerDesc::default();
    rejects_sampler(
        GpuTextureFormat::Rgba8Unorm,
        GpuSamplerDesc {
            compare: neocogi_com_sdk::ComOption::Some(GpuCompare::Less),
            ..default
        },
    );
    #[cfg(target_endian = "little")]
    for format in [GpuTextureFormat::R32Float, GpuTextureFormat::Rg32Float, GpuTextureFormat::Rgba32Float] {
        for state in [
            GpuSamplerDesc { min_filter: GpuFilter::Linear, ..default },
            GpuSamplerDesc { mag_filter: GpuFilter::Linear, ..default },
            GpuSamplerDesc {
                mipmap_filter: GpuMipmapFilter::Linear,
                ..default
            },
        ] {
            rejects_sampler(format, state);
        }
    }
}

/// Give each invalid pair a fresh view and check its terminal state.
fn rejects_sampler(format: GpuTextureFormat, state: GpuSamplerDesc) {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let texture = device
        .create_texture(
            GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, format, GpuTextureUpdate::Dynamic),
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
    let sampler = device.create_sampler(state).into_result().unwrap();
    assert_eq!(
        device
            .bind_texture(
                view.as_com_mut(),
                GpuShaderStage::Fragment,
                0,
                texture.as_com_ref(),
                Default::default(),
                sampler.as_com_ref()
            )
            .into_result(),
        Err(NC_E_INVALID_ARG)
    );

    assert_eq!(device.view_state(frame.as_com_mut()).into_result(), Ok(RenderViewState::Rejected));
    device.abort_frame(frame.as_com_mut()).into_result().unwrap();
}

/// Invalid selections fail on the COM call even if no draw follows.
/// A rejected view cannot be reused for a subsequent boundary check.
#[test]
fn texture_view_validation_at_bind() {
    use neocogi_com_sdk::{NC_E_INVALID_TAG, NC_E_OUT_OF_RANGE};
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let desc = GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Dynamic);
    let texture = device.create_texture(desc, neocogi_com_sdk::ComOption::None).into_result().unwrap();
    let sampler = device.create_sampler(GpuSamplerDesc::default()).into_result().unwrap();
    let default = desc.view();
    assert_eq!(default.validate(desc), Ok(()));
    for (selection, error) in [
        (GpuTextureView { mip_count: 0, ..default }, NC_E_INVALID_ARG),
        (GpuTextureView { mip_count: u32::MAX, ..default }, NC_E_OUT_OF_RANGE),
        (GpuTextureView::level(1), NC_E_OUT_OF_RANGE),
        (GpuTextureView::level(u32::MAX), NC_E_OUT_OF_RANGE),
        (GpuTextureView { swizzle: [GpuSwizzle(6); 4], ..default }, NC_E_INVALID_TAG),
    ] {
        if error != RENDER_E_UNSUPPORTED {
            assert_eq!(selection.validate(desc), Err(error));
        }
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
        let result = device.bind_texture(
            view.as_com_mut(),
            GpuShaderStage::Fragment,
            0,
            texture.as_com_ref(),
            selection,
            sampler.as_com_ref(),
        );
        assert_eq!(result.into_result(), Err(error));
        // Generated ABI enum checks run before dispatch. Only a command
        // that reaches the recorder can change the state of this view.
        let expected = if error == NC_E_INVALID_TAG {
            RenderViewState::Recording
        } else {
            RenderViewState::Rejected
        };
        assert_eq!(device.view_state(frame.as_com_mut()).into_result(), Ok(expected), "{selection:?}");
        device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    }
}

/// No intervening resource call should be needed to collect a dropped
/// registration before a selected backing can reserve its bytes.
#[test]
fn mip_selection_reclaims_dropped_registrations_on_draw() {
    check_selection_charge(GpuTextureFormat::Rgba8Unorm, 4);
    check_selection_charge(GpuTextureFormat::Rgb8Unorm, 7);
}

/// Test one direct or expanded view with exactly one texel.
fn check_selection_charge(format: GpuTextureFormat, reservation: u64) {
    let limits = RenderBudget {
        live_bytes: 1 << 20,
        transfer_bytes: 0,
        feedback_bytes: 0,
        ..Default::default()
    };
    let mut device = Fixture::with_budget(crate::gpu::testing::Core::new(), limits).unwrap();
    let surface = device.framebuffer().unwrap();
    let stage = GpuShaderStage::Fragment;
    let pipeline = make_pipeline(
        &mut device,
        &surface,
        "(module (texture image fragment 0)
         (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position)) (return (vec4 (f32 i) 0.0 0.5 1.0)))
         (fragment fs () (returns vec4 (location 0)) (return (sample image (vec2 0.5)))))",
        vec![],
        vec![],
        vec![GpuShaderBinding {
            stage,
            slot: 0,
            kind: GpuBindingKind::SampledTexture(GpuSampledType::FLOAT_2D),
        }],
    );
    let desc = GpuTextureDesc {
        mip_count: 2,
        ..GpuTextureDesc::sampled_2d(Size { width: 2, height: 2 }, format, GpuTextureUpdate::Dynamic)
    };
    let texture = device.create_texture(desc, neocogi_com_sdk::ComOption::None).into_result().unwrap();
    let sampler = device.create_sampler(GpuSamplerDesc::default()).into_result().unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    device
        .bind_texture(
            view.as_com_mut(),
            stage,
            0,
            texture.as_com_ref(),
            GpuTextureView::level(1),
            sampler.as_com_ref(),
        )
        .into_result()
        .unwrap();
    let used = device.live_bytes().unwrap();
    let temporary = positions(&mut device, vec![0; (limits.live_bytes - used) as usize]);
    assert_eq!(device.live_bytes().unwrap(), limits.live_bytes);
    drop(temporary);
    let (_, work) = crate::gpu::testing::derived::measure(|| {
        for _ in 0..2 {
            device.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
        }
    });
    assert_eq!((work.metadata_records, work.metadata_hits, work.metadata_bytes), (2, 1, metadata::BYTES as u64));
    assert_eq!((work.mip_selections, work.mip_hits), (1, 1));
    let tight = if format == GpuTextureFormat::Rgb8Unorm { 3 } else { 4 };
    assert_eq!((work.mip_visible_bytes, work.mip_reserved_bytes), (tight, reservation));
    assert_eq!(device.live_bytes().unwrap(), used + reservation + metadata::BYTES as u64);
    device.cancel_view(view.as_com_mut()).into_result().unwrap();
    assert_eq!(device.live_bytes().unwrap(), used);
}

/// Bind once, then change only the pipeline. A previously valid integer
/// binding cannot satisfy the other signedness, even with zero instances.
#[test]
fn integer_texture_bindings_follow_pipeline_switches() {
    let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let surface = device.framebuffer().unwrap();
    let stage = GpuShaderStage::Fragment;
    let mut pipeline = |word: &str, sample| {
        make_pipeline(
            &mut device,
            &surface,
            &format!(
                "(module ({word} image fragment 0)
          (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position)) (return (vec4 (f32 i) 0.0 0.5 1.0)))
          (fragment fs () (returns vec4 (location 0)) (return (vec4 (load image (ivec2 0))))))"
            ),
            vec![],
            vec![],
            vec![GpuShaderBinding {
                stage,
                slot: 0,
                kind: GpuBindingKind::SampledTexture(GpuSampledType {
                    dimension: GpuTextureDimension::D2,
                    sample,
                }),
            }],
        )
    };
    let signed = pipeline("texture_i32", GpuSampleType::Sint);
    let unsigned = pipeline("texture_u32", GpuSampleType::Uint);
    let sampler = device.create_sampler(Default::default()).into_result().unwrap();
    for (format, first, second) in [(GpuTextureFormat::R8Sint, &signed, &unsigned), (GpuTextureFormat::R8Uint, &unsigned, &signed)] {
        let desc = GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, format, GpuTextureUpdate::Dynamic);
        let texture = device.create_texture(desc, neocogi_com_sdk::ComOption::None).into_result().unwrap();
        // Neither a zero instance count nor an empty intersection skips
        // validation of a stale sampler on an otherwise valid draw.
        for instances in [0, 1] {
            let mut frame = device.begin_frame().into_result().unwrap();
            let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
            let stale = device.create_sampler(Default::default()).into_result().unwrap();
            device.bind_pipeline(view.as_com_mut(), first.as_com_ref()).into_result().unwrap();
            device
                .bind_texture(view.as_com_mut(), stage, 0, texture.as_com_ref(), Default::default(), stale.as_com_ref())
                .into_result()
                .unwrap();
            if instances != 0 {
                device
                    .push_clip(view.as_com_mut(), Rect { x: -2, y: -2, width: 1, height: 1 })
                    .into_result()
                    .unwrap();
            }
            drop(stale);
            assert_eq!(device.draw(view.as_com_mut(), 3, instances, 0).into_result(), Err(NC_E_DROPPED));
            device.abort_frame(frame.as_com_mut()).into_result().unwrap();
        }
        for instances in [0, 1] {
            let mut frame = device.begin_frame().into_result().unwrap();
            let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
            device
                .bind_texture(view.as_com_mut(), stage, 0, texture.as_com_ref(), Default::default(), sampler.as_com_ref())
                .into_result()
                .unwrap();
            device.bind_pipeline(view.as_com_mut(), first.as_com_ref()).into_result().unwrap();
            device.draw(view.as_com_mut(), 3, instances, 0).into_result().unwrap();
            device.bind_pipeline(view.as_com_mut(), second.as_com_ref()).into_result().unwrap();
            assert_eq!(device.draw(view.as_com_mut(), 3, instances, 0).into_result(), Err(NC_E_INVALID_ARG));
            assert_eq!(device.view_state(frame.as_com_mut()).into_result(), Ok(RenderViewState::Rejected));
            device.abort_frame(frame.as_com_mut()).into_result().unwrap();
        }
    }
}

/// A query scope is part of the view's state machine. Errors reject that
/// view, and abandoning an open scope must never poison the next view.
#[test]
fn query_scopes_check_authority_balance_and_cleanup() {
    let visibility = GpuQuery::AnySamplesPassed;
    let conservative = GpuQuery::AnySamplesPassedConservative;
    let count = GpuQuery::PrimitivesWritten;
    for case in 1..13 {
        let mut device = Fixture::with_budget(
            crate::gpu::testing::Core::new(),
            RenderBudget {
                query_count: if case == 1 { 0 } else { 2 },
                ..Default::default()
            },
        )
        .unwrap();
        let resources = device.framebuffer().unwrap();
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), resources.as_com_ref(), root()).into_result().unwrap();
        let first = device
            .begin_query(view.as_com_mut(), if case == 2 { GpuQuery(255) } else { visibility })
            .into_result();
        if case == 2 {
            assert_eq!(first, Err(neocogi_com_sdk::NC_E_INVALID_TAG));
        } else if case < 2 {
            assert_eq!(first, Err(NC_E_OUT_OF_RANGE));
        } else {
            assert_eq!(first, Ok(0));
            match case {
                3 => assert_eq!(device.begin_query(view.as_com_mut(), conservative).into_result(), Err(RENDER_E_STATE)),
                4 => assert_eq!(device.end_query(view.as_com_mut(), 1).into_result(), Err(RENDER_E_STATE)),
                5 => assert_eq!(device.reset(view.as_com_mut()).into_result(), Err(RENDER_E_STATE)),
                6 => assert_eq!(device.end_view(view.as_com_mut()).into_result(), Err(RENDER_E_STATE)),
                7 => {
                    assert_eq!(device.begin_query(view.as_com_mut(), count).into_result(), Ok(1));
                    assert_eq!(device.begin_query(view.as_com_mut(), count).into_result(), Err(RENDER_E_STATE));
                }
                8 => {
                    assert_eq!(device.end_query(view.as_com_mut(), 0).into_result(), Ok(()));
                    assert_eq!(device.end_query(view.as_com_mut(), 0).into_result(), Err(RENDER_E_STATE));
                }
                9 => {
                    assert_eq!(device.end_query(view.as_com_mut(), 0).into_result(), Ok(()));
                    assert_eq!(device.begin_query(view.as_com_mut(), conservative).into_result(), Ok(1));
                    assert_eq!(device.begin_query(view.as_com_mut(), count).into_result(), Err(NC_E_OUT_OF_RANGE));
                }
                10 => device.cancel_view(view.as_com_mut()).into_result().unwrap(),
                11 => device.expire_view(frame.as_com_mut()).into_result().unwrap(),
                12 => {}
                _ => unreachable!(),
            }
        }
        device.abort_frame(frame.as_com_mut()).into_result().unwrap();
        drop(view);
        assert_eq!(device.recording_usage().unwrap(), (0, 0));
    }
}

/// A pipeline keeps a value describing compatible outputs. The first public surface and
/// its target can retire before recording into a second image of a different size.
#[test]
fn pipeline_reuses_layout_without_retaining_the_original_target() {
    let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let image = |device: &mut Fixture, n| {
        device
            .create_surface(RenderSurfaceDesc::Image(Size { width: n, height: n }))
            .into_result()
            .unwrap()
    };
    let original = image(&mut device, 32);
    let target = Rc::downgrade(&device.tables().surfaces.get(original.as_com_ref()).unwrap().target);
    let pipeline = make_pipeline(&mut device, &original, PROCEDURAL, vec![], vec![], vec![]);
    drop(original);
    device.maintain().unwrap();
    assert!(target.upgrade().is_none());
    let compatible = image(&mut device, 64);
    let window = device.framebuffer().unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), compatible.as_com_ref(), root()).into_result().unwrap();
    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    device.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let block = device.take_block(frame.as_com_mut()).into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), window.as_com_ref(), root()).into_result().unwrap();
    assert_eq!(device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()), ComResult::Err(NC_E_INVALID_ARG));
    device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    assert_eq!(device.block_snapshot(block.as_com_ref()).unwrap().commands.len(), 1);
}

/// Overflow cannot wrap a debit to zero or let a smaller retry through.
#[test]
fn attempted_work_overflow_is_sticky_until_a_fresh_frame() {
    let limits = RenderBudget {
        frame_draws: u32::MAX,
        frame_elements: u64::MAX,
        ..Default::default()
    };
    for (draws, elements) in [(u32::MAX - 1, 0), (0, u64::MAX - 1)] {
        let mut counters = FrameCounters::default();
        counters.add(&limits, draws, elements).unwrap();
        assert_eq!(counters.add(&limits, 2, 2), Err(NC_E_OUT_OF_RANGE));
        assert_eq!(counters.add(&limits, 1, 1), Err(NC_E_OUT_OF_RANGE));
        let mut next = FrameCounters::default();
        next.add(&limits, draws, elements).unwrap();
        next.add(&limits, 1, 1).unwrap();
    }
}

/// Every terminal path releases transient bindings while preserving their allocations.
#[test]
fn scratch_reuse_survives_view_and_frame_transitions() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let mut previous = None;
    for turn in 0..100 {
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut next = root();
        next.local.x += turn;
        let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), next).into_result().unwrap();
        let scratch = &device.render_state().scratch;
        let pointers = (scratch.instances.as_ptr(), scratch.textures.as_ptr(), scratch.uniforms.as_ptr());
        if let Some(last) = previous.replace(pointers) {
            assert_eq!(last, pointers);
        }
        assert_eq!(scratch.instances.len(), 16);
        assert!(scratch.instances.iter().all(Option::is_none));
        assert!(scratch.uniforms.is_empty() && scratch.textures.is_empty());
        assert_eq!(scratch.stack.root().local.x, next.local.x);
        let _page = crate::gpu::testing::bind_uniform(&mut device, &mut view, GpuShaderStage::Vertex, 0, &[0; 16]).unwrap();
        device.reset(view.as_com_mut()).into_result().unwrap();
        assert_eq!(device.render_state().scratch.uniforms.len(), 1);
        match turn % 6 {
            0 => {
                device.end_view(view.as_com_mut()).into_result().unwrap();
                drop(device.take_block(frame.as_com_mut()).into_result().unwrap());
                device.end_frame(frame.as_com_mut()).into_result().unwrap();
            }
            1 => device.cancel_view(view.as_com_mut()).into_result().unwrap(),
            2 => device.expire_view(frame.as_com_mut()).into_result().unwrap(),
            3 => device.abort_frame(frame.as_com_mut()).into_result().unwrap(),
            4 => assert_eq!(device.pop(view.as_com_mut()), ComResult::Err(NC_E_INVALID_ARG)),
            _ => {
                drop(view);
                assert_eq!(device.render_state().scratch.uniforms.len(), 1);
                drop(frame);
                device.recording_usage().unwrap();
            }
        }
        let scratch = &device.render_state().scratch;
        assert!(scratch.uniforms.is_empty());
        assert_eq!(scratch.stack.depth(), 0);
    }
}

/// Root validation precedes allocation of any binding table on a cold device.
#[test]
fn invalid_initial_root_preserves_empty_scratch_and_permits_retry() {
    let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let surface = device.framebuffer().unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut invalid = root();
    invalid.target.width -= 1;
    assert_eq!(
        device.begin_view(frame.as_com_mut(), surface.as_com_ref(), invalid).into_result().err(),
        Some(NC_E_INVALID_ARG)
    );
    let scratch = &device.render_state().scratch;
    assert_eq!(scratch.stack.depth(), 0);
    assert_eq!(
        (scratch.instances.capacity(), scratch.textures.capacity(), scratch.uniforms.capacity()),
        (0, 0, 0)
    );
    assert_eq!(device.recording_usage().unwrap(), (0, 0));
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
    device.cancel_view(view.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
}

/// A speculative 4 -> 8 allocation could leave too little room to compact 8 -> 5.
/// With twelve records available the fifth clear must grow tightly instead.
#[test]
fn tight_recording_guarantees_room_for_seal_and_releases_the_charge() {
    type Backend = crate::gpu::testing::Backend;
    let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let surface = device.framebuffer().unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let _view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
    let unit = size_of::<Command<Backend>>() as u64;
    let base = device.recording_usage().unwrap().0;
    let mut device = Fixture::with_budget(
        crate::gpu::testing::Core::new(),
        RenderBudget {
            pending_bytes: base + unit * 12,
            ..Default::default()
        },
    )
    .unwrap();
    let surface = device.framebuffer().unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
    for i in 0..5 {
        device.clear_color(view.as_com_mut(), i).into_result().unwrap();
    }
    assert_eq!(device.recording_usage().unwrap().0, base + 5 * unit);
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    let block = device.block_snapshot(owner.as_com_ref()).unwrap();
    assert_eq!(block.replay_bytes() as u64, base + unit * 5);
    assert_eq!(block.draws().count(), 0);
    assert_eq!(block.bindings.lengths(), [0; 3]);
    assert_eq!(block.commands().len(), 5);
    drop((block, owner, view));
    assert_eq!(device.recording_usage().unwrap(), (0, 0));
}

/// Binding metadata is constant in size even when no stage has active inputs.
#[test]
fn draw_record_layout_and_checked_ranges() {
    type B = crate::gpu::testing::Backend;
    let inline = size_of::<[Option<VertexBinding<B>>; 16]>() + size_of::<[Option<SampledBinding<B>>; 32]>() + size_of::<[Option<UniformBinding<B>>; 26]>();
    eprintln!(
        "inline bindings {inline}, draw {}, command {}, ranges {}",
        size_of::<Draw<B>>(),
        size_of::<Command<B>>(),
        size_of::<BindingRanges>()
    );
    assert_eq!(size_of::<BindingRanges>(), 16);
    assert!(size_of::<Command<B>>() < inline);
    assert!(BindingRanges::new([0; 3], [0, 256, 0]).is_err());
    let valid = BindingRanges::new([0, 4, 13], [16, 32, 26]).unwrap();
    assert_eq!(valid.ranges(), [0..16, 4..36, 13..39]);
}

/// Replacement needs both allocations until the move finishes. A limit
/// covering just the final five commands cannot authorize the 4 + 5 peak.
#[test]
fn command_replacement_requires_the_exact_live_peak() {
    let mut gpu = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let surface = gpu.framebuffer().unwrap();
    let account = gpu.account().unwrap();
    let unit = size_of::<Command<crate::gpu::testing::Backend>>() as u64;
    for short in [true, false] {
        let mut frame = gpu.begin_frame().into_result().unwrap();
        let mut view = gpu.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
        let base = account.pending_bytes();
        let ceiling = base + 9 * unit - u64::from(short);
        let pressure = account.pending((account.limits.pending_bytes - ceiling) as usize).unwrap();
        for i in 0..4 {
            gpu.clear_color(view.as_com_mut(), i).into_result().unwrap();
        }
        let last = gpu.clear_color(view.as_com_mut(), 4).into_result();
        drop(pressure);
        if short {
            assert_eq!(last, Err(NC_E_OUT_OF_RANGE));
            assert_eq!(gpu.end_frame(frame.as_com_mut()), ComResult::Err(NC_E_OUT_OF_RANGE));
            gpu.abort_frame(frame.as_com_mut()).into_result().unwrap();
        } else {
            last.unwrap();
            assert_eq!(account.pending_bytes(), base + 5 * unit);
            gpu.end_view(view.as_com_mut()).into_result().unwrap();
            drop(gpu.take_block(frame.as_com_mut()).into_result().unwrap());
            gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
        }
        drop(view);
        assert_eq!(gpu.recording_usage().unwrap(), (0, 0));
    }
}

/// After five clears the command column has three spare elements. Growing
/// either a query or the sibling vertex column must first recover that spare.
#[test]
fn sibling_growth_and_queries_preserve_seal_headroom() {
    type B = crate::gpu::testing::Backend;
    let mut gpu = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let surface = gpu.framebuffer().unwrap();
    let account = gpu.account().unwrap();
    let pipeline = vertex_pipeline(&mut gpu, &surface);
    let page = positions(&mut gpu, vec![0; 36]);
    let mesh = triangle(&mut gpu, &page);
    let command = size_of::<Command<B>>() as u64;
    let vertex = size_of::<VertexBinding<B>>() as u64;
    let operation = size_of::<crate::gpu::query::Operation>() as u64;
    for query_first in [true, false] {
        let mut frame = gpu.begin_frame().into_result().unwrap();
        let mut view = gpu.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
        let base = account.pending_bytes();
        gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        for i in 0..5 {
            gpu.clear_color(view.as_com_mut(), i).into_result().unwrap();
        }
        assert_eq!(account.pending_bytes(), base + 8 * command);
        let pressure = account.pending((account.limits.pending_bytes - base - 16 * command) as usize).unwrap();
        let under_pressure = account.pending_bytes() - 8 * command;
        let begin = |gpu: &mut Fixture, view: &mut ComBox<IRenderViewAbi>| {
            gpu.begin_query(view.as_com_mut(), GpuQuery::AnySamplesPassedConservative)
                .into_result()
                .unwrap()
        };
        if query_first {
            assert_eq!(begin(&mut gpu, &mut view), 0);
            assert_eq!(account.pending_bytes(), under_pressure + 5 * command + operation);
        }
        gpu.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1).into_result().unwrap();
        let used = 6 * command + vertex;
        if !query_first {
            assert_eq!(account.pending_bytes(), under_pressure + used);
            assert_eq!(begin(&mut gpu, &mut view), 0);
        }
        gpu.end_query(view.as_com_mut(), 0).into_result().unwrap();
        gpu.end_view(view.as_com_mut()).into_result().unwrap();
        let owner = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
        gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
        drop(pressure);
        let block = gpu.block_snapshot(owner.as_com_ref()).unwrap();
        assert_eq!(block.draw_at(5).unwrap().vertex_buffers.len(), 1);
        assert_eq!(block.replay_bytes() as u64, base + used + operation);
        assert_eq!(account.pending_bytes(), block.replay_bytes() as u64);
        let native = block.retain_capacity();
        drop((view, block, owner));
        // Logical query ranges do not escape with native command capacity.
        assert_eq!(gpu.recording_usage().unwrap(), (base + used, 0));
        drop(native);
        assert_eq!(account.pending_bytes(), 0);
    }
}

/// Frame and view registration failures do not consume the session. A
/// failing seal rejects it, unlike a retryable block registration failure.
#[test]
fn registration_and_seal_faults_preserve_other_writers() {
    let mut gpu = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let surface = gpu.framebuffer().unwrap();
    let mut upload = gpu
        .create_buffer(
            GpuBufferDesc {
                usage: GpuBufferUsage::VERTEX,
                memory: GpuMemory::Upload,
                byte_len: 16,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let mut writer = gpu.acquire_upload_page(upload.as_com_mut()).into_result().unwrap();
    gpu.tables().frames.fail_next_reservation();
    assert_eq!(gpu.begin_frame().into_result().err(), Some(NC_E_OUT_OF_MEMORY));
    for fail_seal in [true, false] {
        let mut frame = gpu.begin_frame().into_result().unwrap();
        gpu.tables().views.fail_next_reservation();
        assert_eq!(
            gpu.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().err(),
            Some(NC_E_OUT_OF_MEMORY)
        );
        assert_eq!(gpu.recording_usage().unwrap(), (0, 0));
        let mut view = gpu.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
        for i in 0..5 {
            gpu.clear_color(view.as_com_mut(), i).into_result().unwrap();
        }
        if fail_seal {
            FAIL_AFTER.set(Some(0));
            assert_eq!(gpu.end_view(view.as_com_mut()), ComResult::Err(NC_E_OUT_OF_MEMORY));
            assert!(FAIL_AFTER.take().is_none());
            assert_eq!(gpu.view_state(frame.as_com_mut()).into_result(), Ok(RenderViewState::Rejected));
            assert_eq!(gpu.recording_usage().unwrap(), (0, 1));
            assert_eq!(gpu.take_block(frame.as_com_mut()).into_result().err(), Some(NC_E_OUT_OF_MEMORY));
            gpu.abort_frame(frame.as_com_mut()).into_result().unwrap();
        } else {
            gpu.end_view(view.as_com_mut()).into_result().unwrap();
            let retained = gpu.recording_usage().unwrap();
            gpu.tables().blocks.fail_next_reservation();
            assert_eq!(gpu.take_block(frame.as_com_mut()).into_result().err(), Some(NC_E_OUT_OF_MEMORY));
            assert_eq!(gpu.view_state(frame.as_com_mut()).into_result(), Ok(RenderViewState::Committed));
            assert_eq!(gpu.recording_usage().unwrap(), retained);
            let owner = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
            gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
            assert_eq!(gpu.block_snapshot(owner.as_com_ref()).unwrap().commands().len(), 5);
        }
        drop(view);
        assert_eq!(gpu.recording_usage().unwrap(), (0, 0));
        gpu.append_buffer(writer.as_com_mut(), NcCopyFromBufferOffset::new(0, &[1; 4]))
            .into_result()
            .unwrap();
    }
}

/// Keep all keys eligible at once. An aligned vertex stream and 65
/// differently based instance spans share the same pipeline and sources.
#[test]
fn converted_spans_evict_the_oldest_key_and_pin_only_recorded_sources() {
    let mut gpu = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let surface = gpu.framebuffer().unwrap();
    let pipeline = paired_pipeline(&mut gpu, &surface, GpuStepMode::Instance { divisor: 1 }, 8);
    let vertices = positions(&mut gpu, vec![0; 36]);
    let mesh = triangle(&mut gpu, &vertices);
    let mut bytes = vec![0];
    for i in 0..65 {
        bytes.extend([i; 8]);
    }
    let mut upload = gpu
        .create_buffer(
            GpuBufferDesc {
                usage: GpuBufferUsage::VERTEX,
                memory: GpuMemory::Upload,
                byte_len: bytes.len() as u64,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let page = crate::gpu::testing::upload_page(&mut gpu, upload.as_com_mut(), &bytes).unwrap();
    let baseline = gpu.live_bytes().unwrap();
    let record = |gpu: &mut Fixture, spans: &[u8]| {
        let mut frame = gpu.begin_frame().into_result().unwrap();
        let mut view = gpu.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
        gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        for &i in spans {
            let span = GpuVertexStreamInfo {
                offset: 1 + 8 * u64::from(i),
                stride: 8,
                element_count: 1,
            };
            gpu.bind_instance_buffer(view.as_com_mut(), 15, page.as_com_ref(), span).into_result().unwrap();
            gpu.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1).into_result().unwrap();
        }
        gpu.end_view(view.as_com_mut()).into_result().unwrap();
        let owner = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
        gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
        gpu.block_snapshot(owner.as_com_ref()).unwrap()
    };
    let spans: Vec<u8> = (0..64).chain([63, 64, 0]).collect();
    let (block, counts) = crate::gpu::testing::derived::measure(|| record(&mut gpu, &spans));
    assert_eq!((counts.conversions, counts.conversion_hits), (66, 1));
    let captured = |index| {
        let draw = block.draw_at(index).unwrap();
        draw.vertex_buffers.iter().find(|b| b.slot == 15).unwrap().buffer.clone()
    };
    assert!(Rc::ptr_eq(&captured(63), &captured(64)));
    assert!(!Rc::ptr_eq(&captured(0), &captured(66)));
    for (index, &i) in spans.iter().enumerate() {
        assert_eq!(captured(index).bytes.as_slice(), &[i; 8]);
    }
    assert_eq!(gpu.live_bytes().unwrap(), baseline + 66 * 8);
    drop(block);
    assert_eq!(gpu.live_bytes().unwrap(), baseline + 64 * 8);
    let retained = record(&mut gpu, &[0]);
    drop(page);
    let _second = gpu.acquire_upload_page(upload.as_com_mut()).into_result().unwrap();
    let _third = gpu.acquire_upload_page(upload.as_com_mut()).into_result().unwrap();
    assert_eq!(gpu.acquire_upload_page(upload.as_com_mut()).into_result().err(), Some(RENDER_E_BUSY));
    drop(retained);
    gpu.acquire_upload_page(upload.as_com_mut()).into_result().unwrap();
    assert_eq!(gpu.live_bytes().unwrap(), baseline);
}

/// Exercise the cold stack and each binding table independently. A failed
/// begin never installs a view. Retry on the original frame, then fault a
/// separately charged query after a command has already acquired storage.
#[test]
fn cold_scratch_and_query_reservations_leave_no_live_payload() {
    for stage in 0..4 {
        let mut gpu = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
        let surface = gpu.framebuffer().unwrap();
        let mut frame = gpu.begin_frame().into_result().unwrap();
        FAIL_AFTER.set(Some(stage));
        assert_eq!(
            gpu.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().err(),
            Some(NC_E_OUT_OF_MEMORY)
        );
        assert!(FAIL_AFTER.take().is_none());
        assert_eq!(gpu.recording_usage().unwrap(), (0, 0));
        assert_eq!(gpu.render_state().scratch.stack.depth(), 0);
        assert_eq!(gpu.view_state(frame.as_com_mut()).into_result(), Err(RENDER_E_STATE));

        let mut view = gpu.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
        gpu.clear_color(view.as_com_mut(), 1).into_result().unwrap();
        FAIL_AFTER.set(Some(0));
        assert_eq!(
            gpu.begin_query(view.as_com_mut(), GpuQuery::AnySamplesPassedConservative).into_result(),
            Err(NC_E_OUT_OF_MEMORY)
        );
        assert!(FAIL_AFTER.take().is_none());
        assert_eq!(gpu.recording_usage().unwrap(), (0, 1));
        assert_eq!(gpu.end_frame(frame.as_com_mut()), ComResult::Err(NC_E_OUT_OF_MEMORY));
        gpu.abort_frame(frame.as_com_mut()).into_result().unwrap();
        drop(view);
        assert_eq!(gpu.recording_usage().unwrap(), (0, 0));

        let mut fresh = gpu.begin_frame().into_result().unwrap();
        let mut view = gpu.begin_view(fresh.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
        let id = gpu
            .begin_query(view.as_com_mut(), GpuQuery::AnySamplesPassedConservative)
            .into_result()
            .unwrap();
        assert_eq!(id, 0);
        gpu.end_query(view.as_com_mut(), id).into_result().unwrap();
        gpu.end_view(view.as_com_mut()).into_result().unwrap();
        drop(gpu.take_block(fresh.as_com_mut()).into_result().unwrap());
        gpu.end_frame(fresh.as_com_mut()).into_result().unwrap();
        drop(view);
        assert_eq!(gpu.recording_usage().unwrap(), (0, 0));
    }
}
