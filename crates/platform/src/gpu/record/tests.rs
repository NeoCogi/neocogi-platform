//! Actual generated recorder ABI tests cover admission, revocation, ordering and immutable draws.
use super::*;
use crate::render::geometry::{create_geometry, GpuGeometryDesc, GpuVertexStream, GpuIndexDesc, GpuIndexData};
use neocogi_com_sdk::ComArc;
use crate::gpu::testing::device as new_device;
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
/// Typed source constructor; bytes remain owned until the synchronous factory copy ends.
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
/// Pipeline descriptor reader owned by the resource_group fixture.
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
    let (_controller, factory) = resource_group(&mut device, RenderGroupLimits::default());
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

    device.clear_color(view.as_com_mut(), 0xff112233).into_result().unwrap();
    let pending = device.recording_usage(factory.as_com_ref()).unwrap().0;
    assert!(pending > 0);
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap().1, 1);
    drop(view);
    assert_eq!(device.view_state(frame.as_com_mut()).into_result().unwrap(), RenderViewState::Recording);
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (pending, 0));
    assert_eq!(
        device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().err(),
        Some(RENDER_E_BUSY)
    );
    assert_eq!(device.end_frame(frame.as_com_mut(),), ComResult::Err(RENDER_E_STATE));
    device.expire_view(frame.as_com_mut()).into_result().unwrap();
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (0, 0));
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
}

/// The first command error survives both explicit cancellation and view handle destruction.
#[test]
fn cancel_and_drop_preserve_rejection_and_its_first_status() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&mut device, RenderGroupLimits::default());
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

    device.clear_color(view.as_com_mut(), 0xff112233).into_result().unwrap();
    assert_eq!(device.clear_depth(view.as_com_mut(), f32::NAN), ComResult::Err(NC_E_INVALID_ARG));
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap().0, 0);
    assert_eq!(device.cancel_view(view.as_com_mut(),), ComResult::Err(NC_E_INVALID_ARG));
    assert_eq!(device.cancel_view(view.as_com_mut(),), ComResult::Err(NC_E_INVALID_ARG));
    assert_eq!(device.view_state(frame.as_com_mut()).into_result().unwrap(), RenderViewState::Rejected);
    assert_eq!(device.clear_color(view.as_com_mut(), 0), ComResult::Err(NC_E_INVALID_ARG));
    assert_eq!(device.end_view(view.as_com_mut(),), ComResult::Err(NC_E_INVALID_ARG));
    drop(view);
    assert_eq!(device.view_state(frame.as_com_mut()).into_result().unwrap(), RenderViewState::Rejected);
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (0, 0));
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
    let (_controller, factory) = resource_group(&mut device, RenderGroupLimits::default());
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

    device.clear_color(view.as_com_mut(), 0xff112233).into_result().unwrap();
    device.cancel_view(view.as_com_mut()).into_result().unwrap();
    device.cancel_view(view.as_com_mut()).into_result().unwrap();
    assert_eq!(device.view_state(frame.as_com_mut()).into_result().unwrap(), RenderViewState::Cancelled);
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap().0, 0);
    drop(view);
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

    device.end_view(view.as_com_mut()).into_result().unwrap();
    assert_eq!(device.cancel_view(view.as_com_mut(),), ComResult::Err(RENDER_E_STATE));
    drop(view);
    assert_eq!(device.view_state(frame.as_com_mut()).into_result().unwrap(), RenderViewState::Committed);
    let block = device.take_block(frame.as_com_mut()).into_result().unwrap();
    assert_eq!(device.take_block(frame.as_com_mut()).into_result().err(), Some(RENDER_E_STATE));
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    drop(block);
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (0, 0));
}
/// Retains the host controller while callers share a restricted factory.
fn resource_group(device: &mut Fixture, limits: RenderGroupLimits) -> (ComBox<IRenderResourceGroupAbi>, ComArc<IRenderResourcesAbi>) {
    let controller = device.group(limits, neocogi_platform::render::abi::RenderGroupPermissions::default()).unwrap();
    let factory = controller.resources().into_result().unwrap();
    (controller, factory)
}
/// Upload complete position records for the test vertex shader.
fn positions(device: &mut Fixture, factory: &ComArc<IRenderResourcesAbi>, data: Vec<u8>) -> ComBox<IGpuBufferAbi> {
    let desc = GpuBufferDesc {
        byte_len: data.len() as u64,
        usage: GpuBufferUsage::VERTEX,
        update: GpuBufferUpdate::Static,
    };
    device
        .create_buffer(factory.as_com_ref(), desc, neocogi_com_sdk::ComOption::Some(bytes(data).as_com_ref()))
        .into_result()
        .unwrap()
}

/// A non-indexed triangle can predate its pipeline and outlive its vertex handle.
fn triangle(device: &mut Fixture, factory: &ComArc<IRenderResourcesAbi>, vertices: &ComBox<IGpuBufferAbi>) -> ComBox<IGpuGeometryAbi> {
    let streams = [Some(GpuVertexStream {
        buffer: vertices.as_com_ref(),
        offset: 0,
        stride: 12,
        element_count: 3,
    })];
    create_geometry(
        &mut device.encoder(),
        factory.as_com_ref(),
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

/// Explicit depth permissions control initialization and clearing without assigning a rendering role.
#[test]
fn color_only_groups_seal_without_depth_initialization_and_cannot_clear_depth() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let color_only = device
        .group(
            RenderGroupLimits::default(),
            neocogi_platform::render::abi::RenderGroupPermissions {
                color_slots: 1,
                clear_color: true,
                write_color: true,
                write_resources: true,
                import_images: true,
                ..neocogi_platform::render::abi::RenderGroupPermissions::none()
            },
        )
        .unwrap();
    let depth_enabled = device
        .group(RenderGroupLimits::default(), neocogi_platform::render::abi::RenderGroupPermissions::default())
        .unwrap();
    for (controller, initialize_depth) in [(&color_only, false), (&depth_enabled, true)] {
        let resources = controller.resources().into_result().unwrap();
        assert!(resources.query::<IRenderHostAbi>().is_err());
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), root(), resources.as_com_ref()).into_result().unwrap();
        device.end_view(view.as_com_mut()).into_result().unwrap();
        let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
        let block = device.block_snapshot(owner.as_com_ref()).unwrap();
        assert_eq!(block.domain.permissions.initialize_depth, initialize_depth);
        if initialize_depth {
            assert!(matches!(block.commands.as_slice(), [Command::ClearDepth { depth: 1.0, .. }]));
        } else {
            assert!(block.commands.is_empty());
        }
        device.end_frame(frame.as_com_mut()).into_result().unwrap();
    }
    let resources = color_only.resources().into_result().unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), resources.as_com_ref()).into_result().unwrap();
    assert_eq!(device.clear_depth(view.as_com_mut(), 1.0), ComResult::Err(RENDER_E_PERMISSION));
    assert!(device.take_block(frame.as_com_mut()).into_result().is_err());
}

/// A color-only group cannot test or write depth even when its framebuffer target has a depth attachment.
#[test]
fn color_only_group_pipeline_admission_excludes_depth_state() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let controller = device
        .group(
            RenderGroupLimits::default(),
            neocogi_platform::render::abi::RenderGroupPermissions {
                color_slots: 1,
                clear_color: true,
                write_color: true,
                write_resources: true,
                import_images: true,
                ..neocogi_platform::render::abi::RenderGroupPermissions::none()
            },
        )
        .unwrap();
    let resources = controller.resources().into_result().unwrap();
    let source = crate::gpu::source::Bytes::source(PROCEDURAL.as_bytes().to_vec());
    let vs = device
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Vertex,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"vs"),
        )
        .unwrap();
    let fs = device
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Fragment,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"fs"),
        )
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
            ComResult::Err(RENDER_E_PERMISSION)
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
    factory: &ComArc<IRenderResourcesAbi>,
    code: &str,
    layouts: Vec<GpuVertexBufferLayout>,
    attributes: Vec<GpuVertexAttribute>,
    bindings: Vec<GpuShaderBinding>,
) -> ComBox<IGpuPipelineAbi> {
    primitive_pipeline(device, factory, code, layouts, attributes, bindings, Default::default())
}

