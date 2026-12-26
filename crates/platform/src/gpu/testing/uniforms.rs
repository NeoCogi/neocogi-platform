//! Exact logical uniform spans shared by native GL and strict browser WebGL acceptance.
use crate::gpu::{
    abi::*,
    source::{Bytes, PipelineDesc},
};
use neocogi_com_sdk::{ComBox, ComArc, NcCopyFromBufferOffset, NcOutputBuffer};

/// One recorded public-COM draw and its still-owned logical uniform buffer.
pub struct Fixture {
    /// Sealed commands retain the exact selected logical bytes.
    pub block: ComBox<IRenderViewBlockAbi>,
    /// Public storage remains exact even when its native backing has private padding.
    pub buffer: ComBox<IGpuBufferAbi>,
}

/// Compile and record a scalar-member block ending exactly at public capacity.
/// The final member supplies red=1; a prefix before an offset binding contains sentinel bytes.
pub fn fixture(gpu: &mut IRenderDeviceWrapper, resources: &ComArc<IRenderResourcesAbi>, members: u32, offset: u64, update: GpuBufferUpdate) -> Fixture {
    assert!((1..=8).contains(&members));
    let fields = (0..members).map(|index| format!("(v{index} f32)")).collect::<String>();
    let source = Bytes::source(
        format!(
            r#"(module
  (struct Values {fields})
  (uniform values Values fragment 0)
  (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
    (let p ((array vec2 3) (vec2 -1.0 -1.0) (vec2 3.0 -1.0) (vec2 -1.0 3.0)))
    (return (vec4 (index p i) 0.5 1.0)))
  (fragment fs () (returns vec4 (location 0)) (return (vec4 (. values v{}) 0.0 0.0 1.0))))"#,
            members - 1
        )
        .into_bytes(),
    );
    let vertex = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Vertex,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"vs"),
        )
        .unwrap();
    let fragment = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Fragment,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"fs"),
        )
        .unwrap();
    let span = members * 4;
    let descriptor = PipelineDesc {
        bindings: vec![GpuShaderBinding {
            stage: GpuShaderStage::Fragment,
            slot: 0,
            kind: GpuBindingKind::Uniform(span),
        }],
        ..Default::default()
    }
    .source()
    .unwrap();
    let pipeline = gpu
        .create_pipeline(resources.as_com_ref(), descriptor.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
        .into_result()
        .unwrap();
    let capacity = offset + u64::from(span);
    let desc = GpuBufferDesc {
        byte_len: capacity,
        // Exercise uniform bindings from shared vertex storage, including
        // logical ranges shorter than the driver's alignment requirements.
        usage: if update == GpuBufferUpdate::Streamed {
            GpuBufferUsage::VERTEX | GpuBufferUsage::UNIFORM
        } else {
            GpuBufferUsage::UNIFORM
        },
        update,
    };
    let mut bytes = vec![0xa5; capacity as usize];
    bytes[offset as usize..].fill(0);
    bytes[capacity as usize - 4..].copy_from_slice(&1f32.to_le_bytes());
    let source = Bytes::source(bytes.clone());
    let initial = if update == GpuBufferUpdate::Static {
        neocogi_com_sdk::ComOption::Some(source.as_com_ref())
    } else {
        neocogi_com_sdk::ComOption::None
    };
    let mut buffer = gpu.create_buffer(resources.as_com_ref(), desc, initial).into_result().unwrap();
    if update != GpuBufferUpdate::Static {
        gpu.upload_buffer(buffer.as_com_mut(), NcCopyFromBufferOffset::new(0, &bytes))
            .into_result()
            .unwrap();
    }
    let mut read = NcOutputBuffer::new();
    gpu.read_buffer(buffer.as_com_ref(), read.output(0, capacity as usize)).into_result().unwrap();
    assert_eq!(read.as_slice(), bytes, "native padding must not enter public contents");
    let root = Rect { x: 0, y: 0, width: 8, height: 8 };
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let mut view = gpu
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: root, target: root }, resources.as_com_ref())
        .into_result()
        .unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    // Enlarging the public range to native padding remains invalid.
    if !span.is_multiple_of(16) {
        assert!(
            gpu.bind_uniform_buffer(
                view.as_com_mut(),
                GpuShaderStage::Fragment,
                0,
                buffer.as_com_ref(),
                offset,
                u64::from(span.next_multiple_of(16))
            )
            .into_result()
            .is_err()
        );
        // A rejected view is terminal, so use a fresh session for the accepted exact range.
        drop(view);
        gpu.abort_frame(frame.as_com_mut()).into_result().unwrap();
        frame = gpu.begin_frame().into_result().unwrap();
        view = gpu
            .begin_view(frame.as_com_mut(), RenderViewRoot { local: root, target: root }, resources.as_com_ref())
            .into_result()
            .unwrap();
        gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    }
    gpu.bind_uniform_buffer(view.as_com_mut(), GpuShaderStage::Fragment, 0, buffer.as_com_ref(), offset, u64::from(span))
        .into_result()
        .unwrap();
    gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let block = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    Fixture { block, buffer }
}

