//! Headless native-adapter acceptance exercises real COM recording and WGPU validation/pixels.
use super::*;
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
fn pipeline(gpu: &mut Fixture, resources: &ComArc<IRenderResourcesAbi>, mask: u8) -> ComBox<IGpuPipelineAbi> {
    let source = Bytes::source(SHADER.as_bytes().to_vec());
    let vs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Vertex,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"fn"),
        )
        .unwrap();
    let fs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Fragment,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"nc_f0"),
        )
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
fn values(
    gpu: &mut Fixture,
    resources: &ComArc<IRenderResourcesAbi>,
    view: &mut ComBox<IRenderViewAbi>,
    color: [f32; 4],
    depth: f32,
) -> Vec<ComBox<IGpuBufferAbi>> {
    let bytes: Vec<_> = color.into_iter().chain([depth, 0., 0., 0.]).flat_map(f32::to_le_bytes).collect();
    [GpuShaderStage::Vertex, GpuShaderStage::Fragment]
        .into_iter()
        .map(|stage| crate::gpu::testing::bind_uniform(gpu, resources.as_com_ref(), view, stage, 0, &bytes).unwrap())
        .collect()
}

/// Full-screen shader geometry stays confined by the host root, regardless of clip reset.
#[test]
#[ignore = "requires a native WGPU adapter, including a software adapter"]
fn regional_depth_clears_ordered_views_and_completion_keep_their_contracts() {
    let (native, queue) = device();
    let outer = native.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone(), queue.clone()));
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::wgpu::Backend>::new(executor.core.clone()).unwrap();
    let controller = gpu
        .group(RenderGroupLimits::default(), neocogi_platform::render::abi::RenderGroupPermissions::default())
        .unwrap();
    let resources = controller.resources().into_result().unwrap();
    let pipeline = pipeline(&mut gpu, &resources, 15);
    let hidden = self::pipeline(&mut gpu, &resources, 0);
    let mut recording = gpu.begin_frame().into_result().unwrap();
    let root = Rect { x: 4, y: 4, width: 56, height: 56 };
    let mut view = gpu
        .begin_view(recording.as_com_mut(), RenderViewRoot { local: root, target: root }, resources.as_com_ref())
        .into_result()
        .unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let _uniforms = values(&mut gpu, &resources, &mut view, [1., 0., 0., 1.], 0.25);
    gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    drop(_uniforms);
    gpu.push_clip(view.as_com_mut(), Rect { x: 28, y: 0, width: 28, height: 56 })
        .into_result()
        .unwrap();
    gpu.clear_depth(view.as_com_mut(), 1.).into_result().unwrap();
    let _uniforms = values(&mut gpu, &resources, &mut view, [0., 0., 1., 1.], 0.75);
    gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    drop(_uniforms);
    gpu.pop(view.as_com_mut()).into_result().unwrap();
    gpu.reset(view.as_com_mut()).into_result().unwrap();
    let _uniforms = values(&mut gpu, &resources, &mut view, [1., 1., 0., 1.], 0.9);
    gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    drop(_uniforms);
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let first = gpu.take_block(recording.as_com_mut()).into_result().unwrap();
    let second_root = Rect { x: 20, y: 20, width: 24, height: 24 };
    let mut second_view = gpu
        .begin_view(
            recording.as_com_mut(),
            RenderViewRoot { local: second_root, target: second_root },
            resources.as_com_ref(),
        )
        .into_result()
        .unwrap();
    gpu.bind_pipeline(second_view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let _uniforms = values(&mut gpu, &resources, &mut second_view, [0., 1., 0., 1.], 0.75);
    gpu.draw(second_view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    drop(_uniforms);
    gpu.end_view(second_view.as_com_mut()).into_result().unwrap();
    let second_owner = gpu.take_block(recording.as_com_mut()).into_result().unwrap();
    let third_root = Rect { x: 1, y: 1, width: 2, height: 2 };
    let mut third_view = gpu
        .begin_view(
            recording.as_com_mut(),
            RenderViewRoot { local: third_root, target: third_root },
            resources.as_com_ref(),
        )
        .into_result()
        .unwrap();
    gpu.bind_pipeline(third_view.as_com_mut(), hidden.as_com_ref()).into_result().unwrap();
    let _uniforms = values(&mut gpu, &resources, &mut third_view, [1., 0., 1., 1.], 0.5);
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
    let charged = gpu.recording_usage(resources.as_com_ref()).unwrap().0;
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
    assert_eq!(gpu.recording_usage(resources.as_com_ref()).unwrap(), (charged, 0));
    let pixels = texture_pixels(&native, &queue, &target, Dimensioni::new(64, 64));
    let pixel = |x: usize, y: usize| &pixels[(y * 64 + x) * 4..(y * 64 + x) * 4 + 4];
    assert_eq!(pixel(8, 8), [255, 0, 0, 255]);
    assert_eq!(pixel(52, 8), [0, 0, 255, 255]);
    assert_eq!(pixel(24, 24), [0, 255, 0, 255]);
    assert_eq!(pixel(1, 1), [255; 4]);
    assert_eq!(pixel(0, 0), [51, 51, 51, 255]);
    // Readback synchronizes GPU work, but accounting waits for explicit completion observation.
    assert_eq!(gpu.recording_usage(resources.as_com_ref()).unwrap().0, charged);
    native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    executor.collect().unwrap();
    assert_eq!(gpu.recording_usage(resources.as_com_ref()).unwrap(), (0, 0));
    assert_eq!(gpu.live_bytes(resources.as_com_ref()).unwrap(), 0);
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
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone(), queue.clone()));
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::wgpu::Backend>::new(executor.core.clone()).unwrap();
    let controller = if imported {
        gpu.group(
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
    } else {
        gpu.group(RenderGroupLimits::default(), neocogi_platform::render::abi::RenderGroupPermissions::default())
    }
    .unwrap();
    let resources = controller.resources().into_result().unwrap();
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
            GpuVertexAttribute::stream(0, 3, 0, GpuVertexFormat::Float32, 2, GpuVertexConversion::Float),
            GpuVertexAttribute::stream(1, 3, 8, GpuVertexFormat::Uint8, 4, GpuVertexConversion::Normalized),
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
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 48,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Static,
            },
            neocogi_com_sdk::ComOption::Some(source.as_com_ref()),
        )
        .into_result()
        .unwrap();
    use neocogi_platform::render::geometry::{create_geometry, GpuGeometryDesc, GpuVertexStream, GpuIndexDesc, GpuIndexData};
    // A nonzero first index exercises element-to-byte conversion in native replay.
    let geometry = create_geometry(
        &mut gpu.encoder(),
        resources.as_com_ref(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[
                None,
                None,
                None,
                Some(GpuVertexStream {
                    buffer: vertices.as_com_ref(),
                    offset: 0,
                    stride: 12,
                    element_count: 4,
                }),
            ],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[3, 0, 1, 2, 0, 2, 3]),
                update: GpuBufferUpdate::Static,
            }),
            ranges: &[GpuDrawRange { first: 1, count: 6 }],
        },
    )
    .unwrap();
    let mut image = gpu
        .create_texture(
            resources.as_com_ref(),
            GpuTextureDesc::sampled_2d(Size { width: 2, height: 2 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Streamed),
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
        import_native_image(&mut gpu, &resources, &mut executor, image)
    } else {
        image
    };
    let sampler = gpu.create_sampler(resources.as_com_ref(), GpuSamplerDesc::default()).into_result().unwrap();
    let mut recording = gpu.begin_frame().into_result().unwrap();
    let root = Rect { x: 0, y: 0, width: 8, height: 8 };
    let mut view = gpu
        .begin_view(recording.as_com_mut(), RenderViewRoot { local: root, target: root }, resources.as_com_ref())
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
    let _uniform = crate::gpu::testing::bind_uniform(&mut gpu, resources.as_com_ref(), &mut view, GpuShaderStage::Fragment, 0, &white).unwrap();
    gpu.push_view(view.as_com_mut(), Rect { x: 0, y: 0, width: 4, height: 8 })
        .into_result()
        .unwrap();
    gpu.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1).into_result().unwrap();
    drop(_uniform);
    gpu.pop(view.as_com_mut()).into_result().unwrap();
    let image_b = if imported {
        let pixel = gpu
            .create_texture(
                resources.as_com_ref(),
                GpuTextureDesc::sampled_2d(Size { width: 2, height: 2 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Static),
                neocogi_com_sdk::ComOption::Some(Bytes::source(vec![255; 16]).as_com_ref()),
            )
            .into_result()
            .unwrap();
        let image_b = import_native_image(&mut gpu, &resources, &mut executor, pixel);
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
    let _uniform = crate::gpu::testing::bind_uniform(&mut gpu, resources.as_com_ref(), &mut view, GpuShaderStage::Fragment, 0, &magenta).unwrap();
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
    assert_eq!(gpu.live_bytes(resources.as_com_ref()).unwrap(), 0);
    assert_eq!(gpu.recording_usage(resources.as_com_ref()).unwrap(), (0, 0));
    assert!(pollster::block_on(outer.pop()).is_none());
}

/// A clear-only block still initializes native uniform storage during preparation.
fn clear_block(gpu: &mut Fixture, resources: &ComArc<IRenderResourcesAbi>) -> ComBox<IRenderViewBlockAbi> {
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let root = Rect { x: 0, y: 0, width: 8, height: 8 };
    let mut view = gpu
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: root, target: root }, resources.as_com_ref())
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
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone(), queue.clone()));
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::wgpu::Backend>::new(executor.core.clone()).unwrap();
    let controller = gpu
        .group(RenderGroupLimits::default(), neocogi_platform::render::abi::RenderGroupPermissions::default())
        .unwrap();
    let resources = controller.resources().into_result().unwrap();
    let owner = clear_block(&mut gpu, &resources);
    let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    let prepared = executor.prepare(&snapshot, wgpu::TextureFormat::Rgba8Unorm, true).unwrap();
    let charged = gpu.recording_usage(resources.as_com_ref()).unwrap().0;
    assert!(charged > 0);
    drop((prepared, snapshot, owner));
    assert_eq!(gpu.recording_usage(resources.as_com_ref()).unwrap(), (charged, 0));
    // The upload was submitted during preparation on the existing queue, independently of any
    // target acquisition. No later successful frame is required to make its completion progress.
    native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    executor.collect().unwrap();
    assert_eq!(gpu.recording_usage(resources.as_com_ref()).unwrap(), (0, 0));
    drop(queue);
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
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone(), queue.clone()));
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::wgpu::Backend>::new(executor.core.clone()).unwrap();
    let controller = gpu
        .group(RenderGroupLimits::default(), neocogi_platform::render::abi::RenderGroupPermissions::default())
        .unwrap();
    let resources = controller.resources().into_result().unwrap();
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