/// Install a specific input assembly while keeping the same shader entry points.
fn primitive_pipeline(
    device: &mut Fixture,
    factory: &ComArc<IRenderResourcesAbi>,
    code: &str,
    layouts: Vec<GpuVertexBufferLayout>,
    attributes: Vec<GpuVertexAttribute>,
    bindings: Vec<GpuShaderBinding>,
    primitive: GpuPrimitiveState,
) -> ComBox<IGpuPipelineAbi> {
    let source = bytes(code.as_bytes().to_vec());
    let vertex = device
        .create_shader(
            factory.as_com_ref(),
            GpuShaderStage::Vertex,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"vs"),
        )
        .unwrap();
    let fragment = device
        .create_shader(
            factory.as_com_ref(),
            GpuShaderStage::Fragment,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"fs"),
        )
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
        .create_pipeline(factory.as_com_ref(), source.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
        .into_result()
        .unwrap()
}
/// Standard float3 test layout, still owned entirely by the test fixture.
fn vertex_pipeline(device: &mut Fixture, factory: &ComArc<IRenderResourcesAbi>) -> ComBox<IGpuPipelineAbi> {
    make_pipeline(
        device,
        factory,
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

/// The pixel fixture also runs without a graphics driver. Every successful
/// upload advances the logical revision, including coalesced writes. A
/// rejected replacement leaves both the revision and the captured slot intact.
#[test]
fn same_frame_uniform_draws_capture_only_the_requested_revisions() {
    let mut gpu = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_group, resources) = resource_group(&mut gpu, Default::default());
    let owner = crate::gpu::testing::sampled::uniform_update_block(&mut gpu, &resources);
    let block = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    let draws: Vec<_> = block
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Draw(draw) => Some(&draw.uniforms[0].data.buffer),
            _ => None,
        })
        .collect();
    let revisions: Vec<_> = draws.iter().map(|v| v.key.revision).collect();
    assert_eq!(revisions, [6, 7, 9, 0, 1, 2, 2, 0]);
    assert!(Rc::ptr_eq(draws[5], draws[6]));
    assert_ne!(draws[0].key.storage, draws[3].key.storage);
    assert_ne!(draws[3].key.storage, draws[7].key.storage);
}

/// A cancelled mapping or refused edit must not modify a recorded draw.
/// Releasing the last retained block returns its slots to the same buffer.
#[test]
fn mapped_vertices_keep_each_committed_revision_in_one_frame() {
    use crate::gpu::testing::write_buffer;
    use GpuBufferUpdate as U;
    for update in [U::Dynamic, U::Streamed, U::Static] {
        let mut gpu = new_device(ComArc::new(
            neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
        ));
        let (_group, r) = resource_group(&mut gpu, Default::default());
        let pipeline = vertex_pipeline(&mut gpu, &r);
        let desc = GpuBufferDesc {
            byte_len: 36,
            usage: GpuBufferUsage::VERTEX,
            update,
        };
        let source = neocogi_platform::render::source::Bytes::source(vec![1; 36]);
        let mut vertices = gpu
            .create_buffer(r.as_com_ref(), desc, neocogi_com_sdk::ComOption::Some(source.as_com_ref()))
            .into_result()
            .unwrap();
        let geometry = triangle(&mut gpu, &r, &vertices);
        let mut frame = gpu.begin_frame().into_result().unwrap();
        let mut view = gpu.begin_view(frame.as_com_mut(), root(), r.as_com_ref()).into_result().unwrap();
        gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        let draw = |gpu: &mut Fixture, view: &mut ComBox<IRenderViewAbi>| {
            gpu.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1).into_result().unwrap();
        };
        draw(&mut gpu, &mut view);
        let request = GpuMapInfo {
            offset: 2,
            byte_len: 4,
            mode: GpuMapMode::Write,
            invalidate: GpuInvalidate::Preserve,
            explicit_flush: false,
            unsynchronized: false,
        };
        let mut expected = vec![[1u8; 36]];
        for (offset, value) in [(0, 2), (1, 3)] {
            let mut next = *expected.last().unwrap();
            if update == U::Static {
                assert_eq!(
                    gpu.encoder().begin_map(vertices.as_com_mut(), request).into_result().err(),
                    Some(RENDER_E_PERMISSION)
                );
                assert_eq!(write_buffer(&mut gpu, vertices.as_com_mut(), 2, &[value]), Err(RENDER_E_PERMISSION));
            } else {
                let mut map = gpu.encoder().begin_map(vertices.as_com_mut(), request).into_result().unwrap();
                assert_eq!(write_buffer(&mut gpu, vertices.as_com_mut(), 2, &[9]), Err(RENDER_E_BUSY));
                gpu.encoder()
                    .write_map(map.as_com_mut(), NcCopyFromBufferOffset::new(offset, &[value, value]))
                    .into_result()
                    .unwrap();
                gpu.encoder().end_map(map.as_com_mut()).into_result().unwrap();
                if update == U::Streamed {
                    next.fill(0);
                }
                let start = 2 + offset as usize;
                next[start..start + 2].fill(value);
                let mut cancelled = gpu.encoder().begin_map(vertices.as_com_mut(), request).into_result().unwrap();
                gpu.encoder()
                    .write_map(cancelled.as_com_mut(), NcCopyFromBufferOffset::new(0, &[99; 4]))
                    .into_result()
                    .unwrap();
                gpu.encoder().cancel_map(cancelled.as_com_mut()).into_result().unwrap();
                assert_eq!(write_buffer(&mut gpu, vertices.as_com_mut(), 35, &[7, 8]), Err(NC_E_OUT_OF_RANGE));
            }
            expected.push(next);
            draw(&mut gpu, &mut view);
        }
        gpu.end_view(view.as_com_mut()).into_result().unwrap();
        let owner = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
        gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
        let block = gpu.block_snapshot(owner.as_com_ref()).unwrap();
        drop(owner);
        assert_eq!(gpu.buffer_info(vertices.as_com_ref()).into_result().unwrap().byte_len, 36);
        // All three mutable snapshots are still in use. Dynamic may edit
        // its shadow, but Streamed needs a free slot for a replacement.
        let edit = write_buffer(&mut gpu, vertices.as_com_mut(), 0, &[4]);
        if update == U::Dynamic {
            assert_eq!(edit, Ok(()));
        } else if update == U::Streamed {
            assert_eq!(edit, Err(RENDER_E_BUSY));
        } else {
            assert_eq!(edit, Err(RENDER_E_PERMISSION));
        }
        let mut draws = block.commands.iter().filter_map(|command| match command {
            Command::Draw(draw) => Some(&draw.vertex_buffers[0].buffer),
            _ => None,
        });
        for (index, bytes) in expected.iter().enumerate() {
            let version = draws.next().unwrap();
            assert_eq!(version.bytes.as_slice(), bytes);
            assert_eq!(version.key.revision, if update == U::Static { 0 } else { index as u64 });
        }
        assert!(draws.next().is_none());
        drop(block);
        if update == U::Streamed {
            write_buffer(&mut gpu, vertices.as_com_mut(), 0, &[4]).unwrap();
        }
        let mut latest = *expected.last().unwrap();
        if update == U::Streamed {
            latest.fill(0);
        }
        if update != U::Static {
            latest[0] = 4;
        }
        let version = gpu.buffer_snapshot(r.as_com_ref(), vertices.as_com_ref()).unwrap();
        assert_eq!(version.bytes.as_slice(), latest);
        assert_eq!(version.key.revision, if update == U::Static { 0 } else { 3 });
    }
}

