//! Real render, transfer and presentation in one ordered receipt.
use super::*;

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn reads_exact_earlier_output_across_alias_rewrite_and_blit() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let colors = attachments(device);
    let other = attachments(device);
    let first = select(device, &colors, 1);
    let alias = select(device, &colors, 1);
    let copy = select(device, &other, 1);
    let screen = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let consumer = |device: &mut IRenderDeviceWrapper, size| {
        let mut commands = clears(device, &screen, size, &[]);
        sample_image(device, &screen, &mut commands, Sample::Pass(PassIndex { value: 0 }, &colors[0]), false);
        commands
    };
    let camera = GpuPassInfo::window([0.; 4]);
    let mut batch = device.create_batch().into_result().unwrap();
    // No producer exists. An invalid addition cannot consume the window position.
    let mut draw = consumer(device, SIZE);
    assert_eq!(
        device
            .add_window_pass(batch.as_com_mut(), draw.as_com_mut(), camera, ComOption::None)
            .into_result(),
        Err(RENDER_E_STATE)
    );
    assert_eq!(
        add_clear(device, batch.as_com_mut(), first.as_com_ref(), pass(1, 0)).into_result(),
        Ok(PassIndex { value: 0 })
    );
    let region = GpuBlit {
        src: GpuAttachmentPoint::Color(0),
        dst: GpuAttachmentPoint::Color(0),
        src_rect: FULL,
        dst_rect: FULL,
        flip_x: false,
        flip_y: false,
        filter: GpuFilter::Nearest,
    };
    assert_eq!(
        device.add_blit(batch.as_com_mut(), alias.as_com_ref(), copy.as_com_ref(), region).into_result(),
        Ok(PassIndex { value: 1 })
    );
    let blue = GpuPassInfo::color([0., 0., 1., 1.]);
    assert_eq!(
        add_clear(device, batch.as_com_mut(), alias.as_com_ref(), blue).into_result(),
        Ok(PassIndex { value: 2 })
    );
    let mut draw = consumer(device, Size { width: SIZE.width + 1, ..SIZE });
    assert_eq!(
        device
            .add_window_pass(batch.as_com_mut(), draw.as_com_mut(), camera, ComOption::None)
            .into_result(),
        Err(RENDER_E_WINDOW_RETRY)
    );
    let mut draw = consumer(device, SIZE);
    assert_eq!(
        device
            .add_window_pass(batch.as_com_mut(), draw.as_com_mut(), camera, ComOption::Some(FULL))
            .into_result(),
        Ok(PassIndex { value: 3 })
    );
    assert_eq!(
        add_clear(device, batch.as_com_mut(), alias.as_com_ref(), blue).into_result(),
        Err(RENDER_E_STATE)
    );
    drop((alias, colors, other, screen));
    let work = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
    check_outcome(&work, "ordered window").unwrap();
    assert_eq!(work.accepted().into_result(), Ok(true));
    let again = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
    assert_eq!(again.accepted().into_result(), Ok(false));
    wait(device, &again, RENDER_E_STATE);
    wait(device, &work, NC_OK);
    let mut pixels = NcOutputBuffer::new();
    device
        .query_mut::<IRenderCompletionAbi>()
        .unwrap()
        .readback(work.as_com_ref(), pixels.output(0, 32))
        .into_result()
        .unwrap();
    assert_eq!(pixels.as_slice(), RED.repeat(8));
    assert_eq!(read(device, &first, 0, NC_OK), [BLUE; 8]);
    assert_eq!(read(device, &copy, 0, NC_OK), [RED; 8]);
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn preflight_failure_preserves_heads_and_large_batches_submit() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let colors = attachments(device);
    let target = select(device, &colors, 1);
    let fresh = attachments(device);
    let absent = select(device, &fresh, 1);
    submit(device, &target, pass(1, 0), None, NC_OK);
    let mut batch = device.create_batch().into_result().unwrap();
    let blue = GpuPassInfo::color([0., 0., 1., 1.]);
    assert_eq!(
        add_clear(device, batch.as_com_mut(), target.as_com_ref(), blue).into_result(),
        Ok(PassIndex { value: 0 })
    );
    assert_eq!(
        add_clear(device, batch.as_com_mut(), absent.as_com_ref(), pass(1, 1)).into_result(),
        Ok(PassIndex { value: 1 })
    );
    let work = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
    assert_eq!(work.accepted().into_result(), Ok(false));
    wait(device, &work, RENDER_E_STATE);
    assert_eq!(read(device, &target, 0, NC_OK), [RED; 8]);
    let mut full = device.create_batch().into_result().unwrap();
    for i in 0..257 {
        assert_eq!(
            add_clear(device, full.as_com_mut(), target.as_com_ref(), blue).into_result(),
            Ok(PassIndex { value: i })
        );
    }
    let work = device.submit_batch_result(full.as_com_mut()).into_result().unwrap();
    wait(device, &work, NC_OK);
    assert_eq!(read(device, &target, 0, NC_OK), [BLUE; 8]);
    let mut batch = device.create_batch().into_result().unwrap();
    let screen = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let foreign = |device: &mut IRenderDeviceWrapper| {
        let mut commands = clears(device, &screen, SIZE, &[]);
        sample_image(device, &screen, &mut commands, Sample::Pass(PassIndex { value: 0 }, &fresh[0]), false);
        commands
    };
    let camera = GpuPassInfo::window([0.; 4]);
    add_clear(device, batch.as_com_mut(), target.as_com_ref(), pass(1, 0)).into_result().unwrap();
    let mut draw = foreign(device);
    assert_eq!(
        device
            .add_window_pass(batch.as_com_mut(), draw.as_com_mut(), camera, ComOption::None)
            .into_result(),
        Err(RENDER_E_OWNER)
    );
    let mut discard = pass(1, 0);
    if let ComOption::Some(ops) = &mut discard.colors[0] {
        ops.store = GpuStore::Discard;
    }
    let mut discarded = device.create_batch().into_result().unwrap();
    add_clear(device, discarded.as_com_mut(), absent.as_com_ref(), discard).into_result().unwrap();
    let mut draw = foreign(device);
    assert_eq!(
        device
            .add_window_pass(discarded.as_com_mut(), draw.as_com_mut(), camera, ComOption::None)
            .into_result(),
        Err(RENDER_E_STATE)
    );
    drop((discarded, batch));
    assert_eq!(read(device, &target, 0, NC_OK), [BLUE; 8]);
}