/// A failed native preparation must retain earlier valid uploads after clearing unsuccessful caches.
#[test]
#[ignore = "requires a native WGPU adapter, including a software adapter"]
fn partial_preparation_failure_keeps_resource_versions_charged_through_upload_completion() {
    // Both paths reach the same scoped error after capturing their native image.
    // The imported path has pending ordinary queue initialization and a facade
    // which is removed before completion, rather than a generic pixel upload.
    for imported in [false, true] {
        let (native, queue) = device_with_limits(wgpu::Limits {
            max_buffer_size: 32,
            ..Default::default()
        });
        let outer = native.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone(), queue.clone()));
        let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::wgpu::Backend>::new(executor.core.clone()).unwrap();
        let controller = gpu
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
        let desc = PipelineDesc {
            feedback_varyings: Vec::new(),
            state: Default::default(),
            vertex_buffers: vec![GpuVertexBufferLayout {
                slot: 0,
                stride: 12,
                step: GpuStepMode::Vertex,
            }],
            attributes: vec![GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32, 3, GpuVertexConversion::Float)],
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
                resources.as_com_ref(),
                GpuBufferDesc {
                    byte_len: 36,
                    usage: GpuBufferUsage::VERTEX,
                    update: GpuBufferUpdate::Static,
                },
                neocogi_com_sdk::ComOption::Some(Bytes::source(vec![0; 36]).as_com_ref()),
            )
            .into_result()
            .unwrap();
        let image = gpu
            .create_texture(
                resources.as_com_ref(),
                GpuTextureDesc::sampled_2d(Size { width: 2, height: 2 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Static),
                neocogi_com_sdk::ComOption::Some(Bytes::source(vec![255; 16]).as_com_ref()),
            )
            .into_result()
            .unwrap();
        let image = if imported {
            import_native_image(&mut gpu, &resources, &mut executor, image)
        } else {
            image
        };
        let sampler = gpu.create_sampler(resources.as_com_ref(), GpuSamplerDesc::default()).into_result().unwrap();
        let mut recording = gpu.begin_frame().into_result().unwrap();
        let root = Rect { x: 0, y: 0, width: 8, height: 8 };
        let mut view = gpu
            .begin_view(recording.as_com_mut(), RenderViewRoot { local: root, target: root }, resources.as_com_ref())
            .into_result()
            .unwrap();
        gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        use neocogi_platform::render::geometry::{create_geometry, GpuGeometryDesc, GpuVertexStream};
        let geometry = create_geometry(
            &mut gpu.encoder(),
            resources.as_com_ref(),
            GpuGeometryDesc {
                primitive: Default::default(),
                streams: &[Some(GpuVertexStream {
                    buffer: vertices.as_com_ref(),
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
        let _uniform = crate::gpu::testing::bind_uniform(&mut gpu, resources.as_com_ref(), &mut view, GpuShaderStage::Fragment, 0, &[0; 16]).unwrap();
        gpu.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1).into_result().unwrap();
        drop(_uniform);
        gpu.end_view(view.as_com_mut()).into_result().unwrap();
        let owner = gpu.take_block(recording.as_com_mut()).into_result().unwrap();
        gpu.end_frame(recording.as_com_mut()).into_result().unwrap();
        let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
        let error = match executor.prepare(&snapshot, wgpu::TextureFormat::Rgba8Unorm, true) {
            Ok(_) => panic!("native vertex allocation must fail"),
            Err(error) => error,
        };
        assert!(error.contains("maximum buffer size"), "unexpected error: {error}");
        drop((snapshot, owner, view, recording, pipeline, geometry, vertices, image, sampler, vs, fs));
        // The CPU versions include 36 vertex bytes and 16 image bytes. Both still have private
        // upload owners even though the frame failed and its native caches have been invalidated.
        assert!(gpu.live_bytes(resources.as_com_ref()).unwrap() >= 52);
        assert!(gpu.recording_usage(resources.as_com_ref()).unwrap().0 > 0);
        native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        executor.collect().unwrap();
        assert_eq!(gpu.live_bytes(resources.as_com_ref()).unwrap(), 0);
        assert_eq!(gpu.recording_usage(resources.as_com_ref()).unwrap(), (0, 0));
        // Scoped validation errors leave this executor usable. A fresh valid image
        // must not observe a leaked scope or a poisoned native cache from the failure.
        let retry = gpu
            .create_texture(
                resources.as_com_ref(),
                GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Static),
                neocogi_com_sdk::ComOption::Some(Bytes::source(vec![255; 4]).as_com_ref()),
            )
            .into_result()
            .unwrap();
        executor
            .prepare_texture(gpu.texture_snapshot(resources.as_com_ref(), retry.as_com_ref()).unwrap())
            .unwrap();
        drop(retry);
        gpu.maintain().unwrap();
        native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        executor.collect().unwrap();
        assert_eq!(gpu.live_bytes(resources.as_com_ref()).unwrap(), 0);
        assert!(pollster::block_on(outer.pop()).is_none());
    }
}

/// Import the native image directly without creating an `ITexture` handle or looking up its identity.
fn import_native_image(
    gpu: &mut Fixture,
    resources: &ComArc<IRenderResourcesAbi>,
    executor: &mut crate::gpu::backends::wgpu::generic::Executor,
    pixel: ComBox<IGpuTextureAbi>,
) -> ComBox<IGpuTextureAbi> {
    let source = gpu.texture_snapshot(resources.as_com_ref(), pixel.as_com_ref()).unwrap();
    let image = executor
        .image(
            source.desc().size(),
            wgpu::TextureFormat::Rgba8Unorm,
            Some(source.pixels().unwrap()),
            None,
            false,
        )
        .unwrap();
    gpu.import_native(resources.as_com_ref(), image).unwrap()
}

/// An import-only preflight must flush source initialization and retire it without a target frame.
#[test]
#[cfg(feature = "test-support")]
#[ignore = "requires wgpu,test-support and a native WGPU adapter with allocation counters"]
fn imported_preparation_flushes_initialization_before_refunding_native_storage() {
    let (native, queue) = device();
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone(), queue.clone()));
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::wgpu::Backend>::new(executor.core.clone()).unwrap();
    let controller = gpu
        .group(
            RenderGroupLimits { live_bytes: 8, ..Default::default() },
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
        let imported = gpu.import_native(resources.as_com_ref(), image).unwrap();
        executor
            .prepare_texture(gpu.texture_snapshot(resources.as_com_ref(), imported.as_com_ref()).unwrap())
            .unwrap();
        drop(imported);
        assert_eq!(gpu.live_bytes(resources.as_com_ref()).unwrap(), 4);
        // Wait/poll only observe submissions. This deliberately never submits a compensating
        // empty batch or renders a target: preparation must already have made progress possible.
        native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        executor.collect().unwrap();
        native.poll(wgpu::PollType::Poll).unwrap();
        assert_eq!(gpu.live_bytes(resources.as_com_ref()).unwrap(), 0);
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
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone(), queue.clone()));
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::wgpu::Backend>::new(executor.core.clone()).unwrap();
    let domain = gpu
        .group(
            Default::default(),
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
    let resources = domain.resources().into_result().unwrap();
    let (other_native, other_queue) = device();
    let mut other = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(other_native, other_queue));
    let foreign = Fixture::new(other.core.clone()).unwrap();
    assert_ne!(
        gpu.driver_identity().into_result().unwrap().as_raw().object,
        foreign.driver_identity().into_result().unwrap().as_raw().object
    );
    let shader = &super::derivatives::cases()[0].source;
    for _ in 0..8 {
        let owner = super::derivatives::block(&mut gpu, &resources, shader);
        let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
        let crate::gpu::command::Command::Draw(draw) = &snapshot.commands()[0] else {
            panic!("draw")
        };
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
        gpu.tables();
        assert!(source.upgrade().is_none(), "native siblings must not retain their parent version");
        drop((first, second, repeated));
        executor.collect().unwrap();
        assert_eq!(gpu.live_bytes(resources.as_com_ref()).unwrap(), 0);
        assert_eq!(gpu.recording_usage(resources.as_com_ref()).unwrap(), (0, 0));
    }
}

