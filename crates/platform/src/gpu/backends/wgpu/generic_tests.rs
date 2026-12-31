//! Headless native-adapter acceptance exercises real COM recording and WGPU validation/pixels.
use super::*;
use crate::gpu::resource::batch::ChargedList;
use crate::gpu::abi::{Rect, Size};
use neocogi_com_sdk::{ComBox, ComArc, NcCopyFromBufferOffset};
use crate::gpu::{
    abi::*,
    source::{Bytes, PipelineDesc},
};

type Fixture = crate::gpu::testing::TestDevice<Backend>;

/// Obtains a real native adapter/device without requiring presentation or an SDL display.
fn device() -> (wgpu::Device, wgpu::Queue) {
    device_with_limits(wgpu::Limits::default())
}

/// A constrained buffer limit deterministically exercises the same invalid-buffer path as OOM.
fn device_with_limits(limits: wgpu::Limits) -> (wgpu::Device, wgpu::Queue) {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).unwrap();
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: limits,
        ..Default::default()
    }))
    .unwrap()
}

/// A legal portable keyword and generated-name collision both reach the native pipeline.
/// The unused fragment disagrees with the selected entry's color.
const SHADER: &str = r#"(module
  (struct Values (color vec4) (params vec4))
  (uniform vertex_values Values vertex 0)
  (uniform fragment_values Values fragment 0)
  (fn color () (returns vec4) (return (. fragment_values color)))
  (vertex fn ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
    (let p ((array vec2 3) (vec2 (- 1.0) (- 1.0)) (vec2 3.0 (- 1.0)) (vec2 (- 1.0) 3.0)))
    (return (vec4 (index p i) (. (. vertex_values params) x) 1.0)))
  (fragment fs () (returns vec4 (location 0)) (return (vec4 0.0 0.0 0.0 1.0)))
  (fragment nc_f0 () (returns vec4 (location 0)) (return (color))))"#;

/// Publishes the explicit per-stage uniform layout through generated descriptor/source calls.
fn pipeline(gpu: &mut Fixture, resources: &ComArc<IRenderSurfaceAbi>, mask: u8) -> ComBox<IGpuPipelineAbi> {
    let source = Bytes::source(SHADER.as_bytes().to_vec());
    let vs = gpu
        .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fn"))
        .unwrap();
    let fs = gpu
        .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"nc_f0"))
        .unwrap();
    let description = PipelineDesc {
        state: GpuPipelineInfo {
            depth: GpuDepthState {
                write: true,
                compare: GpuCompare::LessEqual,
                ..Default::default()
            },
            blend: GpuBlendState { color_write: mask, ..Default::default() },
            ..Default::default()
        },
        bindings: [GpuShaderStage::Vertex, GpuShaderStage::Fragment]
            .map(|stage| GpuShaderBinding {
                stage,
                slot: 0,
                kind: GpuBindingKind::Uniform(32),
            })
            .to_vec(),
        ..Default::default()
    }
    .source()
    .unwrap();
    gpu.create_pipeline(resources.as_com_ref(), description.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap()
}

/// Explicit little-endian bytes, independent of semantic Rust structure layout.
fn values(gpu: &mut Fixture, view: &mut ComBox<IRenderViewAbi>, color: [f32; 4], depth: f32) -> Vec<ComBox<IGpuBufferPageAbi>> {
    let bytes: Vec<_> = color.into_iter().chain([depth, 0., 0., 0.]).flat_map(f32::to_le_bytes).collect();
    [GpuShaderStage::Vertex, GpuShaderStage::Fragment]
        .into_iter()
        .map(|stage| crate::gpu::testing::bind_uniform(gpu, view, stage, 0, &bytes).unwrap())
        .collect()
}