/// Empty draws validate their bindings, but cannot consume a fourth revision
/// or reject an otherwise valid recording when every slot has a reader.
#[test]
fn dynamic_shadow_freezes_only_when_a_draw_will_use_it() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&mut device, RenderGroupLimits::default());
    let pipeline = vertex_pipeline(&mut device, &factory);
    let mut vertices = device
        .create_buffer(
            factory.as_com_ref(),
            GpuBufferDesc {
                byte_len: 36,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Dynamic,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let geometry = triangle(&mut device, &factory, &vertices);
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    for value in 1..=3 {
        crate::gpu::testing::write_buffer(&mut device, vertices.as_com_mut(), 0, &[value]).unwrap();
        device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1).into_result().unwrap();
    }
    crate::gpu::testing::write_buffer(&mut device, vertices.as_com_mut(), 0, &[4]).unwrap();
    device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 0).into_result().unwrap();
    device
        .push_clip(view.as_com_mut(), Rect { x: 512, y: 512, width: 1, height: 1 })
        .into_result()
        .unwrap();
    device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1).into_result().unwrap();
    device.pop(view.as_com_mut()).into_result().unwrap();
    assert_eq!(
        device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1).into_result(),
        Err(RENDER_E_BUSY)
    );
    let latest = device.buffer_snapshot(factory.as_com_ref(), vertices.as_com_ref()).unwrap();
    assert_eq!(latest.bytes.as_slice()[0], 4);
}

/// Captured data survives resource owner removal and a successfully finished CPU frame.
#[test]
fn draws_snapshot_versions_in_order_and_finished_owner_drop_preserves_the_block() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&mut device, RenderGroupLimits::default());
    let pipeline = vertex_pipeline(&mut device, &factory);
    let mut vertices = device
        .create_buffer(
            factory.as_com_ref(),
            GpuBufferDesc {
                byte_len: 36,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Streamed,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();

    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let geometry = triangle(&mut device, &factory, &vertices);
    device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1).into_result().unwrap();
    let replacement = floats(&[0.25]);
    crate::gpu::testing::write_buffer(&mut device, vertices.as_com_mut(), 0, &replacement).unwrap();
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
    let Command::Draw(a) = &block.commands[1] else { panic!("first generic draw") };
    let Command::Draw(b) = &block.commands[2] else {
        panic!("second generic draw")
    };
    assert!(!Rc::ptr_eq(&a.vertex_buffers[0].buffer, &b.vertex_buffers[0].buffer));
    assert_eq!(&a.vertex_buffers[0].buffer.bytes.as_slice()[..4], &0.0f32.to_le_bytes());
    assert_eq!(&b.vertex_buffers[0].buffer.bytes.as_slice()[..4], &0.25f32.to_le_bytes());
    assert_eq!(a.viewport.x, 10);
    assert_eq!(a.viewport.width, 100);
}

/// Native lowering retains capacity without retaining a block, view handle or domain.
#[test]
fn command_capacity_stays_reserved_until_the_last_native_copy_drops() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&mut device, RenderGroupLimits::default());
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

    device.clear_color(view.as_com_mut(), 0xffabcdef).into_result().unwrap();
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    let block = device.block_snapshot(owner.as_com_ref()).unwrap();
    let charges = block.retain_capacity();
    let before = device.recording_usage(factory.as_com_ref()).unwrap().0;
    assert!(before > 0);
    let retained = charges.clone();
    drop((block, owner, view, frame, charges));
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (before, 0));
    drop(retained);
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (0, 0));
}

/// A binding holds a weak reference. Dropping the owner before drawing makes the draw fail.
#[test]
fn weak_bindings_do_not_keep_resource_owners_alive() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&mut device, RenderGroupLimits::default());
    let pipeline = vertex_pipeline(&mut device, &factory);
    let vertices = positions(&mut device, &factory, floats(&[0.0; 9]));
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let geometry = triangle(&mut device, &factory, &vertices);
    drop(vertices);
    drop(pipeline);
    // A later registration must not revive an expired binding, even on address reuse.
    let _replacement = vertex_pipeline(&mut device, &factory);
    assert!(matches!(
        device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1),
        ComResult::Err(NC_E_DROPPED)
    ));
    assert_eq!(device.view_state(frame.as_com_mut()).into_result().unwrap(), RenderViewState::Rejected);
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap().0, 0);
    assert!(device.end_view(view.as_com_mut(),).into_result().is_err());
    assert_eq!(device.cancel_view(view.as_com_mut(),), ComResult::Err(NC_E_DROPPED));
    assert_eq!(device.end_frame(frame.as_com_mut(),), ComResult::Err(NC_E_DROPPED));
    device.abort_frame(frame.as_com_mut()).into_result().unwrap();
}

/// Session expiry releases command storage. Only dropping a handle frees its view slot.
#[test]
fn expired_view_handles_count_against_the_limit_until_dropped() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(
        &mut device,
        RenderGroupLimits {
            live_views: 2,
            ..RenderGroupLimits::default()
        },
    );

    let mut retained = Vec::new();
    for expected in 1..=2 {
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

        device.clear_color(view.as_com_mut(), 0xff123456).into_result().unwrap();
        assert!(device.recording_usage(factory.as_com_ref()).unwrap().0 > 0);
        device.expire_view(frame.as_com_mut()).into_result().unwrap();
        device.end_frame(frame.as_com_mut()).into_result().unwrap();
        assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (0, expected));
        assert!(matches!(device.clear_color(view.as_com_mut(), 0), ComResult::Err(NC_E_DROPPED)));
        retained.push(view);
    }
    let mut frame = device.begin_frame().into_result().unwrap();
    assert!(matches!(
        device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()),
        ComResult::Err(NC_E_OUT_OF_RANGE)
    ));
    let pending = 0;

    // Cancelling an expired handle leaves both slots occupied. Dropping it frees just one.
    let mut stale = retained.pop().unwrap();
    assert_eq!(device.reset(stale.as_com_mut(),), ComResult::Err(NC_E_DROPPED));
    assert_eq!(device.cancel_view(stale.as_com_mut(),), ComResult::Err(NC_E_DROPPED));
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (pending, 2));
    drop(stale);
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (pending, 1));

    // Releasing a handle makes its quota available on the same frame.
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap().1, 2);
    device.cancel_view(view.as_com_mut()).into_result().unwrap();
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (0, 2));
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    drop(view);
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (0, 1));
    drop(retained);
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (0, 0));
}

/// Abandoned CPU traversals restore admission without needing a native render call.
#[test]
fn frame_drop_aborts_pending_work_and_old_finished_drop_cannot_abort_a_new_frame() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&mut device, RenderGroupLimits::default());

    let mut first = device.begin_frame().into_result().unwrap();
    assert!(device.begin_frame().into_result().is_err());
    let mut view = device.begin_view(first.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

    device.abort_frame(first.as_com_mut()).into_result().unwrap();
    assert!(device.view_info(view.as_com_mut(),).into_result().is_err());
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap().0, 0);
    let mut next = device.begin_frame().into_result().unwrap();
    drop(first); // Must not reset the next frame's active flag.
    assert!(device.begin_frame().into_result().is_err());
    device.end_frame(next.as_com_mut()).into_result().unwrap();
    let mut final_frame = device.begin_frame().into_result().unwrap();
    let mut final_view = device.begin_view(final_frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

    drop(final_frame);
    assert!(matches!(device.clear_color(final_view.as_com_mut(), 0), ComResult::Err(NC_E_DROPPED)));
    assert!(device.end_view(view.as_com_mut(),).into_result().is_err());
}