/// A real native queue-submit validation error stays in Result and retains uncertain initialization.
#[test]
#[ignore = "requires a native WGPU adapter"]
fn initialization_submission_is_scoped_and_invalidates_all_compatible_facades_on_failure() {
    let (native, queue) = device();
    let core = Core::new(native.clone(), queue);
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(core.clone());
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::wgpu::Backend>::new(core.clone()).unwrap();
    let domain = gpu
        .group(Default::default(), neocogi_platform::render::abi::RenderGroupPermissions::default())
        .unwrap();
    let resources = domain.resources().into_result().unwrap();
    let image = gpu
        .create_texture(
            resources.as_com_ref(),
            GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Static),
            neocogi_com_sdk::ComOption::Some(neocogi_platform::render::source::Bytes::source(vec![255; 4]).as_com_ref()),
        )
        .into_result()
        .unwrap();
    let source = gpu.texture_snapshot(resources.as_com_ref(), image.as_com_ref()).unwrap();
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
    let mut compatible = crate::gpu::backends::wgpu::generic::Executor::new(core);
    assert!(
        compatible.prepare_texture(source.clone()).is_err(),
        "a Ready slot cannot bypass failed initialization through another facade"
    );
    drop((source, image, compatible));
    native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    assert!(executor.collect().is_err());
    assert_eq!(
        gpu.live_bytes(resources.as_com_ref()).unwrap(),
        4,
        "uncertain ownership must survive a callback until final idle teardown"
    );
    drop(executor);
    assert_eq!(gpu.live_bytes(resources.as_com_ref()).unwrap(), 0);
}