/// Full-screen shader geometry stays confined by the host root, regardless of clip reset.
#[test]
#[ignore = "requires a native WGPU adapter, including a software adapter"]
fn regional_depth_clears_ordered_views_and_completion_keep_their_contracts() {
    let (native, queue) = device();
    let outer = native.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone()), queue.clone());
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::wgpu::Backend>::new(executor.core.clone()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    let pipeline = pipeline(&mut gpu, &resources, 15);
    let hidden = self::pipeline(&mut gpu, &resources, 0);
    let mut recording = gpu.begin_frame().into_result().unwrap();
    let root = Rect { x: 4, y: 4, width: 56, height: 56 };
    let mut view = gpu
        .begin_view(recording.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: root, target: root })
        .into_result()
        .unwrap();
    gpu.clear_depth(view.as_com_mut(), 1.0).into_result().unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let _uniforms = values(&mut gpu, &mut view, [1., 0., 0., 1.], 0.25);
    gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    drop(_uniforms);
    gpu.push_clip(view.as_com_mut(), Rect { x: 28, y: 0, width: 28, height: 56 })
        .into_result()
        .unwrap();
    gpu.clear_depth(view.as_com_mut(), 1.).into_result().unwrap();
    let _uniforms = values(&mut gpu, &mut view, [0., 0., 1., 1.], 0.75);
    gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    drop(_uniforms);
    gpu.pop(view.as_com_mut()).into_result().unwrap();
    gpu.reset(view.as_com_mut()).into_result().unwrap();
    let _uniforms = values(&mut gpu, &mut view, [1., 1., 0., 1.], 0.9);
    gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    drop(_uniforms);
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let first = gpu.take_block(recording.as_com_mut()).into_result().unwrap();
    let second_root = Rect { x: 20, y: 20, width: 24, height: 24 };
    let mut second_view = gpu
        .begin_view(
            recording.as_com_mut(),
            resources.as_com_ref(),
            RenderViewRoot { local: second_root, target: second_root },
        )
        .into_result()
        .unwrap();
    gpu.clear_depth(second_view.as_com_mut(), 1.0).into_result().unwrap();
    gpu.bind_pipeline(second_view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let _uniforms = values(&mut gpu, &mut second_view, [0., 1., 0., 1.], 0.75);
    gpu.draw(second_view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    drop(_uniforms);
    gpu.end_view(second_view.as_com_mut()).into_result().unwrap();
    let second_owner = gpu.take_block(recording.as_com_mut()).into_result().unwrap();
    let third_root = Rect { x: 1, y: 1, width: 2, height: 2 };
    let mut third_view = gpu
        .begin_view(
            recording.as_com_mut(),
            resources.as_com_ref(),
            RenderViewRoot { local: third_root, target: third_root },
        )
        .into_result()
        .unwrap();
    gpu.clear_depth(third_view.as_com_mut(), 1.0).into_result().unwrap();
    gpu.bind_pipeline(third_view.as_com_mut(), hidden.as_com_ref()).into_result().unwrap();
    let _uniforms = values(&mut gpu, &mut third_view, [1., 0., 1., 1.], 0.5);
    gpu.draw(third_view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    drop(_uniforms);
    gpu.clear_color(third_view.as_com_mut(), 0xffffffff).into_result().unwrap();
    gpu.end_view(third_view.as_com_mut()).into_result().unwrap();
    let third_owner = gpu.take_block(recording.as_com_mut()).into_result().unwrap();
    gpu.end_frame(recording.as_com_mut()).into_result().unwrap();
    let mut blocks = Vec::new();
    for owner in [&first, &second_owner, &third_owner] {
        let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
        blocks.push(executor.prepare(&snapshot, wgpu::TextureFormat::Rgba8Unorm, true).unwrap());
    }
    drop((first, second_owner, third_owner, view, second_view, third_view, recording, pipeline, hidden));
    let charged = gpu.recording_usage().unwrap().0;
    assert!(charged > 0);
    let target = native.create_texture(&wgpu::TextureDescriptor {
        label: Some("generic acceptance color"),
        size: wgpu::Extent3d {
            width: 64,
            height: 64,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let depth = WgpuRenderer::create_depth_target(&executor.core, 64, 64).unwrap();
    let mut encoder = native.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("generic acceptance pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.2, g: 0.2, b: 0.2, a: 1. }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth.view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        for block in &blocks {
            executor
                .record(&mut pass, block, Size { width: 64, height: 64 }, Size { width: 64, height: 64 })
                .unwrap();
        }
    }
    queue.submit(Some(encoder.finish()));
    executor.reserve_submission().unwrap();
    executor.submitted(blocks, Vec::new());
    assert_eq!(gpu.recording_usage().unwrap(), (charged, 0));
    let pixels = texture_pixels(&native, &queue, &target, Dimensioni::new(64, 64));
    let pixel = |x: usize, y: usize| &pixels[(y * 64 + x) * 4..(y * 64 + x) * 4 + 4];
    assert_eq!(pixel(8, 8), [255, 0, 0, 255]);
    assert_eq!(pixel(52, 8), [0, 0, 255, 255]);
    assert_eq!(pixel(24, 24), [0, 255, 0, 255]);
    assert_eq!(pixel(1, 1), [255; 4]);
    assert_eq!(pixel(0, 0), [51, 51, 51, 255]);
    // Readback synchronizes GPU work, but accounting waits for explicit completion observation.
    assert_eq!(gpu.recording_usage().unwrap().0, charged);
    native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    executor.collect().unwrap();
    assert_eq!(gpu.recording_usage().unwrap(), (0, 0));
    assert_eq!(gpu.live_bytes().unwrap(), 0);
    assert!(pollster::block_on(outer.pop()).is_none());
}

/// Explicit vertex/index bytes, sampled-image maps and uniform-buffer captures survive owner expiry.
#[test]
#[ignore = "requires a native WGPU adapter, including a software adapter"]
fn indexed_textures_and_uniform_versions_execute_without_public_owners() {
    for operation in [GpuBlendEquation::Min, GpuBlendEquation::Max] {
        for imported in [false, true] {
            indexed_texture_case(operation, imported);
        }
    }
}

/// Factor-free min/max become valid WebGPU state while retaining exact resource snapshots.
fn indexed_texture_case(operation: GpuBlendEquation, imported: bool) {
    let (native, queue) = device();
    let outer = native.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone()), queue.clone());
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::wgpu::Backend>::new(executor.core.clone()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    let source = Bytes::source(
        br#"(module
  (struct Output (pos vec4 (builtin position)) (uv vec2 (location 0)) (color vec4 (location 1)))
  (vertex vs ((p vec2 (location 0)) (color vec4 (location 1))) (returns Output)
    (var out Output)
    (set (. out pos) (vec4 p 0.5 1.0))
    (set (. out uv) (vec2 (+ (* (. p x) 0.5) 0.5) (- 0.5 (* (. p y) 0.5))))
    (set (. out color) color)
    (return out))
  (struct Values (tint vec4))
  (texture image fragment 0)
  (uniform values Values fragment 0)
  (fragment fs ((input Output)) (returns vec4 (location 0))
    (return (* (* (sample image (. input uv)) (. input color)) (. values tint)))))"#
            .to_vec(),
    );
    let vs = gpu
        .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fs = gpu
        .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    let desc = PipelineDesc {
        feedback_varyings: Vec::new(),
        state: GpuPipelineInfo {
            blend: GpuBlendState::equations(operation, operation),
            ..Default::default()
        },
        vertex_buffers: vec![GpuVertexBufferLayout {
            slot: 3,
            stride: 12,
            step: GpuStepMode::Vertex,
        }],
        attributes: vec![
            GpuVertexAttribute::stream(0, 3, 0, GpuVertexFormat::Float32x2),
            GpuVertexAttribute::stream(1, 3, 8, GpuVertexFormat::Unorm8x4),
        ],
        bindings: vec![
            GpuShaderBinding {
                stage: GpuShaderStage::Fragment,
                slot: 0,
                kind: GpuBindingKind::SampledTexture(GpuSampledType::FLOAT_2D),
            },
            GpuShaderBinding {
                stage: GpuShaderStage::Fragment,
                slot: 0,
                kind: GpuBindingKind::Uniform(16),
            },
        ],
    }
    .source()
    .unwrap();
    let pipeline = gpu
        .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let mut vertex_bytes = Vec::new();
    for [x, y] in [[-1.0f32, 1.], [1., 1.], [1., -1.], [-1., -1.]] {
        vertex_bytes.extend_from_slice(&x.to_le_bytes());
        vertex_bytes.extend_from_slice(&y.to_le_bytes());
        vertex_bytes.extend_from_slice(&[255; 4]);
    }
    let source = Bytes::source(vertex_bytes);
    let vertices = gpu
        .create_buffer(
            GpuBufferDesc {
                byte_len: 48,
                usage: GpuBufferUsage::VERTEX,
                memory: GpuMemory::Device,
            },
            neocogi_com_sdk::ComOption::Some(source.as_com_ref()),
        )
        .into_result()
        .unwrap();
    use neocogi_platform::render::geometry::{create_geometry, GpuGeometryDesc, GpuVertexStream, GpuIndexDesc, GpuIndexData};
    let vertices = {
        let page = gpu.current_buffer_page(vertices.as_com_ref()).into_result().unwrap();
        drop(vertices);
        page
    };
    // A nonzero first index exercises element-to-byte conversion in native replay.
    let geometry = create_geometry(
        &mut gpu.encoder(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[
                None,
                None,
                None,
                Some(GpuVertexStream {
                    page: vertices.as_com_ref(),
                    offset: 0,
                    stride: 12,
                    element_count: 4,
                }),
            ],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[3, 0, 1, 2, 0, 2, 3]),
                sets_per_page: 0,
            }),
            ranges: &[GpuDrawRange { first: 1, count: 6 }],
        },
    )
    .unwrap();
    let mut image = gpu
        .create_texture(
            GpuTextureDesc::sampled_2d(Size { width: 2, height: 2 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Streamed),
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    crate::gpu::testing::write_pixels(
        &mut gpu,
        image.as_com_mut(),
        Rect { x: 0, y: 0, width: 2, height: 2 },
        &[255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255],
    )
    .unwrap();
    let mut image = if imported {
        import_native_image(&mut gpu, &mut executor, image)
    } else {
        image
    };
    let sampler = gpu.create_sampler(GpuSamplerDesc::default()).into_result().unwrap();
    let mut recording = gpu.begin_frame().into_result().unwrap();
    let root = Rect { x: 0, y: 0, width: 8, height: 8 };
    let mut view = gpu
        .begin_view(recording.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: root, target: root })
        .into_result()
        .unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    gpu.bind_texture(
        view.as_com_mut(),
        GpuShaderStage::Fragment,
        0,
        image.as_com_ref(),
        Default::default(),
        sampler.as_com_ref(),
    )
    .into_result()
    .unwrap();
    let white: Vec<_> = [1.0f32; 4].into_iter().flat_map(f32::to_le_bytes).collect();
    let _uniform = crate::gpu::testing::bind_uniform(&mut gpu, &mut view, GpuShaderStage::Fragment, 0, &white).unwrap();
    gpu.push_view(view.as_com_mut(), Rect { x: 0, y: 0, width: 4, height: 8 })
        .into_result()
        .unwrap();
    gpu.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1).into_result().unwrap();
    drop(_uniform);
    gpu.pop(view.as_com_mut()).into_result().unwrap();
    let image_b = if imported {
        let pixel = gpu
            .create_texture(
                GpuTextureDesc::sampled_2d(Size { width: 2, height: 2 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static),
                neocogi_com_sdk::ComOption::Some(Bytes::source(vec![255; 16]).as_com_ref()),
            )
            .into_result()
            .unwrap();
        let image_b = import_native_image(&mut gpu, &mut executor, pixel);
        gpu.bind_texture(
            view.as_com_mut(),
            GpuShaderStage::Fragment,
            0,
            image_b.as_com_ref(),
            Default::default(),
            sampler.as_com_ref(),
        )
        .into_result()
        .unwrap();
        Some(image_b)
    } else {
        crate::gpu::testing::write_pixels(&mut gpu, image.as_com_mut(), Rect { x: 0, y: 0, width: 2, height: 2 }, &[255; 16]).unwrap();
        None
    };
    let magenta: Vec<_> = [1.0f32, 0., 1., 1.].into_iter().flat_map(f32::to_le_bytes).collect();
    let _uniform = crate::gpu::testing::bind_uniform(&mut gpu, &mut view, GpuShaderStage::Fragment, 0, &magenta).unwrap();
    gpu.push_view(view.as_com_mut(), Rect { x: 4, y: 0, width: 4, height: 8 })
        .into_result()
        .unwrap();
    gpu.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1).into_result().unwrap();
    drop(_uniform);
    gpu.pop(view.as_com_mut()).into_result().unwrap();
    drop(image_b);
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = gpu.take_block(recording.as_com_mut()).into_result().unwrap();
    gpu.end_frame(recording.as_com_mut()).into_result().unwrap();
    let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    let prepared = executor.prepare(&snapshot, wgpu::TextureFormat::Rgba8Unorm, true).unwrap();
    drop((snapshot, owner, view, recording, vertices, geometry, pipeline, image, sampler, vs, fs));
    // This fixture separates the CPU recorder and the native executor.
    // Release dead registrations before executing with only prepared owners.
    gpu.maintain().unwrap();
    let clear = if operation == GpuBlendEquation::Min {
        wgpu::Color::WHITE
    } else {
        wgpu::Color::BLACK
    };
    let pixels = render_pixels(&mut executor, &native, &queue, prepared, clear);
    let pixel = |x: usize, y: usize| &pixels[(y * 8 + x) * 4..(y * 8 + x) * 4 + 4];
    assert_eq!(pixel(0, 0), [255, 0, 0, 255]);
    assert_eq!(pixel(3, 0), [0, 255, 0, 255]);
    assert_eq!(pixel(0, 7), [0, 0, 255, 255]);
    assert_eq!(pixel(3, 7), [255, 255, 0, 255]);
    assert_eq!(pixel(6, 3), [255, 0, 255, 255]);
    native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    executor.collect().unwrap();
    assert_eq!(gpu.live_bytes().unwrap(), 0);
    assert_eq!(gpu.recording_usage().unwrap(), (0, 0));
    assert!(pollster::block_on(outer.pop()).is_none());
}

/// A clear-only block still initializes native uniform storage during preparation.
fn clear_block(gpu: &mut Fixture, resources: &ComArc<IRenderSurfaceAbi>) -> ComBox<IRenderViewBlockAbi> {
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let root = Rect { x: 0, y: 0, width: 8, height: 8 };
    let mut view = gpu
        .begin_view(frame.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: root, target: root })
        .into_result()
        .unwrap();
    gpu.clear_color(view.as_com_mut(), 0xff123456).into_result().unwrap();
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let block = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    block
}

