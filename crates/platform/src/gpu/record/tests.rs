//! Actual generated recorder ABI tests cover admission, revocation, ordering and immutable draws.
use super::*;
use crate::gpu::testing::device as new_device;
type GpuDevice = crate::gpu::GpuDevice<crate::gpu::testing::Backend>;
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
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, RenderGroupLimits::default());
    let mut frame = device.broker().begin_frame().into_result().unwrap();
    let mut session = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
    let mut view = session.view().into_result().unwrap();
    view.clear_color(0xff112233).into_result().unwrap();
    let pending = device.recording_usage(factory.as_com_ref()).unwrap().0;
    assert!(pending > 0);
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap().1, 1);
    drop(view);
    assert_eq!(session.state().into_result().unwrap(), RenderViewState::Recording);
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (pending, 0));
    assert_eq!(session.view().into_result().err(), Some(RENDER_E_STATE));
    assert_eq!(frame.finish(), ComResult::Err(RENDER_E_STATE));
    session.expire().into_result().unwrap();
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (0, 0));
    frame.finish().into_result().unwrap();
}

/// The first command error survives both explicit cancellation and view handle destruction.
#[test]
fn cancel_and_drop_preserve_rejection_and_its_first_status() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, RenderGroupLimits::default());
    let mut frame = device.broker().begin_frame().into_result().unwrap();
    let mut session = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
    let mut view = session.view().into_result().unwrap();
    view.clear_color(0xff112233).into_result().unwrap();
    assert_eq!(view.clear_depth(f32::NAN), ComResult::Err(NC_E_INVALID_ARG));
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap().0, 0);
    view.cancel().into_result().unwrap();
    view.cancel().into_result().unwrap();
    assert_eq!(session.state().into_result().unwrap(), RenderViewState::Rejected);
    assert_eq!(view.clear_color(0), ComResult::Err(NC_E_INVALID_ARG));
    assert_eq!(view.finish(), ComResult::Err(NC_E_INVALID_ARG));
    drop(view);
    assert_eq!(session.state().into_result().unwrap(), RenderViewState::Rejected);
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (0, 0));
    assert_eq!(frame.finish(), ComResult::Err(RENDER_E_STATE));
    frame.abort().into_result().unwrap();
    assert_eq!(session.state().into_result().unwrap(), RenderViewState::Expired);
}

/// Healthy cancellation releases payload immediately and is the only view abandonment success.
#[test]
fn healthy_cancel_is_idempotent_and_finish_survives_view_handle_drop() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, RenderGroupLimits::default());
    let mut frame = device.broker().begin_frame().into_result().unwrap();
    let mut session = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
    let mut view = session.view().into_result().unwrap();
    view.clear_color(0xff112233).into_result().unwrap();
    view.cancel().into_result().unwrap();
    view.cancel().into_result().unwrap();
    assert_eq!(session.state().into_result().unwrap(), RenderViewState::Cancelled);
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap().0, 0);
    drop(view);
    frame.finish().into_result().unwrap();
    let mut frame = device.broker().begin_frame().into_result().unwrap();
    let mut session = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
    let mut view = session.view().into_result().unwrap();
    view.finish().into_result().unwrap();
    view.cancel().into_result().unwrap();
    drop(view);
    assert_eq!(session.state().into_result().unwrap(), RenderViewState::Committed);
    let block = session.take_block().into_result().unwrap();
    assert_eq!(session.take_block().into_result().err(), Some(RENDER_E_STATE));
    frame.finish().into_result().unwrap();
    drop(block);
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (0, 0));
}
/// Retains the host controller while callers share a restricted factory.
fn resource_group(device: &GpuDevice, limits: RenderGroupLimits) -> (ComBox<IRenderResourceGroupAbi>, ComArc<IRenderResourcesAbi>) {
    let controller = device
        .create_group(
            limits,
            device.surface_target(neocogi_platform::render::abi::RenderSurfaceKind::Framebuffer).unwrap(),
            neocogi_platform::render::abi::RenderGroupPermissions::default(),
        )
        .unwrap();
    let factory = controller.resources().into_result().unwrap();
    (controller, factory)
}
/// Publishes GPU bytes through the actual resource factory ABI.
fn buffer(factory: &ComArc<IRenderResourcesAbi>, role: GpuBufferRole, data: Vec<u8>) -> ComBox<IGpuBufferAbi> {
    let len = data.len();
    factory
        .create_static_buffer(GpuBufferDesc::linear(role, len as u64).unwrap(), bytes(data).as_com_ref())
        .into_result()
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
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let color_only = device
        .create_group(
            RenderGroupLimits::default(),
            device.surface_target(neocogi_platform::render::abi::RenderSurfaceKind::Framebuffer).unwrap(),
            neocogi_platform::render::abi::RenderGroupPermissions {
                clear_color: true,
                write_color: true,
                write_resources: true,
                import_images: true,
                ..neocogi_platform::render::abi::RenderGroupPermissions::none()
            },
        )
        .unwrap();
    let depth_enabled = device
        .create_group(
            RenderGroupLimits::default(),
            device.surface_target(neocogi_platform::render::abi::RenderSurfaceKind::Framebuffer).unwrap(),
            neocogi_platform::render::abi::RenderGroupPermissions::default(),
        )
        .unwrap();
    for (controller, initialize_depth) in [(&color_only, false), (&depth_enabled, true)] {
        let resources = controller.resources().into_result().unwrap();
        assert!(resources.query::<IRenderHostAbi>().is_err());
        let mut frame = device.broker().begin_frame().into_result().unwrap();
        let mut session = frame.begin_view(root(), resources.as_com_ref()).into_result().unwrap();
        session.view().into_result().unwrap().finish().into_result().unwrap();
        let owner = session.take_block().into_result().unwrap();
        let block = device.block_snapshot(owner.as_com_ref()).unwrap();
        assert_eq!(block.domain.permissions.initialize_depth, initialize_depth);
        if initialize_depth {
            assert!(matches!(block.commands.as_slice(), [Command::ClearDepth { depth: 1.0, .. }]));
        } else {
            assert!(block.commands.is_empty());
        }
        frame.finish().into_result().unwrap();
    }
    let resources = color_only.resources().into_result().unwrap();
    let mut frame = device.broker().begin_frame().into_result().unwrap();
    let mut session = frame.begin_view(root(), resources.as_com_ref()).into_result().unwrap();
    assert_eq!(session.view().into_result().unwrap().clear_depth(1.0), ComResult::Err(RENDER_E_PERMISSION));
    assert!(session.take_block().into_result().is_err());
}