/// Queue writes refresh the same native destinations after completed upload owners release them.
#[test]
#[ignore = "requires a native WGPU adapter, including a software adapter"]
fn uploaded_resource_slots_keep_native_storage_across_queue_updates() {
    let (native, queue) = device();
    let scope = native.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone(), queue));
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::wgpu::Backend>::new(executor.core.clone()).unwrap();
    let domain = gpu.group(Default::default(), Default::default()).unwrap();
    let resources = domain.resources().into_result().unwrap();
    let mut buffer = gpu
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 17,
                usage: GpuBufferUsage::UNIFORM,
                update: GpuBufferUpdate::Dynamic,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    // Repeated uploads to level one exercise the same native
    // names and staging capacity with a nonzero byte offset.
    let mip = u32::from(cfg!(feature = "extended-rendering"));
    let size = Size { width: 2 << mip, height: 2 << mip };
    let mut image = gpu
        .create_texture(
            resources.as_com_ref(),
            GpuTextureDesc {
                mip_count: mip + 1,
                ..GpuTextureDesc::sampled_2d(size, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Dynamic)
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    // Pin two linear captures and the first texture. The last slot
    // cannot be reused while its native owner survives.
    let pinned = (
        gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap(),
        {
            crate::gpu::testing::write_buffer(&mut gpu, buffer.as_com_mut(), 0, &[0]).unwrap();
            gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap()
        },
        gpu.texture_snapshot(resources.as_com_ref(), image.as_com_ref()).unwrap(),
    );
    // Reserving native capacity must leave each unused slot immediately writable.
    for slot in [&pinned.0, &pinned.1] {
        executor.reserve_buffer(slot).unwrap();
        assert!(slot.native.idle());
    }
    let mut expected = None;
    for fill in 1..=8u8 {
        crate::gpu::testing::write_buffer(&mut gpu, buffer.as_com_mut(), 0, &[fill; 17]).unwrap();
        crate::gpu::testing::write_mip(&mut gpu, image.as_com_mut(), mip, Rect { x: 0, y: 0, width: 2, height: 2 }, &[fill; 16]).unwrap();
        let source = gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap();
        let pixels = gpu.texture_snapshot(resources.as_com_ref(), image.as_com_ref()).unwrap();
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
        crate::gpu::testing::write_buffer(&mut gpu, buffer.as_com_mut(), 0, &[fill; 4]).unwrap();
        assert!(matches!(gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()), Err(RENDER_E_BUSY)));
        assert_eq!(
            crate::gpu::testing::write_pixels(&mut gpu, image.as_com_mut(), Rect { x: 0, y: 0, width: 1, height: 1 }, &[fill; 4]),
            Err(RENDER_E_BUSY)
        );
        drop((backing, texture));
        executor.submit(None, Vec::new(), Vec::new(), Vec::new()).unwrap();
        native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        executor.collect().unwrap();
        crate::gpu::testing::write_buffer(&mut gpu, buffer.as_com_mut(), 0, &[fill; 4]).unwrap();
        crate::gpu::testing::write_pixels(&mut gpu, image.as_com_mut(), Rect { x: 0, y: 0, width: 1, height: 1 }, &[fill; 4]).unwrap();
    }
    drop((pinned, buffer, image));
    gpu.tables();
    executor.collect().unwrap();
    assert_eq!(gpu.live_bytes(resources.as_com_ref()).unwrap(), 0);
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

/// A GL fallback uses the last vertex even when the default wgpu adapter
/// on the same host uses Vulkan. Exercise the device selection and actual pixels.
#[cfg(all(feature = "extended-rendering", target_os = "linux"))]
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
        crate::gpu::backends::wgpu::generic::Executor::new(Core::with_flags(native.clone(), queue.clone(), adapter.get_downlevel_capabilities().flags));
    assert_eq!(<Backend as crate::gpu::native::NativeResources>::color_targets(&executor.core), 1);
    let color = |format| <Backend as crate::gpu::native::NativeResources>::attachment_limits(&executor.core, format).is_some();
    assert!(color(GpuTextureFormat::Rgba8Unorm));
    assert!(!color(GpuTextureFormat::R8Uint));
    assert!(!color(GpuTextureFormat::R32Uint));
    let mut gpu = Fixture::new(executor.core.clone()).unwrap();
    gl_sample_coverage(&mut gpu, &mut executor);
    gpu.set_stream_limit(executor.core.max_streams());
    let group = gpu
        .group(
            Default::default(),
            RenderGroupPermissions {
                color_slots: 1,
                write_color: true,
                write_resources: true,
                ..RenderGroupPermissions::none()
            },
        )
        .unwrap();
    let resources = group.resources().into_result().unwrap();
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
#[cfg(feature = "extended-rendering")]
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
#[cfg(feature = "extended-rendering")]
fn assert_fragment_depth(native: &wgpu::Device, queue: &wgpu::Queue) {
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone(), queue.clone()));
    let mut gpu = Fixture::new(executor.core.clone()).unwrap();
    crate::gpu::backends::wgpu::tests::compressed_limits(&mut gpu, native.features());
    let controller = gpu.group(Default::default(), RenderGroupPermissions::default()).unwrap();
    let resources = controller.resources().into_result().unwrap();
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
            .begin_view(frame.as_com_mut(), RenderViewRoot { local: root, target: root }, resources.as_com_ref())
            .into_result()
            .unwrap();
        gpu.clear_depth(view.as_com_mut(), 1.).into_result().unwrap();
        for (vertex, fragment, prepass) in [(b"first".as_slice(), entry, true), (b"next", b"red", false)] {
            let mut shader = |stage, name: &[u8]| {
                gpu.create_shader(resources.as_com_ref(), stage, source.as_com_ref(), NcCopyFromBufferOffset::new(0, name))
                    .unwrap()
            };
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
#[cfg(feature = "extended-rendering")]
#[test]
#[ignore = "requires a native wgpu adapter"]
fn fragment_depth_replaces_interpolated_depth_on_surviving_samples() {
    let (native, queue) = device();
    assert_fragment_depth(&native, &queue);
}

/// One public pipeline must choose two native layouts and then reuse
/// both, independent of texture identity. Compare real sampled pixels
/// and the identity of the executable retained by each prepared draw.
#[cfg(all(feature = "extended-rendering", target_endian = "little"))]
fn assert_float_layouts(native: &wgpu::Device, queue: &wgpu::Queue) {
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(native.clone(), queue.clone()));
    let mut gpu = Fixture::new(executor.core.clone()).unwrap();
    let controller = gpu.group(Default::default(), RenderGroupPermissions::default()).unwrap();
    let resources = controller.resources().into_result().unwrap();
    let code = Bytes::source(
        br#"(module (texture image fragment 0)
        (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
          (let p ((array vec2 3) (vec2 -1.0 -1.0) (vec2 3.0 -1.0) (vec2 -1.0 3.0)))
          (return (vec4 (index p i) 0.0 1.0)))
        (fragment fs () (returns vec4 (location 0)) (return (sample image (vec2 0.5)))))"#
            .to_vec(),
    );
    let mut shader = |stage, name: &[u8]| {
        gpu.create_shader(resources.as_com_ref(), stage, code.as_com_ref(), NcCopyFromBufferOffset::new(0, name))
            .unwrap()
    };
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
    let nearest = gpu.create_sampler(resources.as_com_ref(), Default::default()).into_result().unwrap();
    let linear = gpu
        .create_sampler(
            resources.as_com_ref(),
            GpuSamplerDesc {
                min_filter: GpuFilter::Linear,
                mag_filter: GpuFilter::Linear,
                ..Default::default()
            },
        )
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
        let desc = GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, format, GpuBufferUpdate::Static);
        let texture = gpu
            .create_texture(resources.as_com_ref(), desc, Some(input.as_com_ref()).into())
            .into_result()
            .unwrap();
        let mut frame = gpu.begin_frame().into_result().unwrap();
        let mut view = gpu
            .begin_view(frame.as_com_mut(), RenderViewRoot { local: rect, target: rect }, resources.as_com_ref())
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