/// No acquired/rendered frame is needed to preserve and retire preparatory upload accounting.
#[test]
#[ignore = "requires a native WGPU adapter, including a software adapter"]
fn abandoned_preparation_retains_upload_capacity_until_completion() {
    let (native, queue) = device();
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone()), queue.clone());
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::wgpu::Backend>::new(executor.core.clone()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    let owner = clear_block(&mut gpu, &resources);
    let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    let charged = gpu.recording_usage().unwrap().0;
    assert!(charged > 0);
    let prepared = executor.prepare(&snapshot, wgpu::TextureFormat::Rgba8Unorm, true).unwrap();
    assert_eq!(gpu.recording_usage().unwrap().0, charged + prepared.native_storage().1);
    drop((prepared, snapshot, owner));
    assert_eq!(gpu.recording_usage().unwrap(), (charged, 0));
    // The upload was submitted during preparation on the existing queue, independently of any
    // target acquisition. No later successful frame is required to make its completion progress.
    native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    executor.collect().unwrap();
    assert_eq!(gpu.recording_usage().unwrap(), (0, 0));
    drop(queue);
}

/// Completed unique native columns become reclaimable and pay their own
/// exact price on checkout. A second reader must not expose them for reuse.
#[test]
#[ignore = "requires a native WGPU adapter, including a software adapter"]
fn native_columns_wait_for_completion_and_fit_the_cold_budget() {
    let (native, queue) = device();
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone()), queue);
    let mut gpu = Fixture::new(executor.core.clone()).unwrap();
    let account = gpu.account().unwrap();
    let surface = gpu.framebuffer().unwrap();
    let owner = super::derivatives::block(&mut gpu, &surface, &super::derivatives::cases()[0].source);
    let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    let baseline = account.pending_bytes();
    let mut storage = None;
    for keep in [false, false, true] {
        let block = executor.prepare(&snapshot, wgpu::TextureFormat::Rgba8Unorm, false).unwrap();
        let (address, bytes) = block.native_storage();
        assert_eq!(*storage.get_or_insert((address, bytes)), (address, bytes));
        assert_eq!(account.pending_bytes(), baseline + bytes);
        assert_eq!(account.idle_bytes(), 0);
        let reader = keep.then(|| block.clone());
        executor.reserve_submission().unwrap();
        executor.submitted(vec![block], Vec::new());
        native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        assert_eq!(account.pending_bytes(), baseline + bytes);
        executor.collect().unwrap();
        if keep {
            assert_eq!(account.pending_bytes(), baseline + bytes);
            assert_eq!(account.idle_bytes(), 0);
        } else {
            assert_eq!(account.idle_bytes(), bytes);
        }
        drop(reader);
        assert_eq!(account.pending_bytes(), baseline);
    }
    let bytes = storage.unwrap().1;
    let pressure = account.pending((account.limits.pending_bytes - baseline - bytes + 1) as usize).unwrap();
    assert!(executor.prepare(&snapshot, wgpu::TextureFormat::Rgba8Unorm, false).is_err());
    assert_eq!(executor.upload_status, Some(neocogi_com_sdk::NC_E_OUT_OF_RANGE));
    drop(pressure);
    let pressure = account.pending((account.limits.pending_bytes - baseline - bytes) as usize).unwrap();
    let prepared = executor.prepare(&snapshot, wgpu::TextureFormat::Rgba8Unorm, false).unwrap();
    assert_eq!(account.pending_bytes(), account.limits.pending_bytes);
    assert_eq!(executor.upload_status, None);
    drop((prepared, pressure));
    assert_eq!(account.pending_bytes(), baseline);
}

/// Native creation errors return through normal scopes, preserve retry, and never panic in mapping.
#[test]
#[ignore = "requires a native WGPU adapter, including a software adapter"]
fn native_buffer_creation_failure_returns_error_without_panicking_or_leaking_scopes() {
    let (native, queue) = device_with_limits(wgpu::Limits {
        max_buffer_size: 16,
        ..Default::default()
    });
    let outer = native.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone()), queue.clone());
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::wgpu::Backend>::new(executor.core.clone()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    let owner = clear_block(&mut gpu, &resources);
    let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    for _ in 0..2 {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            executor.prepare(&snapshot, wgpu::TextureFormat::Rgba8Unorm, true)
        }));
        let error = match result {
            Ok(Err(error)) => error,
            Ok(Ok(_)) => panic!("native buffer creation must fail"),
            Err(_) => panic!("native creation failure must return an error"),
        };
        assert!(error.contains("maximum buffer size"), "unexpected native error: {error}");
    }
    assert!(pollster::block_on(outer.pop()).is_none());
}

/// Rejected native preparation leaves no upload on the queue, including for an existing import.
#[test]
#[ignore = "requires a native WGPU adapter, including a software adapter"]
fn partial_preparation_failure_discards_tentative_uploads() {
    // Both paths reach the same scoped error after capturing their native image.
    // Import construction is an independent successful resource operation.
    for imported in [false, true] {
        let (native, queue) = device_with_limits(wgpu::Limits {
            max_buffer_size: 512,
            ..Default::default()
        });
        let outer = native.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone()), queue.clone());
        let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::wgpu::Backend>::new(executor.core.clone()).unwrap();
        let resources = gpu.framebuffer().unwrap();
        let source = Bytes::source(
            br#"(module
  (vertex vs ((p vec3 (location 0))) (returns vec4 (builtin position)) (return (vec4 p 1.0)))
  (texture image fragment 0)
  (struct Values (tint vec4))
  (uniform values Values fragment 0)
  (fragment fs () (returns vec4 (location 0)) (return (* (sample image (vec2 0.5)) (. values tint)))))"#
                .to_vec(),
        );
        let vs = gpu
            .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
            .unwrap();
        let fs = gpu
            .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
            .unwrap();
        let desc = PipelineDesc {
            feedback_varyings: Vec::new(),
            state: Default::default(),
            vertex_buffers: vec![GpuVertexBufferLayout {
                slot: 0,
                stride: 12,
                step: GpuStepMode::Vertex,
            }],
            attributes: vec![GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32x3)],
            bindings: vec![
                GpuShaderBinding {
                    stage: GpuShaderStage::Fragment,
                    slot: 0,
                    kind: GpuBindingKind::SampledTexture(GpuSampledType::FLOAT_2D),
                },
                GpuShaderBinding {
                    stage: GpuShaderStage::Fragment,
                    slot: 0,
                    kind: GpuBindingKind::Uniform(16),
                },
            ],
        }
        .source()
        .unwrap();
        let pipeline = gpu
            .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
            .into_result()
            .unwrap();
        let vertices = gpu
            .create_buffer(
                GpuBufferDesc {
                    byte_len: 516,
                    usage: GpuBufferUsage::VERTEX,
                    memory: GpuMemory::Device,
                },
                neocogi_com_sdk::ComOption::Some(Bytes::source(vec![0; 516]).as_com_ref()),
            )
            .into_result()
            .unwrap();
        let image = gpu
            .create_texture(
                GpuTextureDesc::sampled_2d(Size { width: 2, height: 2 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static),
                neocogi_com_sdk::ComOption::Some(Bytes::source(vec![255; 16]).as_com_ref()),
            )
            .into_result()
            .unwrap();
        let image = if imported {
            import_native_image(&mut gpu, &mut executor, image)
        } else {
            image
        };
        let sampler = gpu.create_sampler(GpuSamplerDesc::default()).into_result().unwrap();
        let mut recording = gpu.begin_frame().into_result().unwrap();
        let root = Rect { x: 0, y: 0, width: 8, height: 8 };
        let mut view = gpu
            .begin_view(recording.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: root, target: root })
            .into_result()
            .unwrap();
        gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        use neocogi_platform::render::geometry::{create_geometry, GpuGeometryDesc, GpuVertexStream};
        let vertices = {
            let page = gpu.current_buffer_page(vertices.as_com_ref()).into_result().unwrap();
            drop(vertices);
            page
        };
        let geometry = create_geometry(
            &mut gpu.encoder(),
            GpuGeometryDesc {
                primitive: Default::default(),
                streams: &[Some(GpuVertexStream {
                    page: vertices.as_com_ref(),
                    offset: 0,
                    stride: 12,
                    element_count: 3,
                })],
                indices: None,
                ranges: &[GpuDrawRange { first: 0, count: 3 }],
            },
        )
        .unwrap();
        gpu.bind_texture(
            view.as_com_mut(),
            GpuShaderStage::Fragment,
            0,
            image.as_com_ref(),
            Default::default(),
            sampler.as_com_ref(),
        )
        .into_result()
        .unwrap();
        let _uniform = crate::gpu::testing::bind_uniform(&mut gpu, &mut view, GpuShaderStage::Fragment, 0, &[0; 16]).unwrap();
        gpu.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1).into_result().unwrap();
        drop(_uniform);
        gpu.end_view(view.as_com_mut()).into_result().unwrap();
        let owner = gpu.take_block(recording.as_com_mut()).into_result().unwrap();
        gpu.end_frame(recording.as_com_mut()).into_result().unwrap();
        let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
        executor.upload_state = Default::default();
        let error = match executor.prepare(&snapshot, wgpu::TextureFormat::Rgba8Unorm, true) {
            Ok(_) => panic!("native vertex allocation must fail"),
            Err(error) => error,
        };
        assert!(error.contains("maximum buffer size"), "unexpected error: {error}");
        drop((snapshot, owner, view, recording, pipeline, geometry, vertices, image, sampler, vs, fs));
        assert!(!executor.upload_state.attempted());
        assert_eq!(gpu.recording_usage().unwrap(), (0, 0));
        native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        executor.collect().unwrap();
        assert_eq!(gpu.live_bytes().unwrap(), 0);
        assert_eq!(gpu.recording_usage().unwrap(), (0, 0));
        // Scoped validation errors leave this executor usable. A fresh valid image
        // must not observe a leaked scope or a poisoned native cache from the failure.
        let retry = gpu
            .create_texture(
                GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static),
                neocogi_com_sdk::ComOption::Some(Bytes::source(vec![255; 4]).as_com_ref()),
            )
            .into_result()
            .unwrap();
        executor.prepare_texture(gpu.texture_snapshot(retry.as_com_ref()).unwrap()).unwrap();
        drop(retry);
        gpu.maintain().unwrap();
        native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        executor.collect().unwrap();
        assert_eq!(gpu.live_bytes().unwrap(), 0);
        assert!(pollster::block_on(outer.pop()).is_none());
    }
}