/// A standalone undefined load must fail without reading a malformed
/// stream. The same load is legal after a store in its own explicit batch.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn single_load_rejects_undefined_contents_but_batch_loads_see_prior_stores() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let colors = attachments(device);
    let target = select(device, &colors, 1);
    for discarded in [false, true] {
        if discarded {
            let mut discard = pass(1, 0);
            let ComOption::Some(color) = &mut discard.colors[0] else { unreachable!() };
            color.store = GpuStore::Discard;
            submit(device, &target, discard, None, NC_OK);
        }
        let mut commands = clears(device, &target, EXTENT, &[]);
        let refused = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .submit_result(commands.as_com_mut(), pass(1, 1))
            .into_result()
            .unwrap();
        assert_eq!(refused.accepted().into_result(), Ok(false));
        wait(device, &refused, RENDER_E_STATE);
        let mut batch = device.create_batch().into_result().unwrap();
        for load in [0, 1] {
            assert_eq!(
                add_clear(device, batch.as_com_mut(), target.as_com_ref(), pass(1, load)).into_result(),
                Ok(PassIndex { value: u32::from(load) })
            );
        }
        let work = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
        wait(device, &work, NC_OK);
        assert_eq!(read(device, &target, 0, NC_OK), [RED; 8]);
    }
}

