//! Exercise the generated interfaces, including error and release boundaries.
use super::*;
use crate::gpu::testing::{Core, region};

/// Only successful additions affect the list. A foreign finish cannot consume it.
#[test]
fn builder_prefix_and_device_ownership() {
    let mut gpu = Fixture::new(Core::new()).unwrap();
    let mut other = Fixture::new(Core::new()).unwrap();
    let target = gpu.framebuffer().unwrap();
    let foreign = other.framebuffer().unwrap();
    let pipeline = make_pipeline(&mut gpu, &target, PROCEDURAL, vec![], vec![], vec![]);
    let mut builder = gpu.create_command_list_builder().into_result().unwrap();
    assert_eq!(gpu.finish_command_list(builder.as_com_mut()).into_result().err(), Some(NC_E_INVALID_ARG));
    assert_eq!(
        gpu.list_draw(builder.as_com_mut(), pipeline.as_com_ref(), 3, 1, 0).into_result(),
        Err(RENDER_E_STATE)
    );
    let mut builder = gpu.create_command_list_builder().into_result().unwrap();
    gpu.list_draw(builder.as_com_mut(), pipeline.as_com_ref(), 3, 1, 7).into_result().unwrap();
    assert_eq!(
        gpu.list_draw(builder.as_com_mut(), pipeline.as_com_ref(), 3, 1, u32::MAX).into_result(),
        Err(NC_E_OUT_OF_RANGE)
    );
    FAIL_AFTER.set(Some(0));
    assert_eq!(
        gpu.list_draw(builder.as_com_mut(), pipeline.as_com_ref(), 3, 1, 0).into_result(),
        Err(NC_E_OUT_OF_MEMORY)
    );
    assert_eq!(other.finish_command_list(builder.as_com_mut()).into_result().err(), Some(RENDER_E_OWNER));
    let list = gpu.finish_command_list(builder.as_com_mut()).into_result().unwrap();
    assert_eq!(gpu.finish_command_list(builder.as_com_mut()).into_result().err(), Some(RENDER_E_STATE));
    drop((pipeline, builder));
    let mut pass = region(&mut *other, foreign.as_com_ref(), root()).into_result().unwrap();
    assert_eq!(other.execute_list(pass.as_com_mut(), list.as_com_ref()).into_result(), Err(RENDER_E_OWNER));
    assert_eq!(other.finish_commands(pass.as_com_mut()).err(), Some(RENDER_E_OWNER));
    let mut pass = region(&mut *gpu, target.as_com_ref(), root()).into_result().unwrap();
    gpu.execute_list(pass.as_com_mut(), list.as_com_ref()).into_result().unwrap();
    let commands = gpu.finish_commands(pass.as_com_mut()).unwrap();
    assert_eq!(commands.commands().len(), 1);
    assert!(matches!(commands.draw_at(0).unwrap().draw.range, DrawRange::Vertices { first: 7, .. }));
}