/// Import the native image directly without creating an `ITexture` handle or looking up its identity.
fn import_native_image(
    gpu: &mut Fixture,
    executor: &mut crate::gpu::backends::wgpu::generic::Executor,
    pixel: ComBox<IGpuTextureAbi>,
) -> ComBox<IGpuTextureAbi> {
    let source = gpu.texture_snapshot(pixel.as_com_ref()).unwrap();
    let image = executor
        .image(
            source.desc().size(),
            wgpu::TextureFormat::Rgba8Unorm,
            Some(source.pixels().unwrap()),
            None,
            false,
        )
        .unwrap();
    gpu.import_native(image).unwrap()
}

/// Independent source creation already submitted. Preparing a Ready alias is a no-op.
#[test]
#[cfg(feature = "test-support")]
#[ignore = "requires wgpu,test-support and a native WGPU adapter with allocation counters"]
fn imported_preparation_does_not_issue_or_hold_an_unrelated_alias() {
    let (native, queue) = device();
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone()), queue.clone());
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::wgpu::Backend>::new(executor.core.clone()).unwrap();

    let baseline = native.get_internal_counters().hal.texture_memory.read();
    for value in 0..8 {
        let pixels = [value, 0, 0, 255];
        let image = executor
            .image(Size { width: 1, height: 1 }, wgpu::TextureFormat::Rgba8Unorm, Some(&pixels), None, false)
            .unwrap();
        assert!(
            native.get_internal_counters().hal.texture_memory.read() > baseline,
            "this native regression requires observable image allocation counters"
        );
        let imported = gpu.import_native(image).unwrap();
        executor.upload_state = Default::default();
        executor.prepare_texture(gpu.texture_snapshot(imported.as_com_ref()).unwrap()).unwrap();
        assert!(!executor.upload_state.attempted());
        drop(imported);
        assert_eq!(gpu.live_bytes().unwrap(), 0);
        // Wait/poll only observe submissions. This deliberately never submits a compensating
        // empty batch or renders a target: preparation must already have made progress possible.
        native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        executor.collect().unwrap();
        native.poll(wgpu::PollType::Poll).unwrap();
        assert_eq!(gpu.live_bytes().unwrap(), 0);
        assert_eq!(
            native.get_internal_counters().hal.texture_memory.read(),
            baseline,
            "pending ordinary initialization outlived its imported receipt"
        );
    }
}

/// Successful variants own native objects. Failed variants leave siblings usable without retaining the source.
#[test]
#[ignore = "requires a native WGPU adapter"]
fn native_slots_reuse_variants_reject_other_devices_and_release_without_submission() {
    let (native, queue) = device();
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone()), queue.clone());
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::wgpu::Backend>::new(executor.core.clone()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    let (other_native, other_queue) = device();
    let mut other = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(other_native), other_queue);
    let foreign = Fixture::new(other.core.clone()).unwrap();
    assert_ne!(
        gpu.driver_identity().into_result().unwrap().as_raw().object,
        foreign.driver_identity().into_result().unwrap().as_raw().object
    );
    let shader = &super::derivatives::cases()[0].source;
    for _ in 0..8 {
        let owner = super::derivatives::block(&mut gpu, &resources, shader);
        let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
        let draw = snapshot.draw_at(0).unwrap();
        let source = Rc::downgrade(&draw.pipeline);
        assert!(other.prepare(&snapshot, wgpu::TextureFormat::Rgba8Unorm, false).is_err());
        let first = executor.prepare(&snapshot, wgpu::TextureFormat::Rgba8Unorm, false).unwrap();
        let second = executor.prepare(&snapshot, wgpu::TextureFormat::Rgba8Unorm, true).unwrap();
        assert!(executor.prepare(&snapshot, wgpu::TextureFormat::Depth24Plus, false).is_err());
        let repeated = executor.prepare(&snapshot, wgpu::TextureFormat::Rgba8Unorm, false).unwrap();
        assert!(Rc::ptr_eq(&first.first_pipeline(), &repeated.first_pipeline()));
        assert!(!Rc::ptr_eq(&first.first_pipeline(), &second.first_pipeline()));
        assert!(
            other
                .admit(
                    &first,
                    crate::gpu::backends::wgpu::generic::Signature::single(wgpu::TextureFormat::Rgba8Unorm, false)
                )
                .is_err()
        );
        drop((snapshot, owner));
        assert!(source.upgrade().is_none(), "native siblings must not retain their parent version");
        // The prepared variants never reached the queue.
        drop((first, second, repeated));
        assert_eq!(gpu.live_bytes().unwrap(), 0);
        assert_eq!(gpu.recording_usage().unwrap(), (0, 0));
    }
}

/// A real native queue-submit validation error stays in Result and retains uncertain initialization.
#[test]
#[ignore = "requires a native WGPU adapter"]
fn initialization_submission_is_scoped_and_invalidates_all_compatible_facades_on_failure() {
    let (native, queue) = device();
    let core = Core::new(native.clone());
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(core.clone(), queue.clone());
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::wgpu::Backend>::new(core.clone()).unwrap();

    let image = gpu
        .create_texture(
            GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static),
            neocogi_com_sdk::ComOption::Some(neocogi_platform::render::source::Bytes::source(vec![255; 4]).as_com_ref()),
        )
        .into_result()
        .unwrap();
    let source = gpu.texture_snapshot(image.as_com_ref()).unwrap();
    let outer = native.push_error_scope(wgpu::ErrorFilter::Validation);
    executor.submit_failure = true;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| executor.prepare_texture(source.clone())));
    let error = match result {
        Ok(Err(error)) => error,
        Ok(Ok(())) => panic!("native submission must fail"),
        Err(_) => panic!("submission must return its scoped error"),
    };
    assert!(error.to_lowercase().contains("mapped"), "unexpected error: {error}");
    assert!(pollster::block_on(outer.pop()).is_none(), "submission scopes must own the native error");
    let mut compatible = crate::gpu::backends::wgpu::generic::Executor::new(core, queue);
    assert!(
        compatible.prepare_texture(source.clone()).is_err(),
        "a Ready slot cannot bypass failed initialization through another facade"
    );
    drop((source, image, compatible));
    native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    assert!(executor.collect().is_err());
    assert_eq!(
        gpu.live_bytes().unwrap(),
        4,
        "uncertain ownership must survive a callback until final idle teardown"
    );
    drop(executor);
    assert_eq!(gpu.live_bytes().unwrap(), 0);
}

/// The original allocator regression accumulated mapped primaries even
/// when the endpoint returned to zero after each public handle drop.
#[test]
#[ignore = "requires a native WGPU adapter, including a software adapter"]
fn unused_immutable_creation_reclaims_native_bytes_without_a_draw() {
    let (native, queue) = device();
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone()), queue);
    let mut gpu = Fixture::with_budget(
        executor.core.clone(),
        RenderBudget {
            linear_backing_bytes: 12_288,
            ..Default::default()
        },
    )
    .unwrap();
    let source = Bytes::source(vec![7; 4096]);
    let account = gpu.account().unwrap();
    let before = native.generate_allocator_report();
    for _ in 0..20 {
        executor.admit_creation(&account, 4096, 12_288, true).unwrap();
        let buffer = gpu
            .create_buffer(
                GpuBufferDesc {
                    byte_len: 4096,
                    usage: GpuBufferUsage::VERTEX,
                    memory: GpuMemory::Device,
                },
                neocogi_com_sdk::ComOption::Some(source.as_com_ref()),
            )
            .into_result()
            .unwrap();
        let version = gpu.buffer_snapshot(buffer.as_com_ref()).unwrap();
        executor.initialize_immutable(&version).unwrap();
        drop((buffer, version));
        assert_eq!(account.linear_bytes(), 12_288);
    }
    assert_eq!(executor.creation_probe.submissions, 20);
    native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    executor.collect().unwrap();
    assert_eq!((account.live_bytes(), account.linear_bytes()), (0, 0));
    if let (Some(before), Some(after)) = (before, native.generate_allocator_report()) {
        assert!(after.total_allocated_bytes <= before.total_allocated_bytes + 12_288);
    }

    // Deliver a real queue callback after losing the submit outcome.
    executor.admit_creation(&account, 4096, 12_288, true).unwrap();
    let buffer = gpu
        .create_buffer(
            GpuBufferDesc {
                byte_len: 4096,
                usage: GpuBufferUsage::VERTEX,
                memory: GpuMemory::Device,
            },
            neocogi_com_sdk::ComOption::Some(source.as_com_ref()),
        )
        .into_result()
        .unwrap();
    let version = gpu.buffer_snapshot(buffer.as_com_ref()).unwrap();
    executor.creation_probe.fail_after_submit = true;
    assert!(executor.initialize_immutable(&version).is_err());
    drop((buffer, version));
    native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    assert!(executor.collect().is_err());
    assert_eq!(account.linear_bytes(), 12_288);
    drop(executor);
    assert_eq!(account.linear_bytes(), 0);
}

