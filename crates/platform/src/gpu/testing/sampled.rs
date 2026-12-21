//! Shared native-test input: a procedural sampled triangle using the public graphics vocabulary.
use neocogi_com_sdk::{ComBox, ComArc, ComRef, NcCopyFromBufferOffset};
use neocogi_platform::gpu::{
    GpuDevice,
    abi::*,
    source::{Bytes, PipelineDesc},
};

/// Record one full-root sampled contribution. The caller keeps its domain controller alive.
pub fn block<B: neocogi_platform::gpu::native::NativeResources>(
    gpu: &GpuDevice<B>,
    resources: &ComArc<IRenderResourcesAbi>,
    root: Rect,
    size: Size,
    pixels: &[u8],
) -> ComBox<IRenderViewBlockAbi> {
    block_initial(gpu, resources, root, size, Some(pixels))
}

/// Records the same real public shader/image path with explicitly optional initial contents.
pub fn block_initial<B: neocogi_platform::gpu::native::NativeResources>(
    gpu: &GpuDevice<B>,
    resources: &ComArc<IRenderResourcesAbi>,
    root: Rect,
    size: Size,
    pixels: Option<&[u8]>,
) -> ComBox<IRenderViewBlockAbi> {
    block_fragment(gpu, resources, root, size, pixels, "(sample image (. v uv))")
}

/// Builds the same real resource path with an explicit fragment result.
fn block_fragment<B: neocogi_platform::gpu::native::NativeResources>(
    gpu: &GpuDevice<B>,
    resources: &ComArc<IRenderResourcesAbi>,
    root: Rect,
    size: Size,
    pixels: Option<&[u8]>,
    expression: &str,
) -> ComBox<IRenderViewBlockAbi> {
    let texture = resources
        .create_static_buffer(
            GpuBufferDesc::Texture {
                size,
                format: GpuTextureFormat::Rgba8Unorm,
                mip_count: 1,
            },
            Bytes::source(pixels.map_or_else(|| vec![0; (size.width * size.height * 4) as usize], |pixels| pixels.to_vec())).as_com_ref(),
        )
        .into_result()
        .unwrap();
    record_fragment(gpu, resources, root, texture.as_com_ref(), expression)
}

/// Sample an existing typed texture buffer through actual shader/pipeline and COM recording calls.
pub fn buffer_block<B: neocogi_platform::gpu::native::NativeResources>(
    gpu: &GpuDevice<B>,
    resources: &ComArc<IRenderResourcesAbi>,
    root: Rect,
    texture: ComRef<'_, IGpuBufferAbi>,
) -> ComBox<IRenderViewBlockAbi> {
    record_fragment(gpu, resources, root, texture, "(sample image (. v uv))")
}