/// A color-only group cannot test or write depth even when its framebuffer target has a depth attachment.
#[test]
fn color_only_group_pipeline_admission_excludes_depth_state() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let controller = device
        .create_group(
            RenderGroupLimits::default(),
            device.surface_target(neocogi_platform::render::abi::RenderSurfaceKind::Framebuffer).unwrap(),
            neocogi_platform::render::abi::RenderGroupPermissions {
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
    let vs = resources
        .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fs = resources
        .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    for state in [
        GpuPipelineInfo { depth_write: true, ..Default::default() },
        GpuPipelineInfo {
            depth_compare: GpuCompare::LessEqual,
            ..Default::default()
        },
    ] {
        let desc = crate::gpu::source::PipelineDesc { state, ..Default::default() }.source().unwrap();
        assert!(matches!(
            resources.create_pipeline(desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref()),
            ComResult::Err(RENDER_E_PERMISSION)
        ));
    }
    let desc = crate::gpu::source::PipelineDesc::default().source().unwrap();
    assert!(
        resources
            .create_pipeline(desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
            .into_result()
            .is_ok()
    );
}

/// Pipeline construction captures shader artifacts while the public shader owners are local.
fn make_pipeline(
    factory: &ComArc<IRenderResourcesAbi>,
    code: &str,
    layouts: Vec<GpuVertexBufferLayout>,
    attributes: Vec<GpuVertexAttribute>,
    bindings: Vec<GpuShaderBinding>,
) -> ComBox<IGpuPipelineAbi> {
    let source = bytes(code.as_bytes().to_vec());
    let vertex = factory
        .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fragment = factory
        .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    let info = GpuPipelineInfo {
        vertex_buffer_count: layouts.len() as u32,
        attribute_count: attributes.len() as u32,
        binding_count: bindings.len() as u32,
        ..GpuPipelineInfo::default()
    };
    let source: ComArc<IGpuPipelineSourceAbi> = ComArc::new(PipelineSource { info, layouts, attributes, bindings });
    factory
        .create_pipeline(source.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
        .into_result()
        .unwrap()
}
/// Standard float3 test layout, still owned entirely by the test fixture.
fn vertex_pipeline(factory: &ComArc<IRenderResourcesAbi>) -> ComBox<IGpuPipelineAbi> {
    make_pipeline(
        factory,
        VERTICES,
        vec![GpuVertexBufferLayout {
            slot: 0,
            stride: 12,
            step: GpuStepMode::Vertex,
        }],
        vec![GpuVertexAttribute {
            location: 0,
            slot: 0,
            format: GpuVertexFormat::Float32x3,
            offset: 0,
        }],
        Vec::new(),
    )
}

/// Captured data survives resource owner removal and a successfully finished CPU frame.
#[test]
fn draws_snapshot_versions_in_order_and_finished_owner_drop_preserves_the_block() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, RenderGroupLimits::default());
    let pipeline = vertex_pipeline(&factory);
    let mut vertices = factory.create_streamed_buffer(GpuBufferDesc::Vertex { byte_len: 36 }).into_result().unwrap();
    let broker = device.broker();
    let mut frame = broker.begin_frame().into_result().unwrap();
    let mut session = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
    let mut view = session.view().into_result().unwrap();
    view.bind_pipeline(pipeline.as_com_ref()).into_result().unwrap();
    view.bind_vertex_buffer(0, vertices.as_com_ref(), 0).into_result().unwrap();
    view.draw(3, 1, 0).into_result().unwrap();
    let replacement = floats(&[0.25]);
    crate::gpu::testing::write_buffer(vertices.as_com_mut(), 0, &replacement).unwrap();
    view.draw(3, 1, 0).into_result().unwrap();
    view.finish().into_result().unwrap();
    assert_eq!(session.state().into_result().unwrap(), RenderViewState::Committed);
    drop(view);
    drop(vertices);
    drop(pipeline);
    assert!(frame.finish().into_result().is_err()); // The host still needs to take the sealed block.
    let owner = session.take_block().into_result().unwrap();
    assert!(session.take_block().into_result().is_err());
    frame.finish().into_result().unwrap();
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
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, RenderGroupLimits::default());
    let mut frame = device.broker().begin_frame().into_result().unwrap();
    let mut session = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
    let mut view = session.view().into_result().unwrap();
    view.clear_color(0xffabcdef).into_result().unwrap();
    view.finish().into_result().unwrap();
    let owner = session.take_block().into_result().unwrap();
    frame.finish().into_result().unwrap();
    let block = device.block_snapshot(owner.as_com_ref()).unwrap();
    let charges = block.retain_capacity();
    let before = device.recording_usage(factory.as_com_ref()).unwrap().0;
    assert!(before > 0);
    let retained = charges.clone();
    drop((block, owner, view, session, frame, charges));
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (before, 0));
    drop(retained);
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (0, 0));
}