/// Verify the actual queue copy and its last word before any render pass.
#[test]
#[ignore = "requires a native WGPU adapter, including a software adapter"]
fn immutable_creation_zeroes_padding_and_ready_aliases_do_not_submit() {
    let (native, queue) = device();
    let scope = native.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone()), queue);
    let mut gpu = Fixture::new(executor.core.clone()).unwrap();
    let source = Bytes::source(vec![1, 2, 3, 4, 5]);
    let account = gpu.account().unwrap();
    executor.admit_creation(&account, 5, 21, true).unwrap();
    let buffer = gpu
        .create_buffer(
            GpuBufferDesc {
                byte_len: 5,
                usage: GpuBufferUsage::VERTEX | GpuBufferUsage::COPY_SRC,
                memory: GpuMemory::Device,
            },
            neocogi_com_sdk::ComOption::Some(source.as_com_ref()),
        )
        .into_result()
        .unwrap();
    let version = gpu.buffer_snapshot(buffer.as_com_ref()).unwrap();
    executor.initialize_immutable(&version).unwrap();
    executor.initialize_immutable(&version).unwrap();
    let backing = version.native(&mut executor.test_preparation()).unwrap();
    assert_eq!(executor.creation_probe.submissions, 1);
    let readback = native.create_buffer(&wgpu::BufferDescriptor {
        label: Some("check immutable upload"),
        size: 8,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = native.create_command_encoder(&Default::default());
    backing.read_immutable_into(&mut encoder, &readback);
    executor
        .submit(Some(encoder.finish()), ChargedList::empty(), ChargedList::empty(), Vec::new())
        .unwrap();
    readback.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
    native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    assert_eq!(&readback.get_mapped_range(..).unwrap()[..], &[1, 2, 3, 4, 5, 0, 0, 0]);
    readback.unmap();
    drop((buffer, version, backing));
    assert_eq!(account.linear_bytes(), 21);
    executor.collect().unwrap();
    assert_eq!(account.linear_bytes(), 0);
    assert!(pollster::block_on(scope.pop()).is_none());
}

/// Pending remaps pin their native destination. Once signalled, the same pair can be reused.
#[test]
#[ignore = "requires a native WGPU adapter, including a software adapter"]
fn mapped_upload_slots_keep_native_storage_across_queue_updates() {
    let (native, queue) = device();
    let scope = native.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone()), queue);
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::wgpu::Backend>::new(executor.core.clone()).unwrap();

    let mut buffer = gpu
        .create_buffer(
            GpuBufferDesc {
                byte_len: 17,
                usage: GpuBufferUsage::UNIFORM | GpuBufferUsage::COPY_SRC,
                memory: GpuMemory::Upload,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    // Repeated uploads to level one exercise the same native
    // names and staging capacity with a nonzero byte offset.
    let mip = 1;
    let size = Size { width: 2 << mip, height: 2 << mip };
    let mut image = gpu
        .create_texture(
            GpuTextureDesc {
                mip_count: mip + 1,
                ..GpuTextureDesc::sampled_2d(size, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Dynamic)
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    // Pin two linear captures and the first texture. The last slot
    // cannot be reused while its native owner survives.
    let pin = |gpu: &mut crate::gpu::testing::TestDevice<crate::gpu::backends::wgpu::Backend>, buffer: &mut neocogi_com_sdk::ComBox<IGpuBufferAbi>| {
        let page = crate::gpu::testing::upload_page(gpu, buffer.as_com_mut(), &[0; 17]).unwrap();
        gpu.page_snapshot(page.as_com_ref()).unwrap()
    };
    let pinned = (
        pin(&mut gpu, &mut buffer),
        pin(&mut gpu, &mut buffer),
        gpu.texture_snapshot(image.as_com_ref()).unwrap(),
    );
    // Reserving native capacity must leave each unused slot immediately writable.
    for slot in [&pinned.0, &pinned.1] {
        executor.reserve_buffer(slot).unwrap();
        assert!(slot.native.idle());
    }
    let readback = native.create_buffer(&wgpu::BufferDescriptor {
        label: Some("check mapped upload"),
        size: 20,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut expected = None;
    for fill in 1..=8u8 {
        let page = crate::gpu::testing::upload_page(&mut gpu, buffer.as_com_mut(), &[fill; 17]).unwrap();
        crate::gpu::testing::write_mip(&mut gpu, image.as_com_mut(), mip, Rect { x: 0, y: 0, width: 2, height: 2 }, &[fill; 16]).unwrap();
        let source = gpu.page_snapshot(page.as_com_ref()).unwrap();
        drop(page);
        let pixels = gpu.texture_snapshot(image.as_com_ref()).unwrap();
        if expected.is_none() {
            executor.reserve_buffer(&source).unwrap();
            assert!(source.native.idle());
            assert_eq!(source.dirty_range(), 0..source.bytes().len());
        }
        let backing = source.native(&mut executor.test_preparation()).unwrap();
        let texture = pixels.native(&mut executor.test_preparation()).unwrap();
        let identity = (Rc::as_ptr(&backing), Rc::as_ptr(&texture));
        assert_eq!(*expected.get_or_insert(identity), identity);
        drop((source, pixels));
        assert_eq!(gpu.acquire_upload_page(buffer.as_com_mut()).into_result().err(), Some(RENDER_E_BUSY));
        assert_eq!(
            crate::gpu::testing::write_pixels(&mut gpu, image.as_com_mut(), Rect { x: 0, y: 0, width: 1, height: 1 }, &[fill; 4]),
            Err(RENDER_E_BUSY)
        );
        let mut encoder = native.create_command_encoder(&Default::default());
        backing.read_into(&mut encoder, &readback);
        drop((backing, texture));
        executor
            .submit(Some(encoder.finish()), ChargedList::empty(), ChargedList::empty(), Vec::new())
            .unwrap();
        readback.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
        native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        executor.collect().unwrap();
        {
            let bytes = readback.get_mapped_range(..).unwrap();
            assert_eq!(&bytes[..17], &[fill; 17]);
            assert_eq!(&bytes[17..], &[0; 3]);
        }
        readback.unmap();
        crate::gpu::testing::upload_page(&mut gpu, buffer.as_com_mut(), &[fill; 4]).unwrap();
        crate::gpu::testing::write_pixels(&mut gpu, image.as_com_mut(), Rect { x: 0, y: 0, width: 1, height: 1 }, &[fill; 4]).unwrap();
    }
    // The last upload has completed. The two unused native slots stay
    // alive through their captures, then expire without polling the executor.
    drop((buffer, image));
    assert!(gpu.live_bytes().unwrap() > 0);
    drop(pinned);
    assert_eq!(gpu.live_bytes().unwrap(), 0);
    assert!(pollster::block_on(scope.pop()).is_none());
}

/// Submit one 8x8 offscreen pass and read the native output in canonical order.
fn render_pixels(
    executor: &mut crate::gpu::backends::wgpu::generic::Executor,
    native: &wgpu::Device,
    queue: &wgpu::Queue,
    prepared: PreparedBlock,
    clear: wgpu::Color,
) -> Vec<u8> {
    let target = native.create_texture(&wgpu::TextureDescriptor {
        label: Some("indexed acceptance color"),
        size: wgpu::Extent3d {
            width: 8,
            height: 8,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let depth = WgpuRenderer::create_depth_target(&executor.core, 8, 8).unwrap();
    let mut encoder = native.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth.view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        executor
            .record(&mut pass, &prepared, Size { width: 8, height: 8 }, Size { width: 8, height: 8 })
            .unwrap();
    }
    queue.submit(Some(encoder.finish()));
    executor.reserve_submission().unwrap();
    executor.submitted(vec![prepared], Vec::new());
    texture_pixels(native, queue, &target, Dimensioni::new(8, 8))
}

/// Check the provider's actual interpretation of all 40 storage formats.
/// The default native adapter and an explicitly selected GL adapter share
/// this exact pass so that GL coverage does not depend on adapter priority.
fn check_direct_fetch(gpu: &mut Fixture, executor: &mut crate::gpu::backends::wgpu::generic::Executor, native: &wgpu::Device, queue: &wgpu::Queue) {
    eprintln!("Direct vertex fetch on {:?}", native.adapter_info());
    assert!(supports_vertex_input(&native.limits()));
    let resources = gpu.framebuffer().unwrap();
    let owner = sampled::direct_fetch::block(gpu, &resources);
    let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    let prepared = executor.prepare(&snapshot, wgpu::TextureFormat::Rgba8Unorm, true).unwrap();
    let pixels = render_pixels(executor, native, queue, prepared, wgpu::Color::GREEN);
    sampled::direct_fetch::assert_pixels(&pixels);
}

/// The headless adapter exercises the same sparse vertex profile as presentation.
#[test]
#[ignore = "requires a native wgpu adapter, including a software adapter"]
fn all_direct_vertex_formats_reach_native_pixels() {
    let (native, queue) = device();
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone()), queue.clone());
    let mut gpu = Fixture::new(executor.core.clone()).unwrap();
    check_direct_fetch(&mut gpu, &mut executor, &native, &queue);
}

/// A GL fallback uses the last vertex even when the default wgpu adapter
/// on the same host uses Vulkan. Exercise the device selection and actual pixels.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires the wgpu native GL adapter"]
fn gl_adapter_preserves_flat_primitive_order() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::GL,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())) else {
        eprintln!("Native wgpu GL adapter unavailable");
        return;
    };
    let (native, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features() & wgpu::Features::TEXTURE_COMPRESSION_ETC2,
        ..Default::default()
    }))
    .unwrap();
    assert_eq!(native.adapter_info().backend, wgpu::Backend::Gl);
    assert_fragment_depth(&native, &queue);
    #[cfg(target_endian = "little")]
    assert_float_layouts(&native, &queue);
    let mut executor =
        crate::gpu::backends::wgpu::generic::Executor::new(Core::with_flags(native.clone(), adapter.get_downlevel_capabilities().flags), queue.clone());
    assert_eq!(<Backend as crate::gpu::native::NativeResources>::color_targets(&executor.core), 1);
    let color = |format| <Backend as crate::gpu::native::NativeResources>::attachment_limits(&executor.core, format).is_some();
    assert!(color(GpuTextureFormat::Rgba8Unorm));
    assert!(!color(GpuTextureFormat::R8Uint));
    assert!(!color(GpuTextureFormat::R32Uint));
    let mut gpu = Fixture::new(executor.core.clone()).unwrap();
    gl_sample_coverage(&mut gpu, &mut executor);
    check_direct_fetch(&mut gpu, &mut executor, &native, &queue);
    let resources = gpu.framebuffer().unwrap();
    let owner = sampled::primitive_block(&mut gpu, &resources, false);
    let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    let prepared = executor.prepare(&snapshot, wgpu::TextureFormat::Rgba8Unorm, true).unwrap();
    let pixels = render_pixels(&mut executor, &native, &queue, prepared, wgpu::Color::GREEN);
    sampled::assert_primitive_pixels(&pixels, false);
    depth_limits(&mut gpu, adapter.get_downlevel_capabilities().flags);
    // Fetch-only WGSL must also work through wgpu's GLSL translation.
    for mut case in sampled::load_cases(&mut gpu) {
        for draw in 0..case.draws() {
            let owner = sampled::load_block(&mut gpu, &resources, &mut case, draw).unwrap();
            let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
            let prepared = executor.prepare(&snapshot, wgpu::TextureFormat::Rgba8Unorm, true).unwrap();
            let pixels = render_pixels(&mut executor, &native, &queue, prepared, wgpu::Color::GREEN);
            let center = (4 * 8 + 4) * 4;
            case.assert_pixel(&pixels[center..center + 4], false);
        }
    }
    native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    executor.collect().unwrap();
}