/// Attempts span sessions, including cancelled/empty work and automatic regional depth setup.
#[test]
fn attempted_work_counts_across_cancellations_and_sequential_views() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(
        &mut device,
        RenderGroupLimits {
            frame_draws: 3,
            ..RenderGroupLimits::default()
        },
    );

    let mut frame = device.begin_frame().into_result().unwrap();
    let mut a = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

    device.clear_color(a.as_com_mut(), 0).into_result().unwrap(); // Root init + clear = 2 attempts.
    device.cancel_view(a.as_com_mut()).into_result().unwrap();
    let mut b = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap(); // Third attempt.

    assert!(matches!(device.clear_depth(b.as_com_mut(), 0.25), ComResult::Err(NC_E_OUT_OF_RANGE)));
    assert_eq!(device.cancel_view(b.as_com_mut(),), ComResult::Err(NC_E_OUT_OF_RANGE));
    assert!(device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().is_err());
    device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    let mut next = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(next.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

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
    let (_controller, factory) = resource_group(&mut device, RenderGroupLimits::default());
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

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

/// Closed-domain commands retire even when committed, and private provenance survives clear-only data.
#[test]
fn domain_close_releases_sealed_commands_and_rejects_blocks_already_taken_by_the_host() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (mut controller, factory) = resource_group(&mut device, RenderGroupLimits::default());
    let account = device.domain(factory.as_com_ref()).unwrap().account.clone();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

    device.clear_color(view.as_com_mut(), 0xff123456).into_result().unwrap();
    device.end_view(view.as_com_mut()).into_result().unwrap();
    controller.close().into_result().unwrap();
    assert_eq!(device.view_state(frame.as_com_mut()).into_result().unwrap(), RenderViewState::Rejected);
    assert_eq!(account.pending_bytes(), 0);
    assert_eq!(device.take_block(frame.as_com_mut()).into_result().unwrap_err(), NC_E_DROPPED);
    assert!(device.view_info(view.as_com_mut(),).into_result().is_err());
    device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    let (mut controller, factory) = resource_group(&mut device, RenderGroupLimits::default());
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

    device.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    let captured = device.block_snapshot(owner.as_com_ref()).unwrap();
    controller.close().into_result().unwrap();
    assert!(captured.admit().is_err());
    assert_eq!(device.block_snapshot(owner.as_com_ref()).unwrap().admit(), Err(NC_E_DROPPED));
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
    let (_controller, factory) = resource_group(&mut device, RenderGroupLimits::default());
    let (_other_controller, foreign) = resource_group(&mut other, RenderGroupLimits::default());
    let mut frame = device.begin_frame().into_result().unwrap();
    assert!(matches!(
        device.begin_view(frame.as_com_mut(), root(), foreign.as_com_ref()),
        ComResult::Err(RENDER_E_OWNER)
    ));
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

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
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(
        &mut device,
        RenderGroupLimits {
            frame_indices: 6,
            ..RenderGroupLimits::default()
        },
    );
    let pipeline = make_pipeline(&mut device, &factory, PROCEDURAL, Vec::new(), Vec::new(), Vec::new());
    let geometry = create_geometry(
        &mut device.encoder(),
        factory.as_com_ref(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[0; 10]),
                update: GpuBufferUpdate::Static,
            }),
            ranges: &[GpuDrawRange { first: 0, count: 10 }],
        },
    )
    .unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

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
        factory.as_com_ref(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[u16::MAX, 0, 1]),
                update: GpuBufferUpdate::Static,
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
        let (_controller, factory) = resource_group(&mut device, RenderGroupLimits::default());
        let pipeline = vertex_pipeline(&mut device, &factory);
        let vertices = positions(&mut device, &factory, floats(&[0.0; 9]));
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

        device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        let geometry = triangle(&mut device, &factory, &vertices);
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
        assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap().0, 0);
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
        let (_controller, factory) = resource_group(&mut device, RenderGroupLimits::default());
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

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
        let (_controller, factory) = resource_group(&mut device, RenderGroupLimits::default());
        let pipeline = paired_pipeline(&mut device, &factory, GpuStepMode::Instance { divisor: 1 }, 8);
        let vertices = positions(&mut device, &factory, floats(&[0.0; 9]));
        let count = if valid { 3 } else { 2 };
        let offsets = device
            .create_buffer(
                factory.as_com_ref(),
                GpuBufferDesc {
                    byte_len: u64::from(count) * 8,
                    usage: GpuBufferUsage::VERTEX,
                    update: GpuBufferUpdate::Dynamic,
                },
                neocogi_com_sdk::ComOption::None,
            )
            .into_result()
            .unwrap();
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

        device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        let geometry = triangle(&mut device, &factory, &vertices);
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
            let Command::Draw(draw) = &block.commands[1] else {
                panic!("generic instanced draw")
            };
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
    let (_controller, factory) = resource_group(&mut device, RenderGroupLimits::default());
    let pipeline = make_pipeline(
        &mut device,
        &factory,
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
    let vertices = positions(&mut device, &factory, floats(&[0.0; 9]));
    let mut texture = device
        .create_texture(
            factory.as_com_ref(),
            GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Streamed),
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    crate::gpu::testing::write_pixels(&mut device, texture.as_com_mut(), Rect { x: 0, y: 0, width: 1, height: 1 }, &[255; 4]).unwrap();
    let sampler = device.create_sampler(factory.as_com_ref(), GpuSamplerDesc::default()).into_result().unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    use crate::gpu::resource::VALIDATED;
    VALIDATED.set(0);
    let streams = [Some(GpuVertexStream {
        buffer: vertices.as_com_ref(),
        offset: 0,
        stride: 12,
        element_count: 3,
    })];
    let geometry = create_geometry(
        &mut device.encoder(),
        factory.as_com_ref(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &streams,
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[0, 1, 2]),
                update: GpuBufferUpdate::Dynamic,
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
            factory.as_com_ref(),
            GpuBufferDesc {
                byte_len: 272,
                usage: GpuBufferUsage::UNIFORM,
                update: GpuBufferUpdate::Streamed,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    crate::gpu::testing::write_buffer(&mut device, uniform.as_com_mut(), 256, &a).unwrap();
    device
        .bind_uniform_buffer(view.as_com_mut(), GpuShaderStage::Fragment, 0, uniform.as_com_ref(), 256, 16)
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
    crate::gpu::testing::write_buffer(&mut device, uniform.as_com_mut(), 256, &b).unwrap();
    device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1).into_result().unwrap();
    assert_eq!(VALIDATED.get(), 3);
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
    let block = device.block_snapshot(owner.as_com_ref()).unwrap();
    drop((uniform, texture, sampler, vertices, geometry, pipeline));
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    let [Command::Draw(first), Command::Draw(repeat), Command::Draw(last)] = &block.commands()[1..] else {
        panic!("expected three sampled draws after depth initialization")
    };
    {
        let blocks = [first, repeat, last].map(|draw| {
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
    let ranges = [first, repeat, last].map(|draw| &draw.uniforms[0].data);
    assert!(Rc::ptr_eq(&ranges[0].buffer, &ranges[1].buffer));
    assert!(!Rc::ptr_eq(&ranges[0].buffer, &ranges[2].buffer));
    for (data, expected) in ranges.into_iter().zip([&a, &a, &b]) {
        assert_eq!((data.offset(), data.byte_len()), (256, 16));
        assert_eq!(data.bytes(), expected);
    }
    assert_eq!(first.textures[0].texture.pixels().unwrap(), [255; 4]);
    assert_eq!(last.textures[0].texture.pixels().unwrap(), [0; 4]);
    drop((block, owner));
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap().0, 0);
    assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), 0);
}

/// Include the recorder and its implicit depth clear, measured independently of
/// the storage formula under test. Each trial gets a new group and frame.
#[test]
fn pending_draw_capacity_tracks_the_selected_binding_kinds() {
    use crate::gpu::testing::Backend;
    use std::mem::size_of;
    let mut device = new_device(ComArc::new(crate::render::compiler::CompilerObject::new(ShaderTarget::Wgsl).unwrap()));
    let baseline = {
        let (_controller, factory) = resource_group(&mut device, RenderGroupLimits::default());
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

        let pending = device.recording_usage(factory.as_com_ref()).unwrap().0;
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
        let draw = size_of::<Draw<Backend>>()
            + size_of::<VertexBinding<Backend>>()
            + usize::from(uniform) * size_of::<UniformBinding<Backend>>()
            + usize::from(sampled) * size_of::<SampledBinding<Backend>>()
            + usize::from(sampled) * size_of::<UniformBinding<Backend>>();
        let exact = baseline + draw as u64;
        for short in [false, true] {
            let (_controller, factory) = resource_group(
                &mut device,
                RenderGroupLimits {
                    pending_bytes: exact - u64::from(short),
                    ..Default::default()
                },
            );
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
                &factory,
                &code,
                vec![GpuVertexBufferLayout {
                    slot: 0,
                    stride: 12,
                    step: GpuStepMode::Vertex,
                }],
                vec![GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32, 3, GpuVertexConversion::Float)],
                bindings,
            );
            let vertices = positions(&mut device, &factory, vec![0; 36]);
            let mut frame = device.begin_frame().into_result().unwrap();
            let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();

            device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
            let geometry = triangle(&mut device, &factory, &vertices);
            let _uniform = uniform.then(|| crate::gpu::testing::bind_uniform(&mut device, factory.as_com_ref(), &mut view, stage, 0, &[0; 16]).unwrap());
            let _pair = sampled.then(|| {
                let texture = device
                    .create_texture(
                        factory.as_com_ref(),
                        GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Streamed),
                        neocogi_com_sdk::ComOption::None,
                    )
                    .into_result()
                    .unwrap();
                let sampler = device.create_sampler(factory.as_com_ref(), GpuSamplerDesc::default()).into_result().unwrap();
                device
                    .bind_texture(view.as_com_mut(), stage, 0, texture.as_com_ref(), Default::default(), sampler.as_com_ref())
                    .into_result()
                    .unwrap();
                (texture, sampler)
            });
            let pending = |device: &mut Fixture| device.recording_usage(factory.as_com_ref()).unwrap().0;
            assert_eq!(pending(&mut device), baseline);
            if short {
                assert_eq!(
                    device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1),
                    ComResult::Err(NC_E_OUT_OF_RANGE)
                );
                assert_eq!(device.end_view(view.as_com_mut(),), ComResult::Err(NC_E_OUT_OF_RANGE));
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
    for (short, update) in [true, false]
        .into_iter()
        .flat_map(|short| [GpuBufferUpdate::Static, GpuBufferUpdate::Dynamic, GpuBufferUpdate::Streamed].map(|update| (short, update)))
    {
        let mut device = new_device(ComArc::new(
            neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
        ));
        let (_controller, factory) = resource_group(&mut device, Default::default());
        let mut vertices = device
            .create_buffer(
                factory.as_com_ref(),
                GpuBufferDesc {
                    byte_len: 36,
                    usage: GpuBufferUsage::VERTEX,
                    update: GpuBufferUpdate::Streamed,
                },
                neocogi_com_sdk::ComOption::None,
            )
            .into_result()
            .unwrap();
        let streams = [Some(GpuVertexStream {
            buffer: vertices.as_com_ref(),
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
                    update,
                }),
                ranges: &ranges,
            }
        } else {
            GpuGeometryDesc {
                primitive: Default::default(),
                streams: &streams,
                indices: Some(GpuIndexDesc {
                    data: GpuIndexData::U32(&[0, 1, 2, 0, 2, 1]),
                    update,
                }),
                ranges: &ranges,
            }
        };
        VALIDATED.set(0);
        let mut geometry = create_geometry(&mut device.encoder(), factory.as_com_ref(), desc).unwrap();
        assert_eq!(VALIDATED.get(), 6);
        crate::gpu::testing::write_buffer(&mut device, vertices.as_com_mut(), 0, &floats(&[0.5])).unwrap();
        drop(vertices);
        assert_eq!(VALIDATED.get(), 6);
        let patch = |device: &mut Fixture, geometry: &mut ComBox<IGpuGeometryAbi>| {
            if short {
                device.update_indices_u16(geometry.as_com_mut(), NcCopyFromBufferOffset::new(3, &[1, 0, 2]))
            } else {
                device.update_indices_u32(geometry.as_com_mut(), NcCopyFromBufferOffset::new(3, &[1, 0, 2]))
            }
        };
        // Exercise preserving edits before capture and streamed replacement between draws.
        if update == GpuBufferUpdate::Dynamic {
            assert_eq!(patch(&mut device, &mut geometry), ComResult::Ok(()));
        }
        let initial = if update == GpuBufferUpdate::Dynamic { 9 } else { 6 };
        assert_eq!(VALIDATED.get(), initial);
        let pipeline = vertex_pipeline(&mut device, &factory);
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
        device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        for i in 0..1000 {
            device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), i % 3, 1).into_result().unwrap();
        }
        assert_eq!(VALIDATED.get(), initial);
        if update == GpuBufferUpdate::Static {
            assert_eq!(patch(&mut device, &mut geometry), ComResult::Err(RENDER_E_PERMISSION));
        } else if update == GpuBufferUpdate::Streamed {
            assert_eq!(patch(&mut device, &mut geometry), ComResult::Ok(()));
        }
        device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 1, 1).into_result().unwrap();
        assert_eq!(VALIDATED.get(), if update == GpuBufferUpdate::Static { 6 } else { 9 });
        drop(geometry);
        device.end_view(view.as_com_mut()).into_result().unwrap();
        let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
        device.end_frame(frame.as_com_mut()).into_result().unwrap();
        let block = device.block_snapshot(owner.as_com_ref()).unwrap();
        assert_eq!(block.commands.len(), 1002);
        let Command::Draw(a) = &block.commands[2] else { panic!("first version") };
        let Command::Draw(b) = &block.commands[1001] else { panic!("final version") };
        assert!(matches!(b.range, DrawRange::Indices { first: 3, count: 3, instances: 1 }));
        assert_eq!(&a.vertex_buffers[0].buffer.bytes.as_slice()[..4], &0.5f32.to_le_bytes());
        let a = &a.index.as_ref().unwrap().buffer;
        let b = &b.index.as_ref().unwrap().buffer;
        assert_eq!(Rc::ptr_eq(a, b), update != GpuBufferUpdate::Streamed);
        let encode = |indices: [u32; 6]| -> Vec<u8> {
            if short {
                indices.into_iter().flat_map(|i| (i as u16).to_le_bytes()).collect()
            } else {
                indices.into_iter().flat_map(u32::to_le_bytes).collect()
            }
        };
        let original = encode([0, 1, 2, 0, 2, 1]);
        let preserved = encode([0, 1, 2, 1, 0, 2]);
        let replaced = encode([0, 0, 0, 1, 0, 2]);
        let first = if update == GpuBufferUpdate::Dynamic { &preserved } else { &original };
        let last = if update == GpuBufferUpdate::Streamed { &replaced } else { first };
        assert_eq!(a.bytes.as_slice(), first);
        assert_eq!(b.bytes.as_slice(), last);
    }
}