/// A binding holds a weak reference. Dropping the owner before drawing makes the draw fail.
#[test]
fn weak_bindings_do_not_keep_resource_owners_alive() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, RenderGroupLimits::default());
    let pipeline = vertex_pipeline(&factory);
    let vertices = buffer(&factory, GpuBufferRole::Vertex, floats(&[0.0; 9]));
    let mut frame = device.broker().begin_frame().into_result().unwrap();
    let mut session = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
    let mut view = session.view().into_result().unwrap();
    view.bind_pipeline(pipeline.as_com_ref()).into_result().unwrap();
    view.bind_vertex_buffer(0, vertices.as_com_ref(), 0).into_result().unwrap();
    drop(vertices);
    // A later registration must not revive an expired binding, even on address reuse.
    let _replacement = buffer(&factory, GpuBufferRole::Vertex, floats(&[0.0; 9]));
    assert!(matches!(view.draw(3, 1, 0), ComResult::Err(NC_E_DROPPED)));
    assert_eq!(session.state().into_result().unwrap(), RenderViewState::Rejected);
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap().0, 0);
    assert!(view.finish().into_result().is_err());
    view.cancel().into_result().unwrap();
    assert_eq!(frame.finish(), ComResult::Err(RENDER_E_STATE));
    frame.abort().into_result().unwrap();
}