/// Run the exact generated helpers for every binary16 encoding. Compute is
/// used solely as a test harness to read the two functions without color
/// conversion. Check the midpoint and its nearest binary32 neighbors too.
#[test]
#[ignore = "requires a native wgpu adapter with compute support"]
fn half_conversion_rounds_all_binary16_intervals() {
    use half::f16;
    let (native, queue) = device();
    let source = concat!(
        include_str!("pack_half.wgsl"),
        include_str!("unpack_half.wgsl"),
        r#"
@group(0) @binding(0) var<storage, read_write> records: array<vec4<u32>>;
@compute @workgroup_size(64) fn check(@builtin(global_invocation_id) id: vec3<u32>) {
    let h = id.x;
    let v = nc_unpack_half(h);
    let a = h & 0x7fffu;
    if (a >= 0x7c00u) {
        records[h] = vec4<u32>(bitcast<u32>(v), nc_pack_half(v), 0u, 0u);
        return;
    }
    let next = select(nc_unpack_half(h + 1u), select(65536.0, -65536.0, h >= 32768u), a == 0x7bffu);
    let mid = bitcast<u32>((v + next) * 0.5);
    let neighbors = nc_pack_halves(bitcast<vec2<f32>>(vec2<u32>(mid - 1u, mid + 1u)));
    records[h] = vec4<u32>(bitcast<u32>(v), nc_pack_half(v), nc_pack_half(bitcast<f32>(mid)), neighbors);
}
"#
    );
    let module = native.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let pipeline = native.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("check"),
        compilation_options: Default::default(),
        cache: None,
    });
    let size = 65536 * 16;
    let buffer = |usage| {
        native.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    let output = buffer(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
    let read = buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
    let bindings = native.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: output.as_entire_binding(),
        }],
    });
    let mut encoder = native.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bindings, &[]);
        pass.dispatch_workgroups(1024, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&output, 0, &read, 0, size);
    queue.submit(Some(encoder.finish()));
    let slice = read.slice(..);
    slice.map_async(wgpu::MapMode::Read, |r| r.unwrap());
    native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let bytes = slice.get_mapped_range().unwrap();
    for (h, row) in (0..=u16::MAX).zip(bytes.as_chunks::<16>().0) {
        let value = f16::from_bits(h);
        // NaN payload preservation is outside the portable contract.
        if value.is_nan() {
            continue;
        }
        let word = |i: usize| u32::from_le_bytes(row[i * 4..][..4].try_into().unwrap());
        assert_eq!(word(0), value.to_f32().to_bits(), "unpack {h:#06x}");
        let code = u32::from(h);
        assert_eq!(word(1), code, "round trip {h:#06x}");
        if value.is_finite() {
            assert_eq!(word(2), code + (code & 1), "tie {h:#06x}");
            assert_eq!(word(3), code | ((code + 1) << 16), "neighbors {h:#06x}");
        }
    }
}

/// Compare a masked depth prepass at 0.5 with one replacing depth by
/// 0.25. The second triangle at 0.375 passes only the former. Discarded
/// fragments leave the initial depth untouched in both cases.
fn assert_fragment_depth(native: &wgpu::Device, queue: &wgpu::Queue) {
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone()), queue.clone());
    let mut gpu = Fixture::new(executor.core.clone()).unwrap();
    crate::gpu::backends::wgpu::tests::compressed_limits(&mut gpu, native.features());
    let resources = gpu.framebuffer().unwrap();
    let source = Bytes::source(
        br#"(module
      (fn pos ((i u32) (z f32)) (returns vec4)
        (let p ((array vec2 3) (vec2 -1.0 -1.0) (vec2 3.0 -1.0) (vec2 -1.0 3.0)))
        (return (vec4 (index p i) z 1.0)))
      (vertex first ((i u32 (builtin vertex_index))) (returns vec4 (builtin position)) (return (pos i 0.5)))
      (vertex next ((i u32 (builtin vertex_index))) (returns vec4 (builtin position)) (return (pos i 0.375)))
      (fn mask ((p vec4)) (returns void) (if (< (. p x) 1.0) (then (discard))))
      (fragment ordinary ((p vec4 (builtin position))) (returns void) (call mask p))
      (fragment replace ((p vec4 (builtin position))) (returns f32 (builtin frag_depth)) (call mask p) (return 0.25))
      (fragment red () (returns vec4 (location 0)) (return (vec4 1.0 0.0 0.0 1.0))))"#
            .to_vec(),
    );
    let red = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    // With far=0.75 the two depths tie at 0.375. A positive offset
    // on the first draw breaks that tie for the subsequent Less test.
    for (entry, far, bias, expected) in [
        (b"ordinary".as_slice(), 1., None, red),
        (b"replace", 1., None, green),
        (b"ordinary", 0.75, None, green),
        (b"ordinary", 0.75, Some(GpuDepthBias { factor: 0., units: 8. }), red),
    ] {
        let mut frame = gpu.begin_frame().into_result().unwrap();
        let root = Rect { x: 0, y: 0, width: 8, height: 8 };
        let mut view = gpu
            .begin_view(frame.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: root, target: root })
            .into_result()
            .unwrap();
        gpu.clear_depth(view.as_com_mut(), 1.).into_result().unwrap();
        for (vertex, fragment, prepass) in [(b"first".as_slice(), entry, true), (b"next", b"red", false)] {
            let mut shader = |stage, name: &[u8]| gpu.create_shader(stage, source.as_com_ref(), NcCopyFromBufferOffset::new(0, name)).unwrap();
            let vs = shader(GpuShaderStage::Vertex, vertex);
            let fs = shader(GpuShaderStage::Fragment, fragment);
            let desc = PipelineDesc {
                state: GpuPipelineInfo {
                    blend: if prepass { GpuBlendState::no_color() } else { GpuBlendState::default() },
                    depth: GpuDepthState {
                        write: prepass,
                        compare: GpuCompare::Less,
                        far: if prepass { far } else { 1. },
                        bias: if prepass { bias } else { None }.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ..Default::default()
            }
            .source()
            .unwrap();
            let pipeline = gpu
                .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
                .into_result()
                .unwrap();
            gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
            gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
        }
        gpu.end_view(view.as_com_mut()).into_result().unwrap();
        let block = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
        gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
        let snapshot = gpu.block_snapshot(block.as_com_ref()).unwrap();
        let prepared = executor.prepare(&snapshot, wgpu::TextureFormat::Rgba8Unorm, true).unwrap();
        let pixels = render_pixels(&mut executor, native, queue, prepared, wgpu::Color::GREEN);
        assert_eq!(pixels[..4], red);
        assert_eq!(pixels[4..8], expected);
    }
    native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    executor.collect().unwrap();
}

/// Exercise real depth storage, discard and the replacement execution mode.
#[test]
#[ignore = "requires a native wgpu adapter"]
fn fragment_depth_replaces_interpolated_depth_on_surviving_samples() {
    let (native, queue) = device();
    assert_fragment_depth(&native, &queue);
}