/// Finishing consumes even on failed registration, conflicting strides or a
/// failed temporary reservation. A late missing binding rejects the entire pass.
#[test]
fn no_partial_list_or_partial_execution_escapes() {
    let mut gpu = Fixture::new(Core::new()).unwrap();
    let target = gpu.framebuffer().unwrap();
    let direct = make_pipeline(&mut gpu, &target, PROCEDURAL, vec![], vec![], vec![]);
    let uniform = transform_pipeline(&mut gpu, &target);
    let mesh = indices::indexed(&mut gpu);
    let mut builder = gpu.create_command_list_builder().into_result().unwrap();
    for stride in [8, 16] {
        let p = paired_pipeline(&mut gpu, &target, GpuStepMode::Instance, stride);
        gpu.list_draw_geometry(builder.as_com_mut(), p.as_com_ref(), mesh.as_com_ref(), 0, 1)
            .into_result()
            .unwrap();
    }
    assert_eq!(gpu.finish_command_list(builder.as_com_mut()).into_result().err(), Some(NC_E_INVALID_ARG));
    let small = make_pipeline(
        &mut gpu,
        &target,
        r#"(module
        (struct Offset (v vec4))
        (uniform offset Offset vertex 0)
        (vertex vs () (returns vec4 (builtin position)) (return (. offset v)))
        (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))"#,
        vec![],
        vec![],
        vec![GpuShaderBinding {
            stage: GpuShaderStage::Vertex,
            slot: 0,
            kind: GpuBindingKind::Uniform(16),
        }],
    );
    let mut builder = gpu.create_command_list_builder().into_result().unwrap();
    for p in [&small, &uniform] {
        gpu.list_draw(builder.as_com_mut(), p.as_com_ref(), 3, 1, 0).into_result().unwrap();
    }
    assert_eq!(gpu.finish_command_list(builder.as_com_mut()).into_result().err(), Some(NC_E_INVALID_ARG));
    for registration in [true, false] {
        let mut builder = gpu.create_command_list_builder().into_result().unwrap();
        gpu.list_draw(builder.as_com_mut(), uniform.as_com_ref(), 3, 1, 0).into_result().unwrap();
        if registration {
            gpu.resources().fail_next_reservation::<IGpuCommandListAbi>();
        } else {
            FAIL_AFTER.set(Some(0));
        }
        assert_eq!(gpu.finish_command_list(builder.as_com_mut()).into_result().err(), Some(NC_E_OUT_OF_MEMORY));
        assert_eq!(gpu.finish_command_list(builder.as_com_mut()).into_result().err(), Some(RENDER_E_STATE));
    }
    let mut builder = gpu.create_command_list_builder().into_result().unwrap();
    for p in [&direct, &uniform] {
        gpu.list_draw(builder.as_com_mut(), p.as_com_ref(), 3, 1, 0).into_result().unwrap();
    }
    let list = gpu.finish_command_list(builder.as_com_mut()).into_result().unwrap();
    for fail in [true, false] {
        let mut pass = region(&mut *gpu, target.as_com_ref(), root()).into_result().unwrap();
        FAIL_AFTER.set(fail.then_some(0));
        let err = gpu.execute_list(pass.as_com_mut(), list.as_com_ref()).into_result().unwrap_err();
        assert_eq!(err, if fail { NC_E_OUT_OF_MEMORY } else { RENDER_E_STATE });
        assert_eq!(gpu.finish_commands(pass.as_com_mut()).err(), Some(err));
    }
}

/// Replacing both streams and indices changes subsequent captures only.
/// A surrounding query spans both executions and the direct pipeline survives.
#[test]
fn current_mesh_versions_survive_owner_and_list_release() {
    let mut gpu = Fixture::new(Core::new()).unwrap();
    let target = gpu.framebuffer().unwrap();
    let direct = make_pipeline(&mut gpu, &target, PROCEDURAL, vec![], vec![], vec![]);
    let pipeline = vertex_pipeline(&mut gpu, &target);
    let mut mesh = indices::indexed(&mut gpu);
    let mut builder = gpu.create_command_list_builder().into_result().unwrap();
    gpu.list_draw_geometry(builder.as_com_mut(), pipeline.as_com_ref(), mesh.as_com_ref(), 0, 1)
        .into_result()
        .unwrap();
    let list = gpu.finish_command_list(builder.as_com_mut()).into_result().unwrap();
    let mut pass = region(&mut *gpu, target.as_com_ref(), root()).into_result().unwrap();
    gpu.bind_pipeline(pass.as_com_mut(), direct.as_com_ref()).into_result().unwrap();
    let query = gpu.begin_query(pass.as_com_mut(), GpuQuery::AnySamplesPassed).into_result().unwrap();
    gpu.execute_list(pass.as_com_mut(), list.as_com_ref()).into_result().unwrap();
    let replacement = positions(&mut gpu, vec![7; 36]);
    gpu.set_geometry_stream(
        mesh.as_com_mut(),
        0,
        replacement.as_com_ref(),
        GpuVertexStreamInfo { offset: 0, stride: 12, element_count: 3 },
    )
    .into_result()
    .unwrap();
    gpu.append_indices_u16(mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, &[2, 1, 0]))
        .into_result()
        .unwrap();
    drop((pipeline, mesh, replacement));
    gpu.execute_list(pass.as_com_mut(), list.as_com_ref()).into_result().unwrap();
    drop(list);
    gpu.end_query(pass.as_com_mut(), query).into_result().unwrap();
    gpu.draw(pass.as_com_mut(), 3, 1, 0).into_result().unwrap();
    let commands = gpu.finish_commands(pass.as_com_mut()).unwrap();
    let mut draws = commands.draws();
    let a = draws.next().unwrap();
    let b = draws.next().unwrap();
    assert!(!Rc::ptr_eq(&a.vertex_buffers[0].buffer, &b.vertex_buffers[0].buffer));
    assert!(!Rc::ptr_eq(&a.draw.index.as_ref().unwrap().buffer, &b.draw.index.as_ref().unwrap().buffer));
    assert!(draws.next().unwrap().vertex_buffers.is_empty());
    assert!(draws.next().is_none());
}