/// Link two independently compiled modules with the first uniform in slot zero in
/// each. A fresh command must respond to each binding without aliasing the other.
pub fn verify_separate_stages<B: crate::gpu::native::NativeResources>(
    gpu: &mut super::TestDevice<B>,
    resources: &ComArc<IRenderResourcesAbi>,
    mut pixel: impl FnMut(&mut super::TestDevice<B>, ComBox<IRenderViewBlockAbi>) -> [u8; 4],
) {
    let vertex = Bytes::source(
        br#"(module
      (struct U (delta vec4)) (uniform shift U vertex 0)
      (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
        (let p ((array vec2 3) (vec2 -1.0 -1.0) (vec2 3.0 -1.0) (vec2 -1.0 3.0)))
        (return (+ (vec4 (index p i) 0.5 1.0) (. shift delta)))))"#
            .to_vec(),
    );
    let fragment = Bytes::source(
        br#"(module
      (struct U (color vec4)) (uniform tint U fragment 0)
      (fragment fs () (returns vec4 (location 0)) (return (. tint color))))"#
            .to_vec(),
    );
    let vs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Vertex,
            vertex.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"vs"),
        )
        .unwrap();
    let fs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Fragment,
            fragment.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"fs"),
        )
        .unwrap();
    let stages = [GpuShaderStage::Vertex, GpuShaderStage::Fragment];
    let descriptor = PipelineDesc {
        bindings: stages
            .map(|stage| GpuShaderBinding {
                stage,
                slot: 0,
                kind: GpuBindingKind::Uniform(16),
            })
            .to_vec(),
        ..Default::default()
    }
    .source()
    .unwrap();
    let pipeline = gpu
        .create_pipeline(resources.as_com_ref(), descriptor.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let root = Rect { x: 0, y: 0, width: 8, height: 8 };
    for (x, color, expected) in [
        (0., [1., 0., 0., 1.], [255, 0, 0, 255]),
        (4., [1., 0., 0., 1.], [0, 0, 0, 255]),
        (0., [0., 1., 0., 1.], [0, 255, 0, 255]),
    ] {
        let mut frame = gpu.begin_frame().into_result().unwrap();
        let mut view = gpu
            .begin_view(frame.as_com_mut(), RenderViewRoot { local: root, target: root }, resources.as_com_ref())
            .into_result()
            .unwrap();
        gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        let bytes = |v: [f32; 4]| v.into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>();
        let _shift = super::bind_uniform(gpu, resources.as_com_ref(), &mut view, stages[0], 0, &bytes([x, 0., 0., 0.])).unwrap();
        let _tint = super::bind_uniform(gpu, resources.as_com_ref(), &mut view, stages[1], 0, &bytes(color)).unwrap();
        gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
        gpu.end_view(view.as_com_mut()).into_result().unwrap();
        let block = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
        gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
        assert_eq!(pixel(gpu, block), expected);
    }
}

/// Execute one uniform fixture in the same 8x8 window target on native GL and WebGL.
#[cfg(any(feature = "glow", feature = "webgl"))]
pub fn center_pixel(
    gpu: &mut super::TestDevice<crate::gpu::backends::glow::Backend>,
    renderer: &mut crate::gpu::backends::glow::GLRenderer,
    owner: neocogi_com_sdk::ComRef<'_, IRenderViewBlockAbi>,
) -> [u8; 4] {
    use crate::render::{
        FrameInfo, RendererBackend, RendererFrame,
        prelude::{Dimensioni, color},
    };
    use glow::HasContext;
    let core = renderer.core();
    let gl = core.dispatch();
    let block = gpu.block_snapshot(owner).unwrap();
    let prepared = renderer.prepare_block(&block, false).unwrap();
    let mut frame = renderer.frame(FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 0, 0, 255)).unwrap()).unwrap();
    frame.execute_block(&prepared);
    let mut pixel = [0; 4];
    // SAFETY: This frame owns the current 8x8 target and the output holds one RGBA pixel.
    unsafe {
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
        gl.read_pixels(4, 4, 1, 1, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut pixel)));
        assert_eq!(gl.get_error(), glow::NO_ERROR);
    }
    frame.finish().unwrap();
    pixel
}