/// One public pipeline must choose two native layouts and then reuse
/// both, independent of texture identity. Compare real sampled pixels
/// and the identity of the executable retained by each prepared draw.
#[cfg(target_endian = "little")]
fn assert_float_layouts(native: &wgpu::Device, queue: &wgpu::Queue) {
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone()), queue.clone());
    let mut gpu = Fixture::new(executor.core.clone()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    let code = Bytes::source(
        br#"(module (texture image fragment 0)
        (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
          (let p ((array vec2 3) (vec2 -1.0 -1.0) (vec2 3.0 -1.0) (vec2 -1.0 3.0)))
          (return (vec4 (index p i) 0.0 1.0)))
        (fragment fs () (returns vec4 (location 0)) (return (sample image (vec2 0.5)))))"#
            .to_vec(),
    );
    let mut shader = |stage, name: &[u8]| gpu.create_shader(stage, code.as_com_ref(), NcCopyFromBufferOffset::new(0, name)).unwrap();
    let vs = shader(GpuShaderStage::Vertex, b"vs");
    let fs = shader(GpuShaderStage::Fragment, b"fs");
    let desc = PipelineDesc {
        bindings: vec![GpuShaderBinding {
            stage: GpuShaderStage::Fragment,
            slot: 0,
            kind: GpuBindingKind::SampledTexture(GpuSampledType::FLOAT_2D),
        }],
        ..Default::default()
    }
    .source()
    .unwrap();
    let pipeline = gpu
        .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let nearest = gpu.create_sampler(Default::default()).into_result().unwrap();
    let linear = gpu
        .create_sampler(GpuSamplerDesc {
            min_filter: GpuFilter::Linear,
            mag_filter: GpuFilter::Linear,
            ..Default::default()
        })
        .into_result()
        .unwrap();
    let mut variants = Vec::new();
    let rect = Rect { x: 0, y: 0, width: 8, height: 8 };
    for (format, bytes, expected) in [
        (GpuTextureFormat::Rgba8Unorm, vec![17, 19, 23, 255], [17, 19, 23, 255]),
        (GpuTextureFormat::R32Float, 1f32.to_le_bytes().to_vec(), [255, 0, 0, 255]),
        (GpuTextureFormat::Rgba8Unorm, vec![50, 80, 70, 255], [50, 80, 70, 255]),
        (GpuTextureFormat::Rg32Float, [0f32.to_le_bytes(), 1f32.to_le_bytes()].concat(), [0, 255, 0, 255]),
        (GpuTextureFormat::Rg8Unorm, vec![87, 67], [87, 67, 0, 255]),
    ] {
        let sampler = if format.info().unwrap().filterable { &linear } else { &nearest };
        let input = Bytes::source(bytes);
        let desc = GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, format, GpuTextureUpdate::Static);
        let texture = gpu.create_texture(desc, Some(input.as_com_ref()).into()).into_result().unwrap();
        let mut frame = gpu.begin_frame().into_result().unwrap();
        let mut view = gpu
            .begin_view(frame.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: rect, target: rect })
            .into_result()
            .unwrap();
        gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        gpu.bind_texture(
            view.as_com_mut(),
            GpuShaderStage::Fragment,
            0,
            texture.as_com_ref(),
            Default::default(),
            sampler.as_com_ref(),
        )
        .into_result()
        .unwrap();
        gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
        gpu.end_view(view.as_com_mut()).into_result().unwrap();
        let block = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
        gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
        let snapshot = gpu.block_snapshot(block.as_com_ref()).unwrap();
        let prepared = executor.prepare(&snapshot, wgpu::TextureFormat::Rgba8Unorm, true).unwrap();
        variants.push(prepared.first_pipeline());
        let pixels = render_pixels(&mut executor, native, queue, prepared, wgpu::Color::BLUE);
        assert_eq!(pixels[144..148], expected, "{format:?}");
    }
    assert!(!Rc::ptr_eq(&variants[0], &variants[1]));
    assert!(Rc::ptr_eq(&variants[0], &variants[2]));
    assert!(Rc::ptr_eq(&variants[1], &variants[3]));
    assert!(Rc::ptr_eq(&variants[0], &variants[4]));
}

#[cfg(target_endian = "little")]
#[test]
#[ignore = "requires a native wgpu adapter"]
fn float_sampling_reuses_compatible_pipeline_layouts() {
    let (native, queue) = device();
    assert_float_layouts(&native, &queue);
}

/// wgpu-hal GL accepts the mask parameter but ignores it. The capability
/// and a real COM pipeline request must both decline fixed coverage.
#[cfg(target_os = "linux")]
fn gl_sample_coverage(gpu: &mut Fixture, executor: &mut crate::gpu::backends::wgpu::generic::Executor) {
    use crate::gpu::source::TargetDesc;
    use neocogi_com_sdk::ComOption;
    let caps = gpu.capabilities().into_result().unwrap();
    assert_eq!(caps.feature(GpuFeature::Coverage).into_result(), Ok(GpuSupport::Unsupported));
    assert_eq!(caps.feature(GpuFeature::Occlusion).into_result(), Ok(GpuSupport::Unsupported));
    assert_eq!(caps.feature(GpuFeature::ConservativeOcclusion).into_result(), Ok(GpuSupport::Native));
    assert_eq!(caps.limits().into_result().unwrap().max_samples, 4);
    assert_eq!(caps.feature(GpuFeature::AlphaToCoverage).into_result(), Ok(GpuSupport::Native));
    let mut desc = GpuAttachmentDesc::color(Size { width: 4, height: 4 });
    desc.samples = 4;
    desc.texture.usage = GpuTextureUsage::RENDER_ATTACHMENT;
    let color = gpu.targets().create_attachment(desc).into_result().unwrap();
    let request = TargetDesc::color(color).source().unwrap();
    let surface = gpu.targets().create_target(request.as_com_ref()).into_result().unwrap();
    let resources = surface.clone();
    let source = Bytes::source(SHADER.as_bytes().to_vec());
    let mut compile = |stage, name: &[u8]| gpu.create_shader(stage, source.as_com_ref(), NcCopyFromBufferOffset::new(0, name)).unwrap();
    let vs = compile(GpuShaderStage::Vertex, b"fn");
    let fs = compile(GpuShaderStage::Fragment, b"nc_f0");
    let mut create = |coverage| {
        let desc = PipelineDesc {
            state: GpuPipelineInfo {
                multisample: GpuMultisampleState { alpha_to_coverage: true, coverage },
                ..Default::default()
            },
            bindings: [GpuShaderStage::Vertex, GpuShaderStage::Fragment]
                .map(|stage| GpuShaderBinding {
                    stage,
                    slot: 0,
                    kind: GpuBindingKind::Uniform(32),
                })
                .to_vec(),
            ..Default::default()
        };
        gpu.create_pipeline(resources.as_com_ref(), desc.source().unwrap().as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
            .into_result()
    };
    assert_eq!(
        create(ComOption::Some(GpuCoverage { value: 0.25, invert: false })).err(),
        Some(RENDER_E_UNSUPPORTED)
    );
    create(ComOption::None).unwrap();

    // Resolve a clipped clear on top of green. The untouched half must
    // contain green even when the last scissor covered only the left.
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let full = Rect { x: 0, y: 0, width: 4, height: 4 };
    let mut view = gpu
        .begin_view(frame.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: full, target: full })
        .into_result()
        .unwrap();
    gpu.push_clip(view.as_com_mut(), Rect { width: 2, ..full }).into_result().unwrap();
    gpu.clear_color(view.as_com_mut(), 0xffffffff).into_result().unwrap();
    gpu.pop(view.as_com_mut()).into_result().unwrap();
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    let mut signature = crate::gpu::backends::wgpu::generic::Signature::single(wgpu::TextureFormat::Rgba8Unorm, false);
    signature.samples = 4;
    let size = Size { width: 4, height: 4 };
    let target = executor.color_image(size, GpuTextureFormat::Rgba8Unorm, 1).unwrap();
    let raster = executor.color_image(size, GpuTextureFormat::Rgba8Unorm, 4).unwrap();
    let commands = vec![executor.prepare_for(&snapshot, signature).unwrap()];
    let mut encoder = executor.core.device.create_command_encoder(&Default::default());
    let mut color = color_attachment(&raster.view, [0., 1., 0., 1.], false);
    color.resolve_target = Some(&target.view);
    color.ops.store = wgpu::StoreOp::Discard;
    WgpuRenderer::record_commands(executor, &commands, [4, 4], &mut encoder, &[Some(color)], None).unwrap();
    executor.reserve_submission().unwrap();
    executor
        .submit(
            Some(encoder.finish()),
            ChargedList::fixture(commands),
            ChargedList::fixture(vec![raster, target.clone()]),
            Vec::new(),
        )
        .unwrap();
    let pixels = texture_pixels(&executor.core.device, &executor.queue, &target._texture, Dimensioni::new(4, 4));
    for (i, pixel) in pixels.as_chunks::<4>().0.iter().copied().enumerate() {
        assert_eq!(pixel, if i % 4 < 2 { [255; 4] } else { [0, 255, 0, 255] }, "resolved pixel {i}");
    }
}