/// Reuse the same sparse pipeline with the second attribute supplied either
/// per vertex or per instance. Reverse declaration order to exercise slot lookup.
fn paired_pipeline(device: &mut Fixture, factory: &ComArc<IRenderResourcesAbi>, step: GpuStepMode, stride: u32) -> ComBox<IGpuPipelineAbi> {
    paired_layout(device, factory, GpuStepMode::Vertex, step, stride, 0)
}

/// Choose each slot's step independently and slide the second attribute within its record.
fn paired_layout(
    device: &mut Fixture,
    factory: &ComArc<IRenderResourcesAbi>,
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
        factory,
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
    let (_owner, factory) = resource_group(&mut device, Default::default());
    let mut positions = device
        .create_buffer(
            factory.as_com_ref(),
            GpuBufferDesc {
                byte_len: 60,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Streamed,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let offsets = GpuBufferDesc {
        byte_len: 24,
        usage: GpuBufferUsage::VERTEX,
        update: GpuBufferUpdate::Static,
    };
    let mut first = device
        .create_buffer(
            factory.as_com_ref(),
            GpuBufferDesc {
                update: GpuBufferUpdate::Streamed,
                ..offsets
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let mut second = device
        .create_buffer(
            factory.as_com_ref(),
            GpuBufferDesc {
                update: GpuBufferUpdate::Dynamic,
                ..offsets
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let ranges = [GpuDrawRange { first: 0, count: 3 }, GpuDrawRange { first: 3, count: 0 }];
    VALIDATED.set(0);
    let mesh = create_geometry(
        &mut device.encoder(),
        factory.as_com_ref(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U32(&[0x00ff_ffff, 1, 2]),
                update: GpuBufferUpdate::Dynamic,
            }),
            ranges: &ranges,
        },
    )
    .unwrap();
    assert_eq!(VALIDATED.get(), 3);
    let pipeline = paired_layout(
        &mut device,
        &factory,
        GpuStepMode::Instance { divisor: 1 },
        GpuStepMode::Instance { divisor: 1 },
        8,
        0,
    );
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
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

    // Select new versions after binding. Only the draw freezes a stream.
    crate::gpu::testing::write_buffer(&mut device, positions.as_com_mut(), 24, &[7]).unwrap();
    crate::gpu::testing::write_buffer(&mut device, first.as_com_mut(), 8, &[3]).unwrap();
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
    crate::gpu::testing::write_buffer(&mut device, second.as_com_mut(), 0, &[9]).unwrap();
    device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 3).into_result().unwrap();
    assert_eq!(VALIDATED.get(), 3);
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    let block = device.block_snapshot(owner.as_com_ref()).unwrap();
    let [Command::Draw(a), Command::Draw(b)] = &block.commands()[1..] else {
        panic!("only the two nonempty draws should follow depth initialization")
    };
    let [a_position, b_position] = [a, b].map(|draw| draw.vertex_buffers.iter().find(|stream| stream.slot == 0).unwrap());
    let [a_offset, b_offset] = [a, b].map(|draw| draw.vertex_buffers.iter().find(|stream| stream.slot == 15).unwrap());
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
        let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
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
            let expired = device
                .create_buffer(
                    factory.as_com_ref(),
                    GpuBufferDesc {
                        update: GpuBufferUpdate::Dynamic,
                        ..offsets
                    },
                    neocogi_com_sdk::ComOption::None,
                )
                .into_result()
                .unwrap();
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
    let (_owner, factory) = resource_group(&mut device, Default::default());
    let mut v = device
        .create_buffer(
            factory.as_com_ref(),
            GpuBufferDesc {
                byte_len: 48,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Streamed,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let a = triangle(&mut device, &factory, &v);
    let mut streams = [None; 16];
    streams[0] = Some(GpuVertexStream {
        buffer: v.as_com_ref(),
        offset: 0,
        stride: 12,
        element_count: 4,
    });
    streams[15] = Some(GpuVertexStream {
        buffer: v.as_com_ref(),
        offset: 12,
        stride: 12,
        element_count: 3,
    });
    let b = create_geometry(
        &mut device.encoder(),
        factory.as_com_ref(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &streams,
            indices: None,
            ranges: &[GpuDrawRange { first: 0, count: 3 }],
        },
    )
    .unwrap();
    let ordinary = vertex_pipeline(&mut device, &factory);
    let instances = paired_pipeline(&mut device, &factory, GpuStepMode::Instance { divisor: 1 }, 12);
    let vertices = paired_pipeline(&mut device, &factory, GpuStepMode::Vertex, 12);
    let shifted = paired_layout(&mut device, &factory, GpuStepMode::Vertex, GpuStepMode::Vertex, 12, 4);
    let mismatch = paired_pipeline(&mut device, &factory, GpuStepMode::Vertex, 8);

    // Slot 15 belongs to the view for this pipeline. A valid instance binding
    // cannot make a second vertex stream at the same slot legal.
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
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
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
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
    crate::gpu::testing::write_buffer(&mut device, v.as_com_mut(), 12, &floats(&[0.5])).unwrap();
    device.draw_geometry(view.as_com_mut(), a.as_com_ref(), 0, 3).into_result().unwrap();
    let expired = v.as_com_ref().as_raw().object as usize;
    drop(v);
    let replacement = positions(&mut device, &factory, floats(&[1.0; 12]));
    device.reuse_buffer_address(expired, replacement.as_com_ref());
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
        let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
        device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        assert_eq!(device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 0), ComResult::Err(error));
        device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    }
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
    for (pipeline, mesh) in [(&ordinary, &a), (&vertices, &b), (&shifted, &b)] {
        device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1).into_result().unwrap();
    }
    drop((a, b));
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    let block = device.block_snapshot(owner.as_com_ref()).unwrap();
    let Command::Draw(draw) = &block.commands[2] else { panic!("paired streams") };
    assert_eq!(draw.vertex_buffers.len(), 2);
    let second = draw.vertex_buffers.iter().find(|binding| binding.slot == 15).unwrap();
    let Command::Draw(changed) = &block.commands[3] else {
        panic!("shifted attribute")
    };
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
    let (_owner, factory) = resource_group(&mut device, Default::default());
    let (_other, foreign) = resource_group(&mut device, Default::default());
    let pipeline = vertex_pipeline(&mut device, &factory);
    let v = positions(&mut device, &factory, floats(&[0.0; 9]));
    let good = triangle(&mut device, &factory, &v);
    let mismatch = create_geometry(
        &mut device.encoder(),
        factory.as_com_ref(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: None,
            ranges: &[GpuDrawRange { first: 0, count: 3 }],
        },
    )
    .unwrap();
    let other = create_geometry(
        &mut device.encoder(),
        foreign.as_com_ref(),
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
        let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
        device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        device
            .push_clip(view.as_com_mut(), Rect { x: 512, y: 512, width: 1, height: 1 })
            .into_result()
            .unwrap();
        assert_eq!(device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), ordinal, instances), result);
        assert_eq!(device.cancel_view(view.as_com_mut()), result);
        // Automatic depth initialization consumes the first draw and three elements.
        assert_eq!(device.render_state().audit_attempts(), (2, 3 + work));
        device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    }
}

