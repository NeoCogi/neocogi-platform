//! Public transform feedback fixture shared by native and WebGL tests.
//! Only scheduling and the final buffer readback depend on the host.
use crate::gpu::{
    abi::*,
    source::{Bytes, PipelineDesc},
};
use neocogi_com_sdk::{ComArc, ComBox, ComOption, NcCopyFromBufferOffset};

type Device = ComBox<IRenderDeviceAbi>;
type Resources = ComArc<IRenderResourcesAbi>;

/// Bounds of the two-row offscreen target.
pub(crate) const FULL: Rect = Rect { x: 0, y: 0, width: 4, height: 2 };

/// Include an otherwise unused vertex output and a depth that would
/// round to zero after reconstructing it from native clip coordinates.
const SOURCE: &[u8] = br#"(module
    (struct Output (clip vec4 (builtin position)) (id vec2 (location 16)))
    (vertex vs ((i u32 (builtin vertex_index)) (instance u32 (builtin instance_index))) (returns Output)
        (let p ((array vec2 4) (vec2 (- 1.0) (- 1.0)) (vec2 3.0 (- 1.0)) (vec2 (- 1.0) 3.0) (vec2 0.0)))
        (return (Output (vec4 (index p i) 0.0000000037252902984619140625 1.0) (vec2 (f32 i) (f32 instance)))))
    (fragment fs () (returns vec4 (location 0)) (return (vec4 0.0 1.0 0.0 1.0))))"#;

/// The count is deliberately wrong. The owned producer derives the exact count.
pub(crate) fn pipeline(device: &mut Device, resources: &Resources, mode: GpuFeedbackMode, discard: bool) -> ComBox<IGpuPipelineAbi> {
    let source = Bytes::source(SOURCE.to_vec());
    let mut shader = |stage, entry: &[u8]| {
        device
            .create_shader(resources.as_com_ref(), stage, source.as_com_ref(), NcCopyFromBufferOffset::new(0, entry))
            .unwrap()
    };
    let vs = shader(GpuShaderStage::Vertex, b"vs");
    let fs = shader(GpuShaderStage::Fragment, b"fs");
    let mut desc = PipelineDesc::default();
    desc.state.feedback = ComOption::Some(GpuFeedbackState { mode, varying_count: 99 });
    desc.state.rasterization.discard = discard;
    desc.feedback_varyings = vec![GpuFeedbackVarying::Location(16), GpuFeedbackVarying::Position];
    device
        .create_pipeline(resources.as_com_ref(), desc.source().unwrap().as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap()
}
/// Four input vertices per instance produce only three records. Pause
/// around an ordinary draw and capture another clipped triangle on resume.
pub(crate) fn record(device: &mut Device, resources: &Resources, separate: bool, root: Rect) -> ComBox<IRenderViewBlockAbi> {
    let mode = if separate { GpuFeedbackMode::Separate } else { GpuFeedbackMode::Interleaved };
    let p = pipeline(device, resources, mode, separate);
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: root, target: root }, resources.as_com_ref())
        .into_result()
        .unwrap();
    device.bind_pipeline(view.as_com_mut(), p.as_com_ref()).into_result().unwrap();
    let visible = device.begin_query(view.as_com_mut(), GpuQuery::AnySamplesPassed).into_result().unwrap();
    let caps: &[u64] = if separate { &[72, 144] } else { &[216] };
    let capture = device
        .begin_transform_feedback(view.as_com_mut(), GpuFeedbackPrimitive::Triangles, NcCopyFromBufferOffset::new(0, caps))
        .into_result()
        .unwrap();
    let primitives = device.begin_query(view.as_com_mut(), GpuQuery::PrimitivesWritten).into_result().unwrap();
    device.draw(view.as_com_mut(), 4, 2, 0).into_result().unwrap();
    device.pause_transform_feedback(view.as_com_mut()).into_result().unwrap();
    device.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    device.resume_transform_feedback(view.as_com_mut()).into_result().unwrap();
    device.push_clip(view.as_com_mut(), Rect { x: 7, ..FULL }).into_result().unwrap();
    device.draw(view.as_com_mut(), 3, 1, 1).into_result().unwrap();
    device.pop(view.as_com_mut()).into_result().unwrap();
    device.end_query(view.as_com_mut(), primitives).into_result().unwrap();
    device.end_transform_feedback(view.as_com_mut(), capture).into_result().unwrap();
    device.end_query(view.as_com_mut(), visible).into_result().unwrap();
    let empty = device
        .begin_transform_feedback(view.as_com_mut(), GpuFeedbackPrimitive::Triangles, NcCopyFromBufferOffset::new(0, caps))
        .into_result()
        .unwrap();
    device.draw(view.as_com_mut(), 2, 2, 0).into_result().unwrap();
    device.pause_transform_feedback(view.as_com_mut()).into_result().unwrap();
    device.end_transform_feedback(view.as_com_mut(), empty).into_result().unwrap();
    assert_eq!([visible, capture, primitives, empty], [0, 1, 2, 3]);
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let block = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    block
}
/// CPU oracle uses the canonical, unflipped and unrounded position.
pub(crate) fn expected(separate: bool, slot: u32) -> Vec<u8> {
    let positions = [[-1., -1.], [3., -1.], [-1., 3.], [0., 0.]];
    let mut values = Vec::<f32>::new();
    for (instance, start) in [(0, 0), (1, 0), (0, 1)] {
        for (i, &[x, y]) in positions.iter().enumerate().skip(start).take(3) {
            if !separate || slot == 0 {
                values.extend([i as f32, instance as f32]);
            }
            if !separate || slot == 1 {
                values.extend([x, y, 2.0f32.powi(-28), 1.]);
            }
        }
    }
    values.into_iter().flat_map(f32::to_le_bytes).collect()
}