/// Copy a non-word-sized page through its preallocated MAP_READ storage.
/// A second mapping waits for the first proof to release its mapped view.
#[test]
#[ignore = "requires a native WGPU adapter"]
fn dedicated_readback_reuses_staging_and_excludes_overlapping_maps() {
    use crate::gpu::native::Fence;
    let (native, queue) = device();
    let scope = native.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone()), queue);
    let mut gpu = Fixture::new(executor.core.clone()).unwrap();
    let create = |gpu: &mut Fixture, usage, memory| {
        gpu.create_buffer(GpuBufferDesc { byte_len: 7, usage, memory }, neocogi_com_sdk::ComOption::None)
            .into_result()
            .unwrap()
    };
    let mut dst = create(&mut gpu, GpuBufferUsage::COPY_DST, GpuMemory::Readback);
    assert_eq!(gpu.linear_backing_bytes().unwrap(), 3 * (7 + 3 * 8));
    let mut src = create(&mut gpu, GpuBufferUsage::COPY_SRC, GpuMemory::Upload);
    let page = crate::gpu::testing::upload_page(&mut gpu, src.as_com_mut(), &[1, 2, 3, 4, 5, 6, 7]).unwrap();
    let proof = gpu
        .transfer()
        .copy_buffer_result(
            page.as_com_ref(),
            dst.as_com_mut(),
            GpuBufferCopy {
                src_offset: 0,
                dst_offset: 0,
                byte_len: 7,
            },
        )
        .into_result()
        .unwrap();
    assert_eq!(gpu.completion().wait(proof.as_com_ref(), 1).into_result().unwrap(), GpuCompletion::Complete);
    let value = gpu.buffer_snapshot(dst.as_com_ref()).unwrap();
    executor.reserve_buffer(&value).unwrap();
    for _ in 0..2 {
        let mut read = executor.read_linear_page(&value, 1).unwrap().unwrap();
        let alive = read.readback_witness();
        assert!(read.resolve_pixels(&mut [0; 5]).is_err());
        assert!(alive());
        assert!(executor.read_linear_page(&value, 0).unwrap().is_none());
        assert!(read.wait(5_000_000_000).unwrap());
        assert!(alive());
        let mut bytes = [0; 5];
        read.resolve_pixels(&mut bytes).unwrap();
        assert!(!alive(), "consumed staging must not wait for collect");
        assert!(read.wait(0).unwrap());
        assert!(read.resolve_pixels(&mut bytes).is_err());
        assert_eq!(bytes, [2, 3, 4, 5, 6]);
    }
    let mut observed = executor.read_linear_page(&value, 0).unwrap().unwrap();
    let observed_alive = observed.readback_witness();
    assert!(observed.wait(5_000_000_000).unwrap());
    drop(observed);
    assert!(!observed_alive(), "a failed result can skip pixel delivery");
    // Emulate a failed outer scope discarding the proof before its
    // callback is observed. A stale mapping cannot be recycled.
    let abandoned = executor.read_linear_page(&value, 0).unwrap().unwrap();
    let abandoned_alive = abandoned.readback_witness();
    drop(abandoned);
    assert!(abandoned_alive());
    native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    executor.collect().unwrap();
    assert!(!abandoned_alive());
    let mut retry = executor.read_linear_page(&value, 0).unwrap().unwrap();
    assert!(retry.wait(5_000_000_000).unwrap());
    let mut bytes = [0; 7];
    retry.resolve_pixels(&mut bytes).unwrap();
    assert_eq!(bytes, [1, 2, 3, 4, 5, 6, 7]);
    drop(retry);
    let pending = executor.read_linear_page(&value, 0).unwrap().unwrap();
    executor.shutdown();
    executor.shutdown();
    assert!(executor.read_linear_page(&value, 0).is_err());
    drop((executor, pending, value));
    assert!(pollster::block_on(scope.pop()).is_none());
}

/// A partial compile must restore the dirty revision and remap without a queue call.
#[test]
#[ignore = "requires a native WGPU adapter"]
fn rejected_linear_plan_remaps_then_retries_the_complete_revision() {
    let (native, queue) = device();
    let scope = native.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone()), queue);
    let mut gpu = Fixture::new(executor.core.clone()).unwrap();
    let mut buffer = gpu
        .create_buffer(
            GpuBufferDesc {
                byte_len: 5,
                usage: GpuBufferUsage::COPY_SRC,
                memory: GpuMemory::Upload,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let page = crate::gpu::testing::upload_page(&mut gpu, buffer.as_com_mut(), &[1, 2, 3, 4, 5]).unwrap();
    let source = gpu.page_snapshot(page.as_com_ref()).unwrap();
    executor.reserve_buffer(&source).unwrap();
    executor.begin_batch().unwrap();
    executor.prepare_transfer_buffer(&source).unwrap();
    assert!(executor.end_batch(None, ChargedList::empty(), ChargedList::empty()).unwrap().is_none());
    assert!(!executor.upload_state.attempted());
    assert!(!source.native.idle(), "remap still owns the page");
    // Retry before polling the cancelled map. Exclusive refresh must
    // report temporary occupancy without exposing stale primary bytes.
    assert!(source.native(&mut executor.test_preparation()).is_err());
    assert_eq!(executor.upload_status, Some(RENDER_E_BUSY));
    assert!(!executor.upload_state.attempted());
    native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    executor.collect().unwrap();
    assert!(source.native.idle());
    executor.prepare_transfer_buffer(&source).unwrap();
    assert_eq!(executor.upload_status, None);
    assert!(executor.upload_state.attempted());
    let readback = native.create_buffer(&wgpu::BufferDescriptor {
        label: Some("linear retry pixels"),
        size: 8,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = native.create_command_encoder(&Default::default());
    source.native(&mut executor.test_preparation()).unwrap().read_into(&mut encoder, &readback);
    executor.queue.submit(Some(encoder.finish()));
    readback.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
    native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    assert_eq!(&readback.get_mapped_range(..).unwrap()[..], &[1, 2, 3, 4, 5, 0, 0, 0]);
    readback.unmap();
    executor.collect().unwrap();
    assert!(pollster::block_on(scope.pop()).is_none());
}

/// Two texture copies share one physical limit even when split by device limits.
#[test]
#[ignore = "requires a native WGPU adapter"]
fn texture_staging_charges_both_uploads_and_preserves_the_last_layer() {
    let (native, queue) = device();
    let scope = native.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone()), queue);
    executor.upload_limit = 256;
    let desc = GpuTextureDesc {
        dimension: GpuTextureDimension::D2Array,
        depth_or_layers: 3,
        ..GpuTextureDesc::sampled_2d(Size { width: 1, height: 2 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static)
    };
    for limit in [3071, 3072] {
        let mut gpu = Fixture::with_budget(
            executor.core.clone(),
            RenderBudget {
                linear_backing_bytes: limit,
                ..Default::default()
            },
        )
        .unwrap();
        let account = gpu.account().unwrap();
        let mut create = || {
            let handle = gpu
                .create_texture(desc, neocogi_com_sdk::ComOption::Some(Bytes::source((0..24).collect::<Vec<u8>>()).as_com_ref()))
                .into_result()
                .unwrap();
            gpu.texture_snapshot(handle.as_com_ref()).unwrap()
        };
        let first = create();
        let second = create();
        executor.begin_batch().unwrap();
        executor.prepare_texture(first.clone()).unwrap();
        executor.prepare_texture(first.clone()).unwrap();
        assert_eq!(account.linear_bytes(), 1536, "repeated source shares tentative upload");
        let result = executor.prepare_texture(second);
        if limit == 3071 {
            assert!(result.is_err());
            assert_eq!(executor.upload_status, Some(neocogi_com_sdk::NC_E_OUT_OF_RANGE));
            assert_eq!(account.linear_bytes(), 1536);
            executor.cancel_batch();
            assert_eq!(account.linear_bytes(), 0);
            assert!(!executor.upload_state.attempted());
            executor.prepare_texture(first.clone()).unwrap();
            assert_eq!(executor.upload_status, None);
        } else {
            result.unwrap();
            assert_eq!(account.linear_bytes(), limit);
            let command = native.create_command_encoder(&Default::default()).finish();
            executor.end_batch(Some(command), ChargedList::empty(), ChargedList::empty()).unwrap().unwrap();
        }
        assert!(executor.upload_state.attempted());
        let texture = first.native(&mut executor.test_preparation()).unwrap();
        let readback = native.create_buffer(&wgpu::BufferDescriptor {
            label: Some("last layer"),
            size: 4,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = native.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &texture._texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x: 0, y: 1, z: 2 },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: Default::default(),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        executor.queue.submit(Some(encoder.finish()));
        readback.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
        native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        assert_eq!(&readback.get_mapped_range(..).unwrap()[..], &[20, 21, 22, 23]);
        readback.unmap();
        executor.collect().unwrap();
        assert_eq!(account.linear_bytes(), 0);
    }
    assert!(pollster::block_on(scope.pop()).is_none());
}

/// Completion of a newer submission does not release earlier owners.
/// A third live use must succeed even though only two are cached when idle.
#[test]
#[ignore = "requires a native WGPU adapter, including a software adapter"]
fn three_delayed_submissions_retain_disjoint_native_columns() {
    use std::sync::atomic::Ordering;
    let (native, queue) = device();
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone()), queue);
    let mut gpu = Fixture::new(executor.core.clone()).unwrap();
    let account = gpu.account().unwrap();
    let surface = gpu.framebuffer().unwrap();
    let owner = super::derivatives::block(&mut gpu, &surface, &super::derivatives::cases()[0].source);
    let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    let baseline = account.pending_bytes();
    let mut pins = Vec::new();
    let mut addresses = Vec::new();
    let mut cost = 0;
    for _ in 0..3 {
        let block = executor.prepare(&snapshot, wgpu::TextureFormat::Rgba8Unorm, false).unwrap();
        let (address, bytes) = block.native_storage();
        assert!(!addresses.contains(&address));
        addresses.push(address);
        cost = bytes;
        let command = native.create_command_encoder(&Default::default()).finish();
        executor
            .submit(Some(command), ChargedList::fixture(vec![block]), ChargedList::empty(), vec![])
            .unwrap();
        pins.push(executor.delay_latest());
    }
    native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    executor.collect().unwrap();
    assert_eq!(account.pending_bytes(), baseline + 3 * cost);
    for (remaining, index) in [(2, 1), (1, 2), (0, 0)] {
        assert_eq!(pins[index].fetch_sub(1, Ordering::Release), 1);
        executor.collect().unwrap();
        assert_eq!(account.pending_bytes(), baseline + remaining * cost);
        assert_eq!(account.idle_bytes(), (3u64 - remaining).min(2) * cost);
    }
}