impl<B: NativeResources> RenderState<B> {
    /// Read the sole group's cumulative debit even after a rejected command.
    pub(crate) fn audit_attempts(&self) -> (u32, u64) {
        let Recording::Recording { work, .. } = &self.recording else {
            panic!("expected an open frame")
        };
        assert_eq!(work.work.len(), 1);
        let budget = work.work.values().next().unwrap();
        (budget.draws, budget.elements)
    }
}

/// The recording did not retain the public handles. A map created after binding
/// must block draws through both retained geometry and weak instance slots.
#[test]
fn map_after_binding_excludes_geometry_and_instances() {
    for map_instance in [false, true] {
        let mut device = new_device(ComArc::new(
            neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
        ));
        let (_controller, factory) = resource_group(&mut device, RenderGroupLimits::default());
        let pipeline = paired_pipeline(&mut device, &factory, GpuStepMode::Instance { divisor: 1 }, 8);
        let mut vertices = positions(&mut device, &factory, floats(&[0.0; 9]));
        let mut instances = device
            .create_buffer(
                factory.as_com_ref(),
                GpuBufferDesc {
                    byte_len: 16,
                    usage: GpuBufferUsage::VERTEX,
                    update: GpuBufferUpdate::Dynamic,
                },
                neocogi_com_sdk::ComOption::None,
            )
            .into_result()
            .unwrap();
        let geometry = triangle(&mut device, &factory, &vertices);
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
        device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        device
            .bind_instance_buffer(
                view.as_com_mut(),
                15,
                instances.as_com_ref(),
                GpuVertexStreamInfo { offset: 0, stride: 8, element_count: 2 },
            )
            .into_result()
            .unwrap();
        let info = GpuMapInfo {
            offset: 1,
            byte_len: 1,
            mode: GpuMapMode::Read,
            invalidate: GpuInvalidate::Preserve,
            unsynchronized: false,
            explicit_flush: false,
        };
        let buffer = if map_instance { &mut instances } else { &mut vertices };
        let map = device.encoder().begin_map(buffer.as_com_mut(), info).into_result().unwrap();
        assert_eq!(
            device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1),
            ComResult::Err(RENDER_E_BUSY)
        );
        drop(map);
        assert_eq!(device.end_view(view.as_com_mut()), ComResult::Err(RENDER_E_BUSY));
        device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    }
}

