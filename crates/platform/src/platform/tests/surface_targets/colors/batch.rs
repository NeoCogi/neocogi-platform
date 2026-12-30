//! Real render, transfer and presentation in one ordered receipt.
use super::*;
use neocogi_com_sdk::NC_E_OUT_OF_RANGE;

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
    let empty = stream(vec![]);
    let consumer = stream(vec![sample_block(device, &screen, Sample::Pass(0, &colors[0]), false)]);
    let camera = GpuPassInfo::window(SIZE, 9, 1, [0.; 4]);
    let mut batch = device.create_batch().into_result().unwrap();
    // No producer exists. An invalid addition cannot consume the window position.
    assert_eq!(
        device
            .add_window_pass(batch.as_com_mut(), camera, consumer.as_com_ref(), ComOption::None)
            .into_result(),
        Err(RENDER_E_STATE)
    );
    assert_eq!(
        device
            .add_pass(batch.as_com_mut(), first.as_com_ref(), pass(1, 0), empty.as_com_ref())
            .into_result(),
        Ok(0)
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
        Ok(1)
    );
    let blue = GpuPassInfo::color(EXTENT, 2, 0, [0., 0., 1., 1.]);
    assert_eq!(
        device.add_pass(batch.as_com_mut(), alias.as_com_ref(), blue, empty.as_com_ref()).into_result(),
        Ok(2)
    );
    let mut stale = camera;
    stale.size.width -= 1;
    assert_eq!(
        device
            .add_window_pass(batch.as_com_mut(), stale, consumer.as_com_ref(), ComOption::None)
            .into_result(),
        Err(RENDER_E_WINDOW_RETRY)
    );
    assert_eq!(
        device
            .add_window_pass(batch.as_com_mut(), camera, consumer.as_com_ref(), ComOption::Some(FULL))
            .into_result(),
        Ok(3)
    );
    assert_eq!(
        device.add_pass(batch.as_com_mut(), alias.as_com_ref(), blue, empty.as_com_ref()).into_result(),
        Err(RENDER_E_STATE)
    );
    drop((consumer, empty, alias, colors, other, screen));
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
fn preflight_failure_preserves_committed_heads_and_bounds_the_whole_builder() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let colors = attachments(device);
    let target = select(device, &colors, 1);
    let fresh = attachments(device);
    let absent = select(device, &fresh, 1);
    let empty = stream(vec![]);
    submit(device, &target, pass(1, 0), vec![], NC_OK);
    let mut batch = device.create_batch().into_result().unwrap();
    let blue = GpuPassInfo::color(EXTENT, 2, 0, [0., 0., 1., 1.]);
    assert_eq!(
        device.add_pass(batch.as_com_mut(), target.as_com_ref(), blue, empty.as_com_ref()).into_result(),
        Ok(0)
    );
    assert_eq!(
        device
            .add_pass(batch.as_com_mut(), absent.as_com_ref(), pass(1, 1), empty.as_com_ref())
            .into_result(),
        Ok(1)
    );
    let work = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
    assert_eq!(work.accepted().into_result(), Ok(false));
    wait(device, &work, RENDER_E_STATE);
    assert_eq!(read(device, &target, 0, NC_OK), [RED; 8]);
    let mut full = device.create_batch().into_result().unwrap();
    for i in 0..256 {
        assert_eq!(
            device.add_pass(full.as_com_mut(), target.as_com_ref(), blue, empty.as_com_ref()).into_result(),
            Ok(i)
        );
    }
    assert_eq!(
        device.add_pass(full.as_com_mut(), target.as_com_ref(), blue, empty.as_com_ref()).into_result(),
        Err(NC_E_OUT_OF_RANGE)
    );
    let impossible = device.submit_batch_result(full.as_com_mut()).into_result().unwrap();
    wait(device, &impossible, NC_E_OUT_OF_RANGE);
    let mut batch = device.create_batch().into_result().unwrap();
    let screen = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let foreign = stream(vec![sample_block(device, &screen, Sample::Pass(0, &fresh[0]), false)]);
    let camera = GpuPassInfo::window(SIZE, 2, 1, [0.; 4]);
    device
        .add_pass(batch.as_com_mut(), target.as_com_ref(), blue, empty.as_com_ref())
        .into_result()
        .unwrap();
    assert_eq!(
        device
            .add_window_pass(batch.as_com_mut(), camera, foreign.as_com_ref(), ComOption::None)
            .into_result(),
        Err(RENDER_E_OWNER)
    );
    let mut discard = pass(1, 0);
    if let ComOption::Some(ops) = &mut discard.colors[0] {
        ops.store = GpuStore::Discard;
    }
    let mut discarded = device.create_batch().into_result().unwrap();
    device
        .add_pass(discarded.as_com_mut(), absent.as_com_ref(), discard, empty.as_com_ref())
        .into_result()
        .unwrap();
    assert_eq!(
        device
            .add_window_pass(discarded.as_com_mut(), camera, foreign.as_com_ref(), ComOption::None)
            .into_result(),
        Err(RENDER_E_STATE)
    );
    drop((discarded, batch));
    assert_eq!(read(device, &target, 0, NC_OK), [RED; 8]);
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
    let empty = stream(vec![]);
    for discarded in [false, true] {
        if discarded {
            let mut discard = pass(1, 0);
            let ComOption::Some(color) = &mut discard.colors[0] else { unreachable!() };
            color.store = GpuStore::Discard;
            submit(device, &target, discard, vec![], NC_OK);
        }
        let malformed = GpuPassInfo { block_count: 1, ..pass(1, 1) };
        let refused = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .submit_result(target.as_com_ref(), malformed, empty.as_com_ref())
            .into_result()
            .unwrap();
        assert_eq!(refused.accepted().into_result(), Ok(false));
        wait(device, &refused, RENDER_E_STATE);
        let mut batch = device.create_batch().into_result().unwrap();
        for load in [0, 1] {
            assert_eq!(
                device
                    .add_pass(batch.as_com_mut(), target.as_com_ref(), pass(1, load), empty.as_com_ref())
                    .into_result(),
                Ok(u32::from(load))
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
    for (ranges, extra, prior) in [(1u64, 0, false), (1, 31, false), (1, 32, false), (17, 544, false), (17, 544, true)] {
        let bytes = (ranges - 1) * 256 + 44;
        let limit = 3 * (bytes + bytes.next_multiple_of(16)) + extra;
        let mut f = window_with_budget(RenderBudget {
            linear_backing_bytes: limit,
            ..Default::default()
        });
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
            attributes: vec![GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32, 2, GpuVertexConversion::Float)],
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
        let mut buffer = gpu
            .create_buffer(
                GpuBufferDesc {
                    byte_len: bytes,
                    usage: GpuBufferUsage::VERTEX | GpuBufferUsage::UNIFORM | GpuBufferUsage::COPY_SRC,
                    memory: GpuMemory::Upload,
                },
                ComOption::None,
            )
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
        let page = crate::gpu::testing::upload_page(gpu, buffer.as_com_mut(), &data).unwrap();
        let mesh = create_geometry(
            &mut gpu.query_mut::<IRenderEncoderAbi>().unwrap(),
            GpuGeometryDesc {
                primitive: Default::default(),
                streams: &[Some(GpuVertexStream {
                    page: page.as_com_ref(),
                    offset: 20,
                    stride: 8,
                    element_count: 3,
                })],
                indices: None,
                ranges: &[GpuDrawRange { first: 0, count: 3 }],
            },
        )
        .unwrap();

        let mut record = |n: u64| {
            let mut frame = gpu.begin_frame().into_result().unwrap();
            let mut view = gpu
                .begin_view(frame.as_com_mut(), target, RenderViewRoot { local: root, target: root })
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
            gpu.end_view(view.as_com_mut()).into_result().unwrap();
            let owner = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
            gpu.end_frame(frame.as_com_mut()).into_result().unwrap();

            stream(vec![owner])
        };
        let first = prior.then(|| record(1));
        let draws = record(ranges);
        let mut p = pass(1, 0);
        p.block_count = 1;
        let hold = prior.then(WaitOverride::pending);
        let mut earlier = None;
        if let Some(first) = first {
            let work = gpu
                .query_mut::<IRenderTargetsAbi>()
                .unwrap()
                .submit_result(target, p, first.as_com_ref())
                .into_result()
                .unwrap();
            assert_eq!(work.accepted().into_result(), Ok(true));
            earlier = Some(work);
        }
        let _ = calls::take();
        let work = gpu
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .submit_result(target, p, draws.as_com_ref())
            .into_result()
            .unwrap();
        let writes = calls::take().writes;
        drop(hold);
        if extra < 32 {
            assert_eq!(writes, 0, "limit={limit}");
            assert_eq!(work.accepted().into_result(), Ok(false));
            wait(gpu, &work, NC_E_OUT_OF_RANGE);
            let again = gpu
                .query_mut::<IRenderTargetsAbi>()
                .unwrap()
                .submit_result(target, p, draws.as_com_ref())
                .into_result()
                .unwrap();
            assert_eq!(again.accepted().into_result(), Ok(false));
            wait(gpu, &again, NC_E_OUT_OF_RANGE);
            assert_eq!(calls::take().writes, 0);
        } else {
            assert_eq!(work.accepted().into_result(), Ok(true));
            assert_eq!(writes, if prior { ranges - 1 } else { 1 + ranges });
            if let Some(earlier) = earlier {
                wait(gpu, &earlier, NC_OK);
            }
            wait(gpu, &work, NC_OK);
            assert_eq!(read(gpu, &output, 0, NC_OK), [[red, 0, 0, 255]; 8]);
        }
    }
}

/// The first operation uses private blit storage. All three following
/// public blocks must nevertheless get independent reusable columns.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn leading_private_blit_preserves_public_column_reuse() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let first = attachments(device);
    let source = select(device, &first, 1);
    let second = attachments(device);
    let destination = select(device, &second, 1);
    submit(device, &source, pass(1, 0), vec![], NC_OK);
    let screen = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let blocks: Vec<_> = (0..3).map(|i| clear_block(device, &screen, FULL, i)).collect();
    let account = native
        .probe
        .local(device.as_com_mut())
        .unwrap()
        .snapshot(blocks[0].as_com_ref())
        .unwrap()
        .account()
        .clone();
    let draws = stream(blocks);
    let region = GpuBlit {
        src: GpuAttachmentPoint::Color(0),
        dst: GpuAttachmentPoint::Color(0),
        src_rect: FULL,
        dst_rect: FULL,
        flip_x: false,
        flip_y: false,
        filter: GpuFilter::Nearest,
    };
    let initial = account.native_misses.get();
    for _ in 0..4 {
        let mut batch = device.create_batch().into_result().unwrap();
        device
            .add_blit(batch.as_com_mut(), source.as_com_ref(), destination.as_com_ref(), region)
            .into_result()
            .unwrap();
        device
            .add_window_pass(
                batch.as_com_mut(),
                GpuPassInfo::window(SIZE, 1, 3, [0.; 4]),
                draws.as_com_ref(),
                ComOption::None,
            )
            .into_result()
            .unwrap();
        let work = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
        wait(device, &work, NC_OK);
        drop(work);
        device.maintain().unwrap();
        assert_eq!(account.native_misses.get(), initial + 3);
    }
}