/// Reuse the original 44-byte B2 layout. Each 20-byte logical range
/// neighbors nonzero positions, so the native tail needs independent storage.
#[cfg(all(feature = "glow", not(target_arch = "wasm32")))]
#[ignore = "requires a native GLES3 display"]
#[test]
fn isolated_uniform_admission_precedes_all_uploads_and_survives_cache_pressure() {
    use crate::{gpu::backends::glow::WaitOverride, platform::testing::calls};
    use crate::render::abi::*;
    use crate::render::{
        geometry::{create_geometry, GpuGeometryDesc, GpuVertexStream},
        source::{Bytes, PipelineDesc},
    };
    use neocogi_com_sdk::NcCopyFromBufferOffset;
    let _session = native_session();
    // The two larger cases first exercise all 17 bindings in one plan,
    // then keep a first reader alive while acquiring the remaining sixteen.
    for (ranges, prior) in [(1u64, false), (17, false), (17, true)] {
        let bytes = (ranges - 1) * 256 + 44;
        let mut f = window();
        let gpu = &mut f.window.device;
        let colors = attachments(gpu);
        let output = select(gpu, &colors, 1);
        let target = output.as_com_ref();
        let code = Bytes::source(
            br#"(module
        (struct Values (a f32) (b f32) (c f32) (d f32) (red f32))
        (uniform values Values fragment 0)
        (vertex vs ((p vec2 (location 0))) (returns vec4 (builtin position)) (return (vec4 p 0.5 1.0)))
        (fragment fs () (returns vec4 (location 0)) (return (vec4 (. values red) 0.0 0.0 1.0))))"#
                .to_vec(),
        );
        let vs = gpu
            .create_shader(GpuShaderStage::Vertex, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
            .unwrap();
        let fs = gpu
            .create_shader(GpuShaderStage::Fragment, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
            .unwrap();
        let desc = PipelineDesc {
            vertex_buffers: vec![GpuVertexBufferLayout {
                slot: 0,
                stride: 8,
                step: GpuStepMode::Vertex,
            }],
            attributes: vec![GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32x2)],
            bindings: vec![GpuShaderBinding {
                stage: GpuShaderStage::Fragment,
                slot: 0,
                kind: GpuBindingKind::Uniform(20),
            }],
            ..Default::default()
        }
        .source()
        .unwrap();
        let pipeline = gpu
            .create_pipeline(target, desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
            .into_result()
            .unwrap();

        let root = FULL;
        let red: u8 = 20;
        let prefix: Vec<_> = [0., 0., 0., 0., f32::from(red) / 255., -1., -1., 3., -1., -1., 3.]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        let mut data = vec![0; bytes as usize];
        for row in data.chunks_mut(256) {
            row[..prefix.len()].copy_from_slice(&prefix);
        }
        let page = crate::gpu::testing::upload(gpu, GpuBufferUsage::VERTEX | GpuBufferUsage::UNIFORM, &data).unwrap();
        let mesh = create_geometry(
            &mut gpu.query_mut::<IRenderEncoderAbi>().unwrap(),
            GpuGeometryDesc {
                primitive: Default::default(),
                streams: &[Some(GpuVertexStream {
                    buffer: page.as_com_ref(),
                    offset: 20,
                    stride: 8,
                    element_count: 3,
                })],
                indices: None,
                ranges: &[GpuDrawRange { first: 0, count: 3 }],
            },
        )
        .unwrap();

        let record = |gpu: &mut IRenderDeviceWrapper, n: u64| {
            let mut view = crate::gpu::testing::region(&mut *gpu, target, RenderViewRoot { local: root, target: root })
                .into_result()
                .unwrap();
            gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
            // Revisit the first range after the nominal cache limit.
            for offset in (0..n).chain((n > 1).then_some(0)) {
                gpu.bind_uniform_buffer(
                    view.as_com_mut(),
                    GpuShaderStage::Fragment,
                    0,
                    page.as_com_ref(),
                    GpuBufferRange { offset: offset * 256, byte_len: 20 },
                )
                .into_result()
                .unwrap();
                gpu.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1).into_result().unwrap();
            }
            view
        };
        let p = pass(1, 0);
        let hold = prior.then(WaitOverride::pending);
        let mut earlier = None;
        if prior {
            let mut first = record(gpu, 1);
            let work = gpu
                .query_mut::<IRenderTargetsAbi>()
                .unwrap()
                .submit_result(first.as_com_mut(), p)
                .into_result()
                .unwrap();
            assert_eq!(work.accepted().into_result(), Ok(true));
            earlier = Some(work);
        }
        let mut draws = record(gpu, ranges);
        let _ = calls::take();
        let work = gpu
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .submit_result(draws.as_com_mut(), p)
            .into_result()
            .unwrap();
        let issued = calls::take();
        drop(hold);
        {
            assert_eq!(work.accepted().into_result(), Ok(true));
            assert_eq!(issued.writes, u64::from(!prior));
            assert_eq!(issued.copies, ranges - u64::from(prior));
            if let Some(earlier) = earlier {
                wait(gpu, &earlier, NC_OK);
            }
            wait(gpu, &work, NC_OK);
            assert_eq!(read(gpu, &output, 0, NC_OK), [[red, 0, 0, 255]; 8]);
        }
    }
}