#[cfg(all(feature = "extended-rendering", target_endian = "little"))]
#[test]
#[ignore = "requires a native wgpu adapter"]
fn float_sampling_reuses_compatible_pipeline_layouts() {
    let (native, queue) = device();
    assert_float_layouts(&native, &queue);
}

/// wgpu-hal GL accepts the mask parameter but ignores it. The capability
/// and a real COM pipeline request must both decline fixed coverage.
#[cfg(all(feature = "extended-rendering", target_os = "linux"))]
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
    let group = gpu
        .create_group(
            Default::default(),
            surface.as_com_ref(),
            RenderGroupPermissions {
                color_slots: 1,
                clear_color: true,
                write_color: true,
                write_resources: true,
                ..RenderGroupPermissions::none()
            },
        )
        .into_result()
        .unwrap();
    let resources = group.resources().into_result().unwrap();
    let source = Bytes::source(SHADER.as_bytes().to_vec());
    let mut compile = |stage, name: &[u8]| {
        gpu.create_shader(resources.as_com_ref(), stage, source.as_com_ref(), NcCopyFromBufferOffset::new(0, name))
            .unwrap()
    };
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
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: full, target: full }, resources.as_com_ref())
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
        .submit(Some(encoder.finish()), commands, vec![raster, target.clone()], Vec::new())
        .unwrap();
    let pixels = texture_pixels(&executor.core.device, &executor.core.queue, &target._texture, Dimensioni::new(4, 4));
    for (i, pixel) in pixels.as_chunks::<4>().0.iter().copied().enumerate() {
        assert_eq!(pixel, if i % 4 < 2 { [255; 4] } else { [0, 255, 0, 255] }, "resolved pixel {i}");
    }
}