/// Ten thousand draws reuse one compiled strip. Its command keeps its old
/// count even when a later edit joins the segments of the same geometry.
#[test]
fn strip_admission_charges_input_and_never_rechecks_indices() {
    let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let (_controller, factory) = resource_group(
        &mut device,
        RenderGroupLimits {
            // The automatic regional depth clear costs three vertices.
            frame_indices: 3 + 10001 * 8,
            ..Default::default()
        },
    );
    let primitive = GpuPrimitiveState {
        topology: GpuPrimitiveTopology::TriangleStrip,
        restart: true,
    };
    let pipeline = primitive_pipeline(&mut device, &factory, PROCEDURAL, vec![], vec![], vec![], primitive);
    VALIDATED.set(0);
    let mut mesh = create_geometry(
        &mut device.encoder(),
        factory.as_com_ref(),
        GpuGeometryDesc {
            streams: &[],
            primitive,
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U8(&[0, 1, 2, 3, 255, 4, 5, 6]),
                update: GpuBufferUpdate::Dynamic,
            }),
            ranges: &[GpuDrawRange { first: 0, count: 8 }],
        },
    )
    .unwrap();
    assert_eq!(VALIDATED.get(), 8);
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    for _ in 0..10000 {
        device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1).into_result().unwrap();
    }
    assert_eq!(VALIDATED.get(), 8);
    device
        .update_indices_u8(mesh.as_com_mut(), NcCopyFromBufferOffset::new(4, &[2]))
        .into_result()
        .unwrap();
    device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1).into_result().unwrap();
    assert_eq!(VALIDATED.get(), 9);
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    drop(mesh);
    let block = device.block_snapshot(owner.as_com_ref()).unwrap();
    let Command::Draw(a) = &block.commands[1] else { panic!() };
    let Command::Draw(b) = block.commands.last().unwrap() else { panic!() };
    assert!(matches!(a.range, DrawRange::Indices { count: 9, .. }));
    assert!(matches!(b.range, DrawRange::Indices { count: 18, .. }));
    assert_ne!(a.index.as_ref().unwrap().buffer.key, b.index.as_ref().unwrap().buffer.key);
}

/// Reuse the ramp by complete input range. Changing first must also change
/// the generated vertex IDs. Direct draws reject a restart-enabled pipeline.
#[test]
fn procedural_fans_preserve_first_and_reject_mismatched_assembly() {
    let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let (_controller, factory) = resource_group(&mut device, Default::default());
    let primitive = GpuPrimitiveState {
        topology: GpuPrimitiveTopology::TriangleFan,
        restart: false,
    };
    let pipeline = primitive_pipeline(&mut device, &factory, PROCEDURAL, vec![], vec![], vec![], primitive);
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    for first in [7, 7, 9] {
        device.draw(view.as_com_mut(), 4, 2, first).into_result().unwrap();
    }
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
        factory.as_com_ref(),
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
        let other = primitive_pipeline(&mut device, &factory, PROCEDURAL, vec![], vec![], vec![], state);
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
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
    let (_controller, factory) = resource_group(&mut device, Default::default());
    let v = positions(&mut device, &factory, floats(&[1.0; 3]));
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
        &factory,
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
        factory.as_com_ref(),
        GpuGeometryDesc {
            primitive,
            streams: &[],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U8(&[0, 1, 255, 255, 255]),
                update: GpuBufferUpdate::Static,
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
        let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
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
    let (_controller, factory) = resource_group(&mut device, Default::default());
    let code = r#"(module
        (vertex vs ((position vec3 (location 0)) (d vec2 (location 1))) (returns vec4 (builtin position))
          (return (vec4 (+ (. position xy) d) (. position z) 1.0)))
        (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))"#;
    let pipeline = make_pipeline(
        &mut device,
        &factory,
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
            factory.as_com_ref(),
            GpuBufferDesc {
                usage: GpuBufferUsage::VERTEX,
                byte_len: 38,
                update: GpuBufferUpdate::Dynamic,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    crate::gpu::testing::write_buffer(&mut device, data.as_com_mut(), 1, &[1, 2, 255, 3, 4, 255, 5, 6, 255, 7, 8, 255]).unwrap();
    let mesh = create_geometry(
        &mut device.encoder(),
        factory.as_com_ref(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[Some(GpuVertexStream {
                buffer: data.as_com_ref(),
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
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let account = device.domain(factory.as_com_ref()).unwrap().account.clone();
    let span = GpuVertexStreamInfo { offset: 1, stride: 3, element_count: 3 };
    device
        .bind_instance_buffer(view.as_com_mut(), 1, data.as_com_ref(), span)
        .into_result()
        .unwrap();
    let before = account.live_bytes();
    device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 0).into_result().unwrap();
    assert_eq!(account.live_bytes(), before);
    for n in [1, 5, 4] {
        device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, n).into_result().unwrap();
    }
    assert_eq!(account.live_bytes() - before, 36 + 8 + if DIRECT_INSTANCE { 24 } else { 40 });
    device
        .bind_instance_buffer(view.as_com_mut(), 1, data.as_com_ref(), GpuVertexStreamInfo { offset: 4, ..span })
        .into_result()
        .unwrap();
    device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 5).into_result().unwrap();
    let charged = account.live_bytes();
    crate::gpu::testing::write_buffer(&mut device, data.as_com_mut(), 4, &[9]).unwrap();
    // Neither the cache nor the converted draws pin the logical upload slot.
    assert_eq!(account.live_bytes(), charged);
    device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 5).into_result().unwrap();
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    let block = device.block_snapshot(owner.as_com_ref()).unwrap();
    let draws: Vec<_> = block
        .commands()
        .iter()
        .filter_map(|c| match c {
            Command::Draw(d) => Some(d),
            _ => None,
        })
        .collect();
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
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    device
        .bind_instance_buffer(view.as_com_mut(), 1, data.as_com_ref(), span)
        .into_result()
        .unwrap();
    assert_eq!(
        device.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 7).into_result(),
        Err(NC_E_OUT_OF_RANGE)
    );
    device.abort_frame(frame.as_com_mut()).into_result().unwrap();
}

/// Keep the pipeline and mesh live. Retiring a converted draw must leave
/// room for unrelated bytes immediately after each successful source edit.
#[test]
fn failed_conversion_and_replaced_revisions_release_the_cache_budget() {
    use GpuBufferUpdate as U;
    for update in [U::Dynamic, U::Streamed, U::Device] {
        let mut device = new_device(ComArc::new(
            neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
        ));
        let controller = device
            .group(
                RenderGroupLimits {
                    live_bytes: 65536,
                    transfer_bytes: 1,
                    ..Default::default()
                },
                RenderGroupPermissions {
                    allow_transfers: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let factory = controller.resources().into_result().unwrap();
        let pipeline = paired_pipeline(&mut device, &factory, GpuStepMode::Instance { divisor: 1 }, 8);
        let usage = if update == U::Device {
            GpuBufferUsage::VERTEX | GpuBufferUsage::COPY_DST
        } else {
            GpuBufferUsage::VERTEX
        };
        let mut buffer = device
            .create_buffer(
                factory.as_com_ref(),
                GpuBufferDesc { byte_len: 37, usage, update },
                neocogi_com_sdk::ComOption::None,
            )
            .into_result()
            .unwrap();
        let source = device
            .create_buffer(
                factory.as_com_ref(),
                GpuBufferDesc {
                    byte_len: 1,
                    usage: GpuBufferUsage::COPY_SRC,
                    update: U::Dynamic,
                },
                neocogi_com_sdk::ComOption::None,
            )
            .into_result()
            .unwrap();
        let mesh = create_geometry(
            &mut device.encoder(),
            factory.as_com_ref(),
            GpuGeometryDesc {
                primitive: Default::default(),
                streams: &[Some(GpuVertexStream {
                    buffer: buffer.as_com_ref(),
                    offset: 1,
                    stride: 12,
                    element_count: 3,
                })],
                indices: None,
                ranges: &[GpuDrawRange { first: 0, count: 3 }],
            },
        )
        .unwrap();
        let account = device.domain(factory.as_com_ref()).unwrap().account.clone();
        let baseline = account.live_bytes();
        let draw = |device: &mut Fixture, buffer: &ComBox<IGpuBufferAbi>, expected: Result<(), NcStatus>| {
            let mut frame = device.begin_frame().into_result().unwrap();
            let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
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
        draw(&mut device, &buffer, Err(NC_E_OUT_OF_RANGE));
        assert_eq!(account.remaining_bytes(), 8);
        drop(positions(&mut device, &factory, vec![0; 8]));
        drop(limit);
        assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), baseline);

        for n in 0..9u8 {
            draw(&mut device, &buffer, Ok(()));
            assert_eq!(account.live_bytes(), baseline + 44);
            if update == U::Device {
                let work = device
                    .transfer()
                    .copy_buffer_result(
                        source.as_com_ref(),
                        buffer.as_com_mut(),
                        GpuBufferCopy {
                            src_offset: 0,
                            dst_offset: 1,
                            byte_len: 1,
                        },
                    )
                    .into_result()
                    .unwrap();
                assert_eq!(work.status().into_result(), Ok(neocogi_com_sdk::NC_OK.code()));
                let mut queue = device.completion();
                for _ in 0..2 {
                    if queue.poll(work.as_com_ref()).into_result().unwrap() == GpuCompletion::Complete {
                        break;
                    }
                }
            } else if n % 2 == 0 {
                crate::gpu::testing::write_buffer(&mut device, buffer.as_com_mut(), 1, &[n]).unwrap();
            } else {
                let mut mapping = device.encoder();
                let mut map = mapping
                    .begin_map(
                        buffer.as_com_mut(),
                        GpuMapInfo {
                            offset: 1,
                            byte_len: 1,
                            mode: GpuMapMode::Write,
                            invalidate: GpuInvalidate::Preserve,
                            explicit_flush: false,
                            unsynchronized: false,
                        },
                    )
                    .into_result()
                    .unwrap();
                mapping.write_map(map.as_com_mut(), NcCopyFromBufferOffset::new(0, &[n])).into_result().unwrap();
                mapping.end_map(map.as_com_mut()).into_result().unwrap();
            }
            assert_eq!(account.live_bytes(), baseline, "{update:?} iteration {n}");
            // Use every remaining byte without another draw to force eviction.
            let free = account.remaining_bytes();
            drop(positions(&mut device, &factory, vec![0; free as usize]));
            assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), baseline);
        }
        draw(&mut device, &buffer, Ok(()));
        drop(mesh);
        drop(buffer);
        assert!(device.live_bytes(factory.as_com_ref()).unwrap() < baseline);
    }
}

/// A failed command rejects the current view. Use a fresh frame per
/// rejection so every boundary reaches its own class and stage check.
#[test]
fn first_missing_binding_in_each_stage_is_rejected() {
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&mut device, RenderGroupLimits::default());
    let limits = device.capabilities().into_result().unwrap().limits().into_result().unwrap();
    let texture = device
        .create_texture(
            factory.as_com_ref(),
            GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Dynamic),
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let sampler = device.create_sampler(factory.as_com_ref(), GpuSamplerDesc::default()).into_result().unwrap();
    for stage in [GpuShaderStage::Vertex, GpuShaderStage::Fragment] {
        for sampled in [true, false] {
            let mut frame = device.begin_frame().into_result().unwrap();
            let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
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
                let buffer = crate::gpu::testing::bind_uniform(&mut device, factory.as_com_ref(), &mut view, stage, last, &[0; 16]).unwrap();
                device.bind_uniform_buffer(view.as_com_mut(), stage, last + 1, buffer.as_com_ref(), 0, 16)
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
    let (_controller, factory) = resource_group(&mut device, RenderGroupLimits::default());
    let default = GpuSamplerDesc::default();
    let mut create = |desc| device.create_sampler(factory.as_com_ref(), desc).into_result().map(drop);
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
    let (_controller, factory) = resource_group(&mut device, RenderGroupLimits::default());
    let texture = device
        .create_texture(
            factory.as_com_ref(),
            GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, format, GpuBufferUpdate::Dynamic),
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
    let sampler = device.create_sampler(factory.as_com_ref(), state).into_result().unwrap();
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
    let (_controller, factory) = resource_group(&mut device, RenderGroupLimits::default());
    let desc = GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Dynamic);
    let texture = device
        .create_texture(factory.as_com_ref(), desc, neocogi_com_sdk::ComOption::None)
        .into_result()
        .unwrap();
    let sampler = device.create_sampler(factory.as_com_ref(), GpuSamplerDesc::default()).into_result().unwrap();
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
        let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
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
    let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let limits = RenderGroupLimits {
        live_bytes: 1 << 20,
        ..Default::default()
    };
    let (_controller, factory) = resource_group(&mut device, limits);
    let stage = GpuShaderStage::Fragment;
    let pipeline = make_pipeline(
        &mut device,
        &factory,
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
        ..GpuTextureDesc::sampled_2d(Size { width: 2, height: 2 }, format, GpuBufferUpdate::Dynamic)
    };
    let texture = device
        .create_texture(factory.as_com_ref(), desc, neocogi_com_sdk::ComOption::None)
        .into_result()
        .unwrap();
    let sampler = device.create_sampler(factory.as_com_ref(), GpuSamplerDesc::default()).into_result().unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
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
    let used = device.live_bytes(factory.as_com_ref()).unwrap();
    let temporary = positions(&mut device, &factory, vec![0; (limits.live_bytes - used) as usize]);
    assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), limits.live_bytes);
    drop(temporary);
    device.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), used + reservation + metadata::BYTES as u64);
    device.cancel_view(view.as_com_mut()).into_result().unwrap();
    assert_eq!(device.live_bytes(factory.as_com_ref()).unwrap(), used);
}