/// Record three clears after a private blit on successive frames.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn leading_private_blit_and_public_draws_can_be_repeated() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let first = attachments(device);
    let source = select(device, &first, 1);
    let second = attachments(device);
    let destination = select(device, &second, 1);
    submit(device, &source, pass(1, 0), None, NC_OK);
    let screen = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let region = GpuBlit {
        src: GpuAttachmentPoint::Color(0),
        dst: GpuAttachmentPoint::Color(0),
        src_rect: FULL,
        dst_rect: FULL,
        flip_x: false,
        flip_y: false,
        filter: GpuFilter::Nearest,
    };
    for _ in 0..4 {
        let mut batch = device.create_batch().into_result().unwrap();
        device
            .add_blit(batch.as_com_mut(), source.as_com_ref(), destination.as_com_ref(), region)
            .into_result()
            .unwrap();
        let mut draws = clears(device, &screen, SIZE, &[(FULL, 0), (FULL, 1), (FULL, 2)]);
        device
            .add_window_pass(batch.as_com_mut(), draws.as_com_mut(), GpuPassInfo::window([0.; 4]), ComOption::None)
            .into_result()
            .unwrap();
        let work = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
        wait(device, &work, NC_OK);
        drop(work);
        device.maintain().unwrap();
    }
}

/// Draw a procedural background and an instanced quad, as in Orbit. Hold both
/// submissions through the final resource drops, then compare every pixel with
/// direct rendering. Each half exposes a different stale input if capture fails.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn list_captures_both_pending_revisions() {
    use crate::render::{
        abi::*,
        geometry::{create_geometry, GpuGeometryDesc, GpuVertexStream},
    };
    use crate::gpu::testing::{bind_uniform, upload};
    use neocogi_com_sdk::NcCopyFromBufferOffset;
    let _session = native_session();
    let mut host = window();
    let gpu = &mut host.window.device;
    let targets = [color_target(gpu, F::Rgba8Unorm), color_target(gpu, F::Rgba8Unorm)];
    let bytes = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>();
    for listed in [false, true] {
        let source = Bytes::source(
            br#"(module
          (struct Tint (rgba vec4))
          (uniform tint Tint fragment 0)
          (vertex sky ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
            (let p ((array vec2 3) (vec2 -1.0 -1.0) (vec2 3.0 -1.0) (vec2 -1.0 3.0)))
            (return (vec4 (index p i) 0.5 1.0)))
          (fragment color () (returns vec4 (location 0)) (return (. tint rgba)))
          (vertex quad ((p vec2 (location 0)) (d vec2 (location 1))) (returns vec4 (builtin position))
            (return (vec4 (+ p d) 0.5 1.0)))
          (fragment white () (returns vec4 (location 0)) (return (vec4 1.0))))"#
                .to_vec(),
        );
        let mut pipeline = |vs: &[u8], fs: &[u8], desc: PipelineDesc| {
            let mut shader = |stage, name: &[u8]| gpu.create_shader(stage, source.as_com_ref(), NcCopyFromBufferOffset::new(0, name)).unwrap();
            let vs = shader(GpuShaderStage::Vertex, vs);
            let fs = shader(GpuShaderStage::Fragment, fs);
            gpu.create_pipeline(targets[0].as_com_ref(), desc.source().unwrap().as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
                .into_result()
                .unwrap()
        };
        let sky = pipeline(
            b"sky",
            b"color",
            PipelineDesc {
                bindings: vec![GpuShaderBinding {
                    stage: GpuShaderStage::Fragment,
                    slot: 0,
                    kind: GpuBindingKind::Uniform(16),
                }],
                ..Default::default()
            },
        );
        let quad = pipeline(
            b"quad",
            b"white",
            PipelineDesc {
                vertex_buffers: vec![
                    GpuVertexBufferLayout {
                        slot: 0,
                        stride: 8,
                        step: GpuStepMode::Vertex,
                    },
                    GpuVertexBufferLayout {
                        slot: 1,
                        stride: 8,
                        step: GpuStepMode::Instance,
                    },
                ],
                attributes: (0..2)
                    .map(|slot| GpuVertexAttribute::stream(slot, slot, 0, GpuVertexFormat::Float32x2))
                    .collect(),
                ..Default::default()
            },
        );
        let positions = |gpu: &mut IRenderDeviceWrapper, x| {
            upload(
                gpu,
                GpuBufferUsage::VERTEX,
                &bytes(&[x, -1., x + 1., -1., x, 1., x, 1., x + 1., -1., x + 1., 1.]),
            )
            .unwrap()
        };
        let left = positions(gpu, -1.);
        let mut mesh = create_geometry(
            &mut gpu.query_mut::<IRenderEncoderAbi>().unwrap(),
            GpuGeometryDesc {
                primitive: Default::default(),
                streams: &[Some(GpuVertexStream {
                    buffer: left.as_com_ref(),
                    offset: 0,
                    stride: 8,
                    element_count: 6,
                })],
                indices: None,
                ranges: &[GpuDrawRange { first: 0, count: 6 }],
            },
        )
        .unwrap();
        drop(left);
        let mut builder = gpu.create_command_list_builder().into_result().unwrap();
        gpu.list_draw(builder.as_com_mut(), sky.as_com_ref(), 3, 1, 0).into_result().unwrap();
        gpu.list_draw_geometry(builder.as_com_mut(), quad.as_com_ref(), mesh.as_com_ref(), 0, 1)
            .into_result()
            .unwrap();
        let list = gpu.finish_command_list(builder.as_com_mut()).into_result().unwrap();
        #[cfg(feature = "glow")]
        let hold = crate::gpu::backends::glow::WaitOverride::pending();
        #[cfg(feature = "vulkan")]
        let hold = {
            use crate::gpu::backends::vulkan::surface_tests::{WindowScope, WINDOW_PROBE};
            let scope = WindowScope::start();
            WINDOW_PROBE.with_borrow_mut(|p| p.as_mut().unwrap().defer_retirement = true);
            scope
        };
        #[cfg(feature = "wgpu")]
        host.probe.local(gpu.as_com_mut()).unwrap().hold_graphics(true);
        let work = [0, 1].map(|i| {
            if i == 1 {
                let right = positions(gpu, 0.);
                gpu.set_geometry_stream(
                    mesh.as_com_mut(),
                    0,
                    right.as_com_ref(),
                    GpuVertexStreamInfo { offset: 0, stride: 8, element_count: 6 },
                )
                .into_result()
                .unwrap();
            }
            let instances = upload(gpu, GpuBufferUsage::VERTEX, &[0; 8]).unwrap();
            let mut view = gpu.begin_pass(targets[i].as_com_ref(), EXTENT).into_result().unwrap();
            let tint = bytes(&[[1., 0., 0., 1.], [0., 1., 0., 1.]][i]);
            let _camera = bind_uniform(gpu, &mut view, GpuShaderStage::Fragment, 0, &tint).unwrap();
            gpu.bind_instance_buffer(
                view.as_com_mut(),
                1,
                instances.as_com_ref(),
                GpuVertexStreamInfo { offset: 0, stride: 8, element_count: 1 },
            )
            .into_result()
            .unwrap();
            if listed {
                gpu.execute_list(view.as_com_mut(), list.as_com_ref()).into_result().unwrap();
            } else {
                gpu.bind_pipeline(view.as_com_mut(), sky.as_com_ref()).into_result().unwrap();
                gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
                gpu.bind_pipeline(view.as_com_mut(), quad.as_com_ref()).into_result().unwrap();
                gpu.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1).into_result().unwrap();
            }
            let work = gpu
                .query_mut::<IRenderTargetsAbi>()
                .unwrap()
                .submit_result(view.as_com_mut(), pass(1, 0))
                .into_result()
                .unwrap();
            assert_eq!(work.accepted().into_result(), Ok(true));
            work
        });
        drop((list, mesh, sky, quad));
        #[cfg(any(feature = "glow", feature = "vulkan"))]
        drop(hold);
        #[cfg(feature = "wgpu")]
        host.probe.local(gpu.as_com_mut()).unwrap().hold_graphics(false);
        for receipt in &work {
            wait(gpu, receipt, NC_OK);
        }
        assert_eq!(read(gpu, &targets[0], 0, NC_OK), [WHITE, WHITE, RED, RED].repeat(2));
        assert_eq!(read(gpu, &targets[1], 0, NC_OK), [GREEN, GREEN, WHITE, WHITE].repeat(2));
    }
}