/// Session expiry releases command storage. Only dropping a handle frees its view slot.
#[test]
fn expired_view_handles_count_against_the_limit_until_dropped() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(
        &device,
        RenderGroupLimits {
            live_views: 2,
            ..RenderGroupLimits::default()
        },
    );
    let broker = device.broker();
    let mut retained = Vec::new();
    for expected in 1..=2 {
        let mut frame = broker.begin_frame().into_result().unwrap();
        let mut session = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
        let mut view = session.view().into_result().unwrap();
        view.clear_color(0xff123456).into_result().unwrap();
        assert!(device.recording_usage(factory.as_com_ref()).unwrap().0 > 0);
        drop(session);
        frame.finish().into_result().unwrap();
        assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (0, expected));
        assert!(matches!(view.clear_color(0), ComResult::Err(RENDER_E_EXPIRED)));
        retained.push(view);
    }
    let mut frame = broker.begin_frame().into_result().unwrap();
    let mut session = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
    let pending = device.recording_usage(factory.as_com_ref()).unwrap().0;
    assert!(pending > 0);
    assert!(matches!(session.view(), ComResult::Err(NC_E_OUT_OF_RANGE)));

    // Cancelling an expired handle leaves both slots occupied. Dropping it frees just one.
    let mut stale = retained.pop().unwrap();
    assert_eq!(stale.reset(), ComResult::Err(RENDER_E_EXPIRED));
    stale.cancel().into_result().unwrap();
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (pending, 2));
    drop(stale);
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (pending, 1));

    // The failed reservation did not consume this session's one opportunity to issue a handle.
    let mut view = session.view().into_result().unwrap();
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (pending, 2));
    view.cancel().into_result().unwrap();
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (0, 2));
    frame.finish().into_result().unwrap();
    drop(view);
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (0, 1));
    drop(retained);
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap(), (0, 0));
}

/// Abandoned CPU traversals restore admission without needing a native render call.
#[test]
fn frame_drop_aborts_pending_work_and_old_finished_drop_cannot_abort_a_new_frame() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, RenderGroupLimits::default());
    let broker = device.broker();
    let mut first = broker.begin_frame().into_result().unwrap();
    assert!(broker.begin_frame().into_result().is_err());
    let mut session = first.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
    let mut view = session.view().into_result().unwrap();
    first.abort().into_result().unwrap();
    assert!(view.info().into_result().is_err());
    assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap().0, 0);
    let mut next = broker.begin_frame().into_result().unwrap();
    drop(first); // Must not reset the next frame's active flag.
    assert!(broker.begin_frame().into_result().is_err());
    next.finish().into_result().unwrap();
    let mut final_frame = broker.begin_frame().into_result().unwrap();
    let mut session = final_frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
    let mut final_view = session.view().into_result().unwrap();
    drop(final_frame);
    assert!(matches!(final_view.clear_color(0), ComResult::Err(RENDER_E_EXPIRED)));
    assert!(view.finish().into_result().is_err());
}

/// Attempts span sessions, including cancelled/empty work and automatic regional depth setup.
#[test]
fn attempted_work_counts_across_cancellations_and_sequential_views() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(
        &device,
        RenderGroupLimits {
            frame_draws: 3,
            ..RenderGroupLimits::default()
        },
    );
    let broker = device.broker();
    let mut frame = broker.begin_frame().into_result().unwrap();
    let mut first = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
    let mut a = first.view().into_result().unwrap();
    a.clear_color(0).into_result().unwrap(); // Root init + clear = 2 attempts.
    a.cancel().into_result().unwrap();
    let mut second = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap(); // Third attempt.
    let mut b = second.view().into_result().unwrap();
    assert!(matches!(b.clear_depth(0.25), ComResult::Err(NC_E_OUT_OF_RANGE)));
    b.cancel().into_result().unwrap();
    assert!(frame.begin_view(root(), factory.as_com_ref()).into_result().is_err());
    frame.abort().into_result().unwrap();
    let mut next = broker.begin_frame().into_result().unwrap();
    let mut session = next.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
    let mut view = session.view().into_result().unwrap();
    view.clear_depth(0.25).into_result().unwrap();
    view.cancel().into_result().unwrap();
    next.finish().into_result().unwrap();
}