/// Bind once, then change only the pipeline. A previously valid integer
/// binding cannot satisfy the other signedness, even with zero instances.
#[test]
fn integer_texture_bindings_follow_pipeline_switches() {
    let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let (_controller, factory) = resource_group(&mut device, Default::default());
    let stage = GpuShaderStage::Fragment;
    let mut pipeline = |word: &str, sample| {
        make_pipeline(
            &mut device,
            &factory,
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
    let sampler = device.create_sampler(factory.as_com_ref(), Default::default()).into_result().unwrap();
    for (format, first, second) in [(GpuTextureFormat::R8Sint, &signed, &unsigned), (GpuTextureFormat::R8Uint, &unsigned, &signed)] {
        let desc = GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, format, GpuBufferUpdate::Dynamic);
        let texture = device
            .create_texture(factory.as_com_ref(), desc, neocogi_com_sdk::ComOption::None)
            .into_result()
            .unwrap();
        for instances in [0, 1] {
            let mut frame = device.begin_frame().into_result().unwrap();
            let mut view = device.begin_view(frame.as_com_mut(), root(), factory.as_com_ref()).into_result().unwrap();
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
    let mut device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let visibility = GpuQuery::AnySamplesPassed;
    let conservative = GpuQuery::AnySamplesPassedConservative;
    let count = GpuQuery::PrimitivesWritten;
    for case in 0..13 {
        let group = device
            .group(
                RenderGroupLimits {
                    query_count: if case == 1 { 0 } else { 2 },
                    ..Default::default()
                },
                RenderGroupPermissions {
                    allow_queries: case != 0,
                    ..Default::default()
                },
            )
            .unwrap();
        let resources = group.resources().into_result().unwrap();
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), root(), resources.as_com_ref()).into_result().unwrap();
        let first = device
            .begin_query(view.as_com_mut(), if case == 2 { GpuQuery(255) } else { visibility })
            .into_result();
        if case == 2 {
            assert_eq!(first, Err(neocogi_com_sdk::NC_E_INVALID_TAG));
        } else if case < 2 {
            assert_eq!(first, Err([RENDER_E_PERMISSION, NC_E_OUT_OF_RANGE][case]));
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
        assert_eq!(device.recording_usage(resources.as_com_ref()).unwrap(), (0, 0));
    }
}
