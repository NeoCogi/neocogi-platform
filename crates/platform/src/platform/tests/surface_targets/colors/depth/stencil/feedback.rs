//! No spare varying row remains at this boundary. Count the native
//! raster effects independently from the captured position and counters.
use super::*;
use super::super::super::feedback::bytes;

/// Make every row live by summing all sixteen inputs to one quarter.
fn source() -> Vec<u8> {
    let rows = (0..16).map(|i| format!(" (v{i} vec4 (location {i}))")).collect::<String>();
    let values = " (vec4 0.015625)".repeat(16);
    let sum = (1..16).fold("v0".to_string(), |s, i| format!("(+ {s} v{i})"));
    format!(
        "(module
        (struct V (clip vec4 (builtin position)){rows})
        (vertex vs ((i u32 (builtin vertex_index))) (returns V)
            (let p ((array vec2 3) (vec2 (- 1.0) (- 1.0)) (vec2 3.0 (- 1.0)) (vec2 (- 1.0) 3.0)))
            (return (V (vec4 (index p i) 0.0000000037252902984619140625 1.0) {values})))
        (fragment fs ({rows}) (returns vec4 (location 0)) (return {sum})))"
    )
    .into_bytes()
}

/// Only a visible invocation may increment the stencil plane and add color.
fn record(device: &mut Device, resources: &ComArc<IRenderSurfaceAbi>) -> ComBox<IRenderViewBlockAbi> {
    let source = Bytes::source(source());
    let mut shader = |stage, entry: &[u8]| device.create_shader(stage, source.as_com_ref(), NcCopyFromBufferOffset::new(0, entry)).unwrap();
    let vs = shader(GpuShaderStage::Vertex, b"vs");
    let fs = shader(GpuShaderStage::Fragment, b"fs");
    let add = GpuBlendEquation::Add {
        src: GpuBlendFactor::One,
        dst: GpuBlendFactor::One,
    };
    let desc = PipelineDesc {
        state: GpuPipelineInfo {
            feedback: ComOption::Some(GpuFeedbackState {
                mode: GpuFeedbackMode::Interleaved,
                varying_count: 1,
            }),
            stencil: ComOption::Some(both(GpuStencilFace {
                pass: GpuStencilOp::IncrementClamp,
                ..Default::default()
            })),
            blend: GpuBlendState::equations(add, add),
            ..Default::default()
        },
        feedback_varyings: vec![GpuFeedbackVarying::Position],
        ..Default::default()
    };
    let pipeline = device
        .create_pipeline(resources.as_com_ref(), desc.source().unwrap().as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device
        .begin_view(frame.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: FULL, target: FULL })
        .into_result()
        .unwrap();
    device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let feedback = device
        .begin_transform_feedback(view.as_com_mut(), GpuFeedbackPrimitive::Triangles, NcCopyFromBufferOffset::new(0, &[48]))
        .into_result()
        .unwrap();
    let visible = device.begin_query(view.as_com_mut(), GpuQuery::AnySamplesPassed).into_result().unwrap();
    let primitives = device.begin_query(view.as_com_mut(), GpuQuery::PrimitivesWritten).into_result().unwrap();
    device.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    device.end_query(view.as_com_mut(), visible).into_result().unwrap();
    device.end_transform_feedback(view.as_com_mut(), feedback).into_result().unwrap();
    device.end_query(view.as_com_mut(), primitives).into_result().unwrap();
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let block = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    block
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn canonical_position_at_varying_limit_has_one_color_and_stencil_contribution() {
    let _session = native_session();
    let platform = PlatformObject::new();
    let mut native = platform.window("feedback producer", SIZE).unwrap();
    let device = &mut native.device;
    let caps = device.capabilities().into_result().unwrap();
    let limits = caps.limits().into_result().unwrap();
    if caps.feature(GpuFeature::TransformFeedback).into_result().unwrap() != GpuSupport::Native
        || limits.vertex_output_components.min(limits.fragment_input_components) < 64
    {
        return;
    }
    let mut desc = GpuAttachmentDesc::color(EXTENT);
    desc.texture.format = F::Stencil8;
    desc.texture.usage = GpuTextureUsage::RENDER_ATTACHMENT;
    let stencil = device.query_mut::<IRenderTargetsAbi>().unwrap().create_attachment(desc).into_result().unwrap();
    let color = device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .create_attachment(GpuAttachmentDesc::color(EXTENT))
        .into_result()
        .unwrap();
    let target = select(device, &stencil, Some(&color), false);
    let resources = target.clone();
    let stream = stream(vec![record(device, &resources)]);
    let mut pass = GpuPassInfo::color(EXTENT, 1, 1, [0.; 4]);
    pass.stencil = ComOption::Some(GpuStencilOps {
        load: GpuLoad::Clear,
        store: GpuStore::Store,
        clear: 0,
    });
    let work = device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .submit_result(target.as_com_ref(), pass, RenderBlocks::Stream(stream.as_com_ref()))
        .into_result()
        .unwrap();
    wait(device, &work, NC_OK);
    let mut c = device.query_mut::<IRenderCompletionAbi>().unwrap();
    for operation in [1, 2] {
        assert_eq!(
            c.query_result(work.as_com_ref(), GpuResultIndex { pass_index: 0, block_index: 0, operation })
                .into_result(),
            Ok(1)
        );
    }
    // Terminal CPU metadata is already detached. Exporting its native
    // allocation through another live device must still fail.
    let mut other = platform.window("foreign feedback consumer", SIZE).unwrap();
    let mut foreign = other.device.query_mut::<IRenderCompletionAbi>().unwrap();
    let index = GpuResultIndex {
        pass_index: 0,
        block_index: 0,
        operation: 0,
    };
    assert_eq!(foreign.feedback_buffer(work.as_com_ref(), index, 0).into_result().err(), Some(RENDER_E_OWNER));
    drop(other);
    let buffer = c
        .feedback_buffer(
            work.as_com_ref(),
            GpuResultIndex {
                pass_index: 0,
                block_index: 0,
                operation: 0,
            },
            0,
        )
        .into_result()
        .unwrap();
    let z = 2.0f32.powi(-28);
    let expected = [-1., -1., z, 1., 3., -1., z, 1., -1., 3., z, 1.]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect::<Vec<_>>();
    assert_eq!(bytes(device, &buffer), expected);
    assert_eq!(read(device, &target, 0, NC_OK), vec![[64; 4]; 8]);
    pass.stencil = ComOption::Some(GpuStencilOps {
        load: GpuLoad::Load,
        store: GpuStore::Discard,
        clear: 0,
    });
    let probe = block(device, &resources, equal(1));
    submit(device, &target, pass, vec![probe], NC_OK);
    assert_eq!(read(device, &target, 0, NC_OK), vec![GREEN; 8]);
    eprintln!("Captured canonical position with all 64 live varying components");
}