/// Explicit nested depth/color clears carry their bounded target rectangles and exact values.
#[test]
fn scoped_clears_flatten_clips_and_reset_does_not_clear_attachment_depth() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, RenderGroupLimits::default());
    let mut frame = device.broker().begin_frame().into_result().unwrap();
    let mut session = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
    let mut view = session.view().into_result().unwrap();
    view.push_view(Rect { x: 20, y: 10, width: 50, height: 40 }).into_result().unwrap();
    view.push_clip(Rect {
        x: -1000,
        y: -1000,
        width: i32::MAX,
        height: i32::MAX,
    })
    .into_result()
    .unwrap();
    view.clear_color(0xff332211).into_result().unwrap();
    view.clear_depth(0.25).into_result().unwrap();
    view.reset().into_result().unwrap();
    view.finish().into_result().unwrap();
    let owner = session.take_block().into_result().unwrap();
    frame.finish().into_result().unwrap();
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
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (mut controller, factory) = resource_group(&device, RenderGroupLimits::default());
    let account = device.domain(factory.as_com_ref()).unwrap().account.clone();
    let mut frame = device.broker().begin_frame().into_result().unwrap();
    let mut session = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
    let mut view = session.view().into_result().unwrap();
    view.clear_color(0xff123456).into_result().unwrap();
    view.finish().into_result().unwrap();
    controller.close().into_result().unwrap();
    assert_eq!(account.pending_bytes(), 0);
    assert_eq!(session.state().into_result().unwrap(), RenderViewState::Expired);
    assert!(session.take_block().into_result().is_err());
    assert!(view.info().into_result().is_err());
    frame.abort().into_result().unwrap();
    let (mut controller, factory) = resource_group(&device, RenderGroupLimits::default());
    let mut frame = device.broker().begin_frame().into_result().unwrap();
    let mut session = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
    let mut view = session.view().into_result().unwrap();
    view.finish().into_result().unwrap();
    let owner = session.take_block().into_result().unwrap();
    frame.finish().into_result().unwrap();
    let captured = device.block_snapshot(owner.as_com_ref()).unwrap();
    controller.close().into_result().unwrap();
    assert!(captured.admit().is_err());
    assert!(device.block_snapshot(owner.as_com_ref()).is_err());
}

/// Runtime authority is object identity, not interface compatibility or a guessed owner number.
#[test]
fn other_device_blocks_factories_and_client_qi_cannot_recover_host_authority() {
    #[com_object(persist = false, interfaces(IRenderViewBlock), ownership = exclusive)]
    /// Correct interface, no registered renderer provenance.
    struct Forged;
    impl IRenderViewBlock for Forged {}
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let other = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, RenderGroupLimits::default());
    let (_other_controller, foreign) = resource_group(&other, RenderGroupLimits::default());
    let mut frame = device.broker().begin_frame().into_result().unwrap();
    assert!(matches!(frame.begin_view(root(), foreign.as_com_ref()), ComResult::Err(RENDER_E_OWNER)));
    let mut session = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
    let mut view = session.view().into_result().unwrap();
    assert!(view.query_ref::<IRenderViewSessionAbi>().is_err());
    assert!(view.query_ref::<IRenderViewBrokerAbi>().is_err());
    assert!(view.query_ref::<IRendererAbi>().is_err());
    view.finish().into_result().unwrap();
    let owner = session.take_block().into_result().unwrap();
    assert!(matches!(other.block_snapshot(owner.as_com_ref()), Err(RENDER_E_OWNER)));
    let forged: ComBox<IRenderViewBlockAbi> = ComBox::new(Forged);
    assert!(matches!(device.block_snapshot(forged.as_com_ref()), Err(RENDER_E_OWNER)));
    frame.finish().into_result().unwrap();
}

/// Zero-instance calls still consume CPU scanning budget and cannot bypass bounded index work.
#[test]
fn zero_instance_index_work_and_unsupported_restart_values_reject() {
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(
        &device,
        RenderGroupLimits {
            frame_indices: 6,
            ..RenderGroupLimits::default()
        },
    );
    let pipeline = make_pipeline(&factory, PROCEDURAL, Vec::new(), Vec::new(), Vec::new());
    let indices = buffer(&factory, GpuBufferRole::Index, vec![0; 20]);
    let mut frame = device.broker().begin_frame().into_result().unwrap();
    let mut session = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
    let mut view = session.view().into_result().unwrap();
    view.bind_pipeline(pipeline.as_com_ref()).into_result().unwrap();
    view.bind_index_buffer(indices.as_com_ref(), GpuIndexFormat::U16, 0).into_result().unwrap();
    assert!(matches!(view.draw_indexed(10, 0, 0), ComResult::Err(NC_E_OUT_OF_RANGE)));
    view.cancel().into_result().unwrap();
    assert_eq!(frame.finish(), ComResult::Err(RENDER_E_STATE));
    frame.abort().into_result().unwrap();
    let (_controller, factory) = resource_group(&device, RenderGroupLimits::default());
    let pipeline = make_pipeline(&factory, PROCEDURAL, Vec::new(), Vec::new(), Vec::new());
    let indices = buffer(&factory, GpuBufferRole::Index, [u16::MAX, 0, 1].iter().flat_map(|n| n.to_le_bytes()).collect());
    let mut frame = device.broker().begin_frame().into_result().unwrap();
    let mut session = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
    let mut view = session.view().into_result().unwrap();
    view.bind_pipeline(pipeline.as_com_ref()).into_result().unwrap();
    view.bind_index_buffer(indices.as_com_ref(), GpuIndexFormat::U16, 0).into_result().unwrap();
    assert!(matches!(view.draw_indexed(3, 1, 0), ComResult::Err(NC_E_INVALID_ARG)));
}