/// Recording owns immutable snapshots independently of how the caller created its texture.
fn record_fragment<B: neocogi_platform::gpu::native::NativeResources>(
    gpu: &GpuDevice<B>,
    resources: &ComArc<IRenderResourcesAbi>,
    root: Rect,
    texture: ComRef<'_, IGpuBufferAbi>,
    expression: &str,
) -> ComBox<IRenderViewBlockAbi> {
    let source = r#"(module
  (texture image fragment 0)
  (fn origin ((m mat2)) (returns ivec2) (return (ivec2 (index m 0))))
  (struct V (p vec4 (builtin position)) (uv vec2 (location 0)))
  (vertex vs ((i u32 (builtin vertex_index))) (returns V)
    (let p ((array vec2 3) (vec2 (- 1.0) (- 1.0)) (vec2 3.0 (- 1.0)) (vec2 (- 1.0) 3.0)))
    (return (V (vec4 (index p i) 0.0 1.0) (+ (* (index p i) (vec2 0.5 (- 0.5))) (vec2 0.5)))))
  (fragment fs ((v V)) (returns vec4 (location 0)) (return REPLACEMENT)))"#
        .replace("REPLACEMENT", expression);
    let code = Bytes::source(source.into_bytes());
    let vs = resources
        .create_shader(GpuShaderStage::Vertex, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fs = resources
        .create_shader(GpuShaderStage::Fragment, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    let desc = PipelineDesc {
        bindings: vec![GpuShaderBinding {
            stage: GpuShaderStage::Fragment,
            slot: 0,
            kind: GpuBindingKind::SampledTexture,
        }],
        ..Default::default()
    }
    .source()
    .unwrap();
    let pipeline = resources
        .create_pipeline(desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let sampler = resources.create_sampler(GpuSamplerDesc::default()).into_result().unwrap();
    let mut frame = gpu.broker().begin_frame().into_result().unwrap();
    let mut session = frame
        .begin_view(RenderViewRoot { local: root, target: root }, resources.as_com_ref())
        .into_result()
        .unwrap();
    let mut view = session.view().into_result().unwrap();
    view.bind_pipeline(pipeline.as_com_ref()).into_result().unwrap();
    view.bind_texture(GpuShaderStage::Fragment, 0, texture, sampler.as_com_ref())
        .into_result()
        .unwrap();
    view.draw(3, 1, 0).into_result().unwrap();
    view.finish().into_result().unwrap();
    let block = session.take_block().into_result().unwrap();
    frame.finish().into_result().unwrap();
    block
}

/// Exact mip-zero read with one in-range result and adversarial signed/unsigned coordinates.
pub struct LoadCase {
    /// Coordinate scenario for diagnostics.
    pub name: &'static str,
    /// S-expression integer-vector coordinate expression.
    coordinate: &'static str,
    /// Whether portable WGPU may choose a clamped result instead of zero.
    pub outside: bool,
}
/// Tests both coordinate edges and very large signed/unsigned values through actual shaders.
pub fn load_cases() -> Vec<LoadCase> {
    [
        ("signed origin", "(ivec2 0)", false),
        ("expanded origin", "(origin (mat2 (vec2 0.0) (vec2 1.0)))", false),
        ("unsigned origin", "(uvec2 0u)", false),
        ("negative x", "(ivec2 (- 1) 0)", true),
        ("negative y", "(ivec2 0 (- 1))", true),
        ("upper x", "(ivec2 1 0)", true),
        ("upper y", "(ivec2 0 1)", true),
        ("maximum signed", "(ivec2 2147483647 0)", true),
        ("maximum unsigned", "(uvec2 4294967295u 0u)", true),
    ]
    .into_iter()
    .map(|(name, coordinate, outside)| LoadCase { name, coordinate, outside })
    .collect()
}
/// Keeps an actual sampled pair in the same entry; its tiny contribution cannot change RGBA8.
pub fn load_block<B: neocogi_platform::gpu::native::NativeResources>(
    gpu: &GpuDevice<B>,
    resources: &ComArc<IRenderResourcesAbi>,
    case: &LoadCase,
) -> ComBox<IRenderViewBlockAbi> {
    block_fragment(
        gpu,
        resources,
        Rect { x: 0, y: 0, width: 8, height: 8 },
        Size { width: 1, height: 1 },
        Some(&[191, 63, 127, 255]),
        &format!("(+ (load image {}) (* (sample image (. v uv)) 0.000001))", case.coordinate),
    )
}

/// Actual None-created vertex/index storage and its later initialized versions share one captured block.
/// Left reads zero vertex bytes, middle uses three zero indices (a degenerate primitive), right
/// consumes the updated red vertices and [0,1,2] indices. Earlier captures must remain unchanged.
pub fn zero_storage_block<B: neocogi_platform::gpu::native::NativeResources>(
    gpu: &GpuDevice<B>,
    resources: &ComArc<IRenderResourcesAbi>,
) -> ComBox<IRenderViewBlockAbi> {
    let source = Bytes::source(
        br#"(module
  (struct V (p vec4 (builtin position)) (color vec4 (location 0)))
  (vertex vs ((i u32 (builtin vertex_index)) (color vec4 (location 0))) (returns V)
    (let p ((array vec2 3) (vec2 (- 1.0) (- 1.0)) (vec2 3.0 (- 1.0)) (vec2 (- 1.0) 3.0)))
    (return (V (vec4 (index p i) 0.5 1.0) color)))
  (fragment fs ((color vec4 (location 0))) (returns vec4 (location 0)) (return color)))"#
            .to_vec(),
    );
    let vs = resources
        .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fs = resources
        .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    let desc = PipelineDesc {
        vertex_buffers: vec![GpuVertexBufferLayout {
            slot: 0,
            stride: 16,
            step: GpuStepMode::Vertex,
        }],
        attributes: vec![GpuVertexAttribute {
            location: 0,
            slot: 0,
            offset: 0,
            format: GpuVertexFormat::Float32x4,
        }],
        ..Default::default()
    }
    .source()
    .unwrap();
    let pipeline = resources
        .create_pipeline(desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let mut vertices = resources.create_streamed_buffer(GpuBufferDesc::Vertex { byte_len: 48 }).into_result().unwrap();
    let mut indices = resources.create_streamed_buffer(GpuBufferDesc::Index { byte_len: 6 }).into_result().unwrap();
    let root = Rect { x: 0, y: 0, width: 8, height: 8 };
    let mut frame = gpu.broker().begin_frame().into_result().unwrap();
    let mut session = frame
        .begin_view(RenderViewRoot { local: root, target: root }, resources.as_com_ref())
        .into_result()
        .unwrap();
    let mut view = session.view().into_result().unwrap();
    view.bind_pipeline(pipeline.as_com_ref()).into_result().unwrap();
    view.bind_vertex_buffer(0, vertices.as_com_ref(), 0).into_result().unwrap();
    view.bind_index_buffer(indices.as_com_ref(), GpuIndexFormat::U16, 0).into_result().unwrap();
    view.push_view(Rect { x: 0, y: 0, width: 2, height: 8 }).into_result().unwrap();
    view.draw(3, 1, 0).into_result().unwrap();
    view.pop().into_result().unwrap();
    view.push_view(Rect { x: 2, y: 0, width: 2, height: 8 }).into_result().unwrap();
    view.draw_indexed(3, 1, 0).into_result().unwrap();
    view.pop().into_result().unwrap();
    let red: Vec<_> = [1f32, 0., 0., 1.].into_iter().cycle().take(12).flat_map(f32::to_le_bytes).collect();
    crate::gpu::testing::write_buffer(vertices.as_com_mut(), 0, &red).unwrap();
    crate::gpu::testing::write_buffer(indices.as_com_mut(), 0, &[0, 0, 1, 0, 2, 0]).unwrap();
    view.push_view(Rect { x: 4, y: 0, width: 4, height: 8 }).into_result().unwrap();
    view.draw_indexed(3, 1, 0).into_result().unwrap();
    view.pop().into_result().unwrap();
    view.finish().into_result().unwrap();
    let block = session.take_block().into_result().unwrap();
    frame.finish().into_result().unwrap();
    block
}

/// Exact native RGBA rows prove zero initialization and A/B capture, including the degenerate zero index draw.
pub fn assert_zero_storage_pixels(pixels: &[u8]) {
    assert_eq!(pixels.len(), 8 * 8 * 4);
    for row in pixels.as_chunks::<32>().0 {
        for (x, pixel) in row.as_chunks::<4>().0.iter().enumerate() {
            assert_eq!(
                *pixel,
                if x < 2 {
                    [0; 4]
                } else if x < 4 {
                    [0, 255, 0, 255]
                } else {
                    [255, 0, 0, 255]
                },
                "column {x}"
            );
        }
    }
}
