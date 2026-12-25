//! Shared canonical derivative pixels, exercised through real compiler/resource COM calls.
use neocogi_com_sdk::{ComBox, ComArc, NcCopyFromBufferOffset};
use neocogi_platform::gpu::{
    abi::*,
    source::{Bytes, PipelineDesc},
};

/// One uniform red result independent of which physical row is read.
pub struct Case {
    /// Names the operation and overload for diagnostic output.
    pub name: &'static str,
    /// S-expression module containing both legal graphics entries.
    pub source: String,
    /// Canonical red channel, rounded to RGBA8.
    pub red: u8,
}

/// Positive/negative gradients, every float/vector overload, fine/coarse and unchanged controls.
pub fn cases() -> Vec<Case> {
    let vertex = "(vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position)) (let p ((array vec2 3) (vec2 -1.0 -1.0) (vec2 3.0 -1.0) (vec2 -1.0 3.0))) (return (vec4 (index p i) 0.5 1.0)))";
    let mut cases: Vec<_> = [
        ("positive scalar", "(dpdy (. p y))", 191),
        ("negative scalar", "(dpdy (- (. p y)))", 64),
        ("vec2", "(. (dpdy (. p xy)) y)", 191),
        ("vec3", "(. (dpdy (. p xyz)) y)", 191),
        ("vec4", "(. (dpdy p) y)", 191),
        ("fine", "(dpdyFine (. p y))", 191),
        ("coarse", "(dpdyCoarse (. p y))", 191),
        ("x control", "(dpdx (. p x))", 191),
        ("width control", "(fwidth (. p y))", 191),
        ("constant control", "2.0", 255),
    ]
    .into_iter()
    .map(|(name, expression, red)| Case {
        name,
        red,
        source: format!(
            r#"(module
  {vertex}
  (fragment fs ((p vec4 (builtin position))) (returns vec4 (location 0))
    (return (vec4 (clamp (+ 0.5 (* 0.25 {expression})) 0.0 1.0) 0.0 0.0 1.0))))"#
        ),
    })
    .collect();
    for (name, expression, red) in [("varying only", "(dpdy y)", 191), ("negative varying", "(dpdy (- y))", 64)] {
        cases.push(Case {
            name,
            red,
            source: format!(
                r#"(module
  (struct V (p vec4 (builtin position)) (y f32 (location 0)))
  (vertex vs ((i u32 (builtin vertex_index))) (returns V)
    (let p ((array vec2 3) (vec2 -1.0 -1.0) (vec2 3.0 -1.0) (vec2 -1.0 3.0)))
    (return (V (vec4 (index p i) 0.5 1.0) (* (- 1.0 (. (index p i) y)) 4.0))))
  (fragment fs ((y f32 (location 0))) (returns vec4 (location 0))
    (return (vec4 (clamp (+ 0.5 (* 0.25 {expression})) 0.0 1.0) 0.0 0.0 1.0))))"#
            ),
        });
    }
    cases
}

/// Records a real sealed block without a mesh, test renderer or native callback.
pub fn block(gpu: &mut IRenderDeviceWrapper, resources: &ComArc<IRenderResourcesAbi>, source: &str) -> ComBox<IRenderViewBlockAbi> {
    let source = Bytes::source(source.as_bytes().to_vec());
    let vs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Vertex,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"vs"),
        )
        .unwrap();
    let fs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Fragment,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"fs"),
        )
        .unwrap();
    let descriptor = PipelineDesc::default().source().unwrap();
    let pipeline = gpu
        .create_pipeline(resources.as_com_ref(), descriptor.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let root = Rect { x: 0, y: 0, width: 8, height: 8 };
    let mut view = gpu
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: root, target: root }, resources.as_com_ref())
        .into_result()
        .unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let block = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    block
}