/// Pipeline layouts combine independently created buffers; draw admission validates every stream.
#[test]
fn index_range_alignment_vertex_coverage_and_invalid_depth_reject_atomically() {
    for case in 0..5 {
        let device = new_device(ComArc::new(
            neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
        ));
        let (_controller, factory) = resource_group(&device, RenderGroupLimits::default());
        let pipeline = vertex_pipeline(&factory);
        let vertices = buffer(&factory, GpuBufferRole::Vertex, floats(&[0.0; 9]));
        let indices = buffer(&factory, GpuBufferRole::Index, [0u32, 1, 3].iter().flat_map(|n| n.to_le_bytes()).collect());
        let mut frame = device.broker().begin_frame().into_result().unwrap();
        let mut session = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
        let mut view = session.view().into_result().unwrap();
        view.bind_pipeline(pipeline.as_com_ref()).into_result().unwrap();
        view.bind_vertex_buffer(0, vertices.as_com_ref(), 0).into_result().unwrap();
        let error = match case {
            0 => {
                view.bind_index_buffer(indices.as_com_ref(), GpuIndexFormat::U32, 0).into_result().unwrap();
                view.draw_indexed(3, 1, 0)
            }
            1 => view.bind_index_buffer(indices.as_com_ref(), GpuIndexFormat::U32, 1),
            2 => view.draw(4, 1, 0),
            3 => view.clear_depth(f32::NAN),
            _ => view.clear_depth(1.25),
        };
        assert!(error.into_result().is_err());
        assert_eq!(session.state().into_result().unwrap(), RenderViewState::Rejected);
        assert_eq!(device.recording_usage(factory.as_com_ref()).unwrap().0, 0);
        assert!(view.reset().into_result().is_err());
        assert!(view.finish().into_result().is_err());
        view.cancel().into_result().unwrap();
        assert_eq!(frame.finish(), ComResult::Err(RENDER_E_STATE));
        frame.abort().into_result().unwrap();
    }
}

/// A balanced finish and explicit cancellation are distinct terminal outcomes.
#[test]
fn unbalanced_stack_and_root_pop_reject_even_after_cancel() {
    for unbalanced in [false, true] {
        let device = new_device(ComArc::new(
            neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
        ));
        let (_controller, factory) = resource_group(&device, RenderGroupLimits::default());
        let mut frame = device.broker().begin_frame().into_result().unwrap();
        let mut session = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
        let mut view = session.view().into_result().unwrap();
        if unbalanced {
            view.push_clip(Rect { x: 0, y: 0, width: 10, height: 10 }).into_result().unwrap();
            assert!(view.finish().into_result().is_err());
        } else {
            assert!(view.pop().into_result().is_err());
        }
        assert!(session.take_block().into_result().is_err());
        assert!(frame.finish().into_result().is_err());
        view.cancel().into_result().unwrap();
        assert_eq!(session.state().into_result().unwrap(), RenderViewState::Rejected);
        assert_eq!(frame.finish(), ComResult::Err(RENDER_E_STATE));
        frame.abort().into_result().unwrap();
    }
}

/// Per-instance streams need their own coverage; vertex count cannot certify their bounds.
#[test]
fn instance_streams_are_validated_independently_and_capture_each_binding() {
    const CODE: &str = r#"(module
  (vertex vs ((position vec3 (location 0)) (offset vec2 (location 1))) (returns vec4 (builtin position))
    (return (vec4 (+ (. position xy) offset) (. position z) 1.0)))
  (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))"#;
    for valid in [false, true] {
        let device = new_device(ComArc::new(
            neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
        ));
        let (_controller, factory) = resource_group(&device, RenderGroupLimits::default());
        let pipeline = make_pipeline(
            &factory,
            CODE,
            vec![
                GpuVertexBufferLayout {
                    slot: 0,
                    stride: 12,
                    step: GpuStepMode::Vertex,
                },
                GpuVertexBufferLayout {
                    slot: 1,
                    stride: 8,
                    step: GpuStepMode::Instance,
                },
            ],
            vec![
                GpuVertexAttribute {
                    location: 0,
                    slot: 0,
                    format: GpuVertexFormat::Float32x3,
                    offset: 0,
                },
                GpuVertexAttribute {
                    location: 1,
                    slot: 1,
                    format: GpuVertexFormat::Float32x2,
                    offset: 0,
                },
            ],
            Vec::new(),
        );
        let vertices = buffer(&factory, GpuBufferRole::Vertex, floats(&[0.0; 9]));
        let offsets = buffer(&factory, GpuBufferRole::Vertex, floats(&vec![0.0; if valid { 4 } else { 2 }]));
        let mut frame = device.broker().begin_frame().into_result().unwrap();
        let mut session = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
        let mut view = session.view().into_result().unwrap();
        view.bind_pipeline(pipeline.as_com_ref()).into_result().unwrap();
        view.bind_vertex_buffer(0, vertices.as_com_ref(), 0).into_result().unwrap();
        view.bind_vertex_buffer(1, offsets.as_com_ref(), 0).into_result().unwrap();
        assert_eq!(view.draw(3, 2, 0).into_result().is_ok(), valid);
        if valid {
            view.finish().into_result().unwrap();
            let owner = session.take_block().into_result().unwrap();
            let block = device.block_snapshot(owner.as_com_ref()).unwrap();
            let Command::Draw(draw) = &block.commands[1] else {
                panic!("generic instanced draw")
            };
            assert_eq!(draw.vertex_buffers.len(), 2);
            assert!(matches!(draw.range, DrawRange::Vertices { instances: 2, .. }));
        } else {
            view.cancel().into_result().unwrap();
            assert_eq!(frame.finish(), ComResult::Err(RENDER_E_STATE));
            frame.abort().into_result().unwrap();
        }
        if valid {
            frame.finish().into_result().unwrap();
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
    let device = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let (_controller, factory) = resource_group(&device, RenderGroupLimits::default());
    let pipeline = make_pipeline(
        &factory,
        CODE,
        vec![GpuVertexBufferLayout {
            slot: 0,
            stride: 12,
            step: GpuStepMode::Vertex,
        }],
        vec![GpuVertexAttribute {
            location: 0,
            slot: 0,
            format: GpuVertexFormat::Float32x3,
            offset: 0,
        }],
        vec![
            GpuShaderBinding {
                stage: GpuShaderStage::Fragment,
                slot: 0,
                kind: GpuBindingKind::Uniform(16),
            },
            GpuShaderBinding {
                stage: GpuShaderStage::Fragment,
                slot: 0,
                kind: GpuBindingKind::SampledTexture,
            },
        ],
    );
    let vertices = buffer(&factory, GpuBufferRole::Vertex, floats(&[0.0; 9]));
    let mut texture = factory
        .create_streamed_buffer(GpuBufferDesc::Texture {
            size: Size { width: 1, height: 1 },
            format: GpuTextureFormat::Rgba8Unorm,
            mip_count: 1,
        })
        .into_result()
        .unwrap();
    crate::gpu::testing::write_pixels(texture.as_com_mut(), Rect { x: 0, y: 0, width: 1, height: 1 }, &[255; 4]).unwrap();
    let sampler = factory.create_sampler(GpuSamplerDesc::default()).into_result().unwrap();
    let mut frame = device.broker().begin_frame().into_result().unwrap();
    let mut session = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
    let mut view = session.view().into_result().unwrap();
    view.bind_pipeline(pipeline.as_com_ref()).into_result().unwrap();
    view.bind_vertex_buffer(0, vertices.as_com_ref(), 0).into_result().unwrap();
    view.bind_texture(GpuShaderStage::Fragment, 0, texture.as_com_ref(), sampler.as_com_ref())
        .into_result()
        .unwrap();
    let a = floats(&[1.0; 4]);
    let mut uniform = factory.create_streamed_buffer(GpuBufferDesc::Uniform { byte_len: 272 }).into_result().unwrap();
    crate::gpu::testing::write_buffer(uniform.as_com_mut(), 256, &a).unwrap();
    view.bind_uniform_buffer(GpuShaderStage::Fragment, 0, uniform.as_com_ref(), 256, 16)
        .into_result()
        .unwrap();
    view.draw(3, 1, 0).into_result().unwrap();
    view.draw(3, 1, 0).into_result().unwrap();
    crate::gpu::testing::write_pixels(texture.as_com_mut(), Rect { x: 0, y: 0, width: 1, height: 1 }, &[0; 4]).unwrap();
    let b = floats(&[0.5; 4]);
    crate::gpu::testing::write_buffer(uniform.as_com_mut(), 256, &b).unwrap();
    view.draw(3, 1, 0).into_result().unwrap();
    view.finish().into_result().unwrap();
    let owner = session.take_block().into_result().unwrap();
    let block = device.block_snapshot(owner.as_com_ref()).unwrap();
    drop((uniform, texture, sampler, vertices, pipeline));
    frame.finish().into_result().unwrap();
    let [Command::Draw(first), Command::Draw(repeat), Command::Draw(last)] = &block.commands()[1..] else {
        panic!("expected three sampled draws after depth initialization")
    };
    let ranges = [first, repeat, last].map(|draw| &draw.uniforms[0].data);
    assert!(Rc::ptr_eq(&ranges[0].buffer, &ranges[1].buffer));
    assert!(!Rc::ptr_eq(&ranges[0].buffer, &ranges[2].buffer));
    for (data, expected) in ranges.into_iter().zip([&a, &a, &b]) {
        assert_eq!((data.offset(), data.byte_len()), (256, 16));
        assert_eq!(data.bytes(), expected);
    }
    assert_eq!(first.textures[0].texture.pixels().unwrap().as_slice(), [255; 4]);
    assert_eq!(last.textures[0].texture.pixels().unwrap().as_slice(), [0; 4]);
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
    let device = new_device(ComArc::new(crate::render::compiler::CompilerObject::new(ShaderTarget::Wgsl).unwrap()));
    let baseline = {
        let (_controller, factory) = resource_group(&device, RenderGroupLimits::default());
        let mut frame = device.broker().begin_frame().into_result().unwrap();
        let mut session = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
        let mut view = session.view().into_result().unwrap();
        let pending = device.recording_usage(factory.as_com_ref()).unwrap().0;
        view.cancel().into_result().unwrap();
        frame.finish().into_result().unwrap();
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
            + usize::from(sampled) * size_of::<SampledBinding<Backend>>();
        let exact = baseline + draw as u64;
        for short in [false, true] {
            let (_controller, factory) = resource_group(
                &device,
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
                    kind: GpuBindingKind::SampledTexture,
                });
            }
            let pipeline = make_pipeline(
                &factory,
                &code,
                vec![GpuVertexBufferLayout {
                    slot: 0,
                    stride: 12,
                    step: GpuStepMode::Vertex,
                }],
                vec![GpuVertexAttribute {
                    location: 0,
                    slot: 0,
                    format: GpuVertexFormat::Float32x3,
                    offset: 0,
                }],
                bindings,
            );
            let vertices = buffer(&factory, GpuBufferRole::Vertex, vec![0; 36]);
            let mut frame = device.broker().begin_frame().into_result().unwrap();
            let mut session = frame.begin_view(root(), factory.as_com_ref()).into_result().unwrap();
            let mut view = session.view().into_result().unwrap();
            view.bind_pipeline(pipeline.as_com_ref()).into_result().unwrap();
            view.bind_vertex_buffer(0, vertices.as_com_ref(), 0).into_result().unwrap();
            let _uniform = uniform.then(|| crate::gpu::testing::bind_uniform(factory.as_com_ref(), &mut view, stage, 0, &[0; 16]).unwrap());
            let _pair = sampled.then(|| {
                let texture = factory
                    .create_streamed_buffer(GpuBufferDesc::Texture {
                        size: Size { width: 1, height: 1 },
                        format: GpuTextureFormat::Rgba8Unorm,
                        mip_count: 1,
                    })
                    .into_result()
                    .unwrap();
                let sampler = factory.create_sampler(GpuSamplerDesc::default()).into_result().unwrap();
                view.bind_texture(stage, 0, texture.as_com_ref(), sampler.as_com_ref()).into_result().unwrap();
                (texture, sampler)
            });
            let pending = || device.recording_usage(factory.as_com_ref()).unwrap().0;
            assert_eq!(pending(), baseline);
            if short {
                assert_eq!(view.draw(3, 1, 0), ComResult::Err(NC_E_OUT_OF_RANGE));
                assert_eq!(view.finish(), ComResult::Err(NC_E_OUT_OF_RANGE));
                assert_eq!(session.state().into_result().unwrap(), RenderViewState::Rejected);
                frame.abort().into_result().unwrap();
            } else {
                view.draw(3, 1, 0).into_result().unwrap();
                assert_eq!(pending(), exact);
                view.cancel().into_result().unwrap();
                frame.finish().into_result().unwrap();
            }
            assert_eq!(pending(), 0);
        }
    }
}
