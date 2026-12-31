//! Capture canonical position and an otherwise unused varying through
//! an actual linked vertex program. Validate results on the public ABI.
use super::*;
use crate::gpu::testing::feedback::{expected, pipeline, record};
use neocogi_com_sdk::{NC_E_NOT_FOUND, NC_E_OUT_OF_RANGE};
type Device = ComBox<IRenderDeviceAbi>;
type Resources = ComArc<IRenderSurfaceAbi>;
type Work = ComBox<IGpuSubmissionAbi>;

/// Ordered readback through COPY_SRC checks the actual immutable registration.
pub(super) fn bytes(device: &mut Device, buffer: &ComBox<IImmutableGpuBufferAbi>) -> Vec<u8> {
    let len = buffer.desc().into_result().unwrap().byte_len;
    let read = device
        .query_mut::<IRenderTransferAbi>()
        .unwrap()
        .read_immutable_buffer_result(buffer.as_com_ref(), GpuBufferRange { offset: 0, byte_len: len })
        .into_result()
        .unwrap();
    result_bytes(device, &read, len)
}

fn result_bytes(device: &mut Device, read: &Work, len: u64) -> Vec<u8> {
    wait(device, read, NC_OK);
    let mut data = NcOutputBuffer::new();
    device
        .query_mut::<IRenderCompletionAbi>()
        .unwrap()
        .readback(read.as_com_ref(), data.output(0, len as usize))
        .into_result()
        .unwrap();
    data.into_vec()
}
/// Repeated occurrences must never share output cursors.
#[com_object(persist = false, interfaces(IRenderStream))]
struct Repeat {
    /// Replayed for each submitted stream position.
    block: ComBox<IRenderViewBlockAbi>,
}
impl IRenderStream for Repeat {
    fn view(&self, _: u64, _: u32) -> ComResult<neocogi_com_sdk::ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        ComResult::Ok(self.block.as_com_ref())
    }
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn capture_complete_primitives_and_reuse_written_prefixes() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let caps = device.capabilities().into_result().unwrap();
    let limits = caps.limits().into_result().unwrap();
    let support = caps.feature(GpuFeature::TransformFeedback).into_result().unwrap();
    #[cfg(feature = "glow")]
    assert_eq!(support, GpuSupport::Native);
    if support == GpuSupport::Unsupported {
        eprintln!("Transform feedback unsupported, verified zero buffer limit");
        assert_eq!(limits.feedback_buffers, 0);
        return;
    }
    assert_eq!(
        (limits.feedback_buffers, limits.feedback_components, limits.feedback_separate_components),
        (4, 64, 4)
    );
    eprintln!("Native transform feedback enabled, exercising both layouts");
    let target = color_target(device, F::Rgba8Unorm);
    for (separate, empty_root) in [(false, false), (true, false), (false, true)] {
        let root = if empty_root {
            Rect {
                x: EXTENT.width,
                y: EXTENT.height,
                width: 0,
                height: 0,
            }
        } else {
            FULL
        };
        let resources = target.clone();
        let stream = ComArc::<IRenderStreamAbi>::new(Repeat {
            block: record(device, &resources, separate, root),
        });
        let issue = |device: &mut Device, n| {
            device
                .query_mut::<IRenderTargetsAbi>()
                .unwrap()
                .submit_result(target.as_com_ref(), GpuPassInfo::color(EXTENT, 1, n, [0.; 4]), stream.as_com_ref())
                .into_result()
                .unwrap()
        };
        let repeated = issue(device, 3);
        wait(device, &repeated, NC_OK);
        #[cfg(feature = "glow")]
        let core = native.probe.local(device.as_com_mut()).unwrap().physical().clone();
        #[cfg(feature = "glow")]
        let gl = core.dispatch();
        #[cfg(feature = "glow")]
        use glow::HasContext;
        #[cfg(feature = "glow")]
        let bindings = [glow::COPY_WRITE_BUFFER, glow::COPY_READ_BUFFER, glow::TRANSFORM_FEEDBACK_BUFFER];
        #[cfg(feature = "glow")]
        // SAFETY: the test owns this selected context and the inactive object.
        let (object, buffers) = unsafe {
            core.current().unwrap();
            let object = gl.create_transform_feedback().unwrap();
            gl.bind_transform_feedback(glow::TRANSFORM_FEEDBACK, Some(object));
            let buffers = bindings.map(|target| {
                let buffer = gl.create_buffer().unwrap();
                gl.bind_buffer(target, Some(buffer));
                buffer
            });
            (object, buffers)
        };
        #[cfg(feature = "glow")]
        // SAFETY: this generation and all four host objects are still live.
        let preserved = || unsafe {
            assert_eq!(gl.get_parameter_transform_feedback(glow::TRANSFORM_FEEDBACK_BINDING), Some(object));
            assert_eq!(gl.get_parameter_buffer(glow::COPY_WRITE_BUFFER_BINDING), Some(buffers[0]));
            assert_eq!(gl.get_parameter_buffer(glow::COPY_READ_BUFFER_BINDING), Some(buffers[1]));
            assert_eq!(gl.get_parameter_buffer(glow::TRANSFORM_FEEDBACK_BUFFER_BINDING), Some(buffers[2]));
        };
        let work = issue(device, 2);
        #[cfg(feature = "glow")]
        preserved();
        let info = |device: &mut Device| {
            device
                .query_mut::<IRenderCompletionAbi>()
                .unwrap()
                .feedback_info(
                    work.as_com_ref(),
                    GpuResultIndex {
                        pass_index: 0,
                        block_index: 0,
                        operation: 1,
                    },
                    0,
                )
                .into_result()
        };
        assert_eq!(info(device), Err(RENDER_E_BUSY));
        wait(device, &work, NC_OK);
        #[cfg(feature = "glow")]
        // SAFETY: the same current context owns these host bindings.
        unsafe {
            preserved();
            gl.bind_transform_feedback(glow::TRANSFORM_FEEDBACK, None);
            gl.delete_transform_feedback(object);
            for buffer in buffers {
                gl.delete_buffer(buffer);
            }
        }
        for block_index in 0..2 {
            let at = |operation| GpuResultIndex { pass_index: 0, block_index, operation };
            {
                let mut c = device.query_mut::<IRenderCompletionAbi>().unwrap();
                assert_eq!(c.query_result(work.as_com_ref(), at(0)).into_result(), Ok(u64::from(!separate && !empty_root)));
                assert_eq!(c.query_result(work.as_com_ref(), at(2)).into_result(), Ok(3));
                assert_eq!(c.query_result(work.as_com_ref(), at(1)).into_result(), Err(NC_E_INVALID_ARG));
                assert_eq!(c.feedback_info(work.as_com_ref(), at(0), 0).into_result(), Err(NC_E_INVALID_ARG));
                assert_eq!(c.feedback_info(work.as_com_ref(), at(3), 0).into_result().unwrap().byte_len, 0);
                assert_eq!(c.feedback_buffer(work.as_com_ref(), at(3), 0).into_result().err(), Some(NC_E_NOT_FOUND));
            }
            for slot in 0..if separate { 2 } else { 1 } {
                check_slot(device, &work, at(1), slot, &expected(separate, slot));
            }
        }
        assert_eq!(read(device, &target, 0, NC_OK), vec![if separate || empty_root { [0; 4] } else { GREEN }; 8]);
        let slot = u32::from(separate);
        let index = GpuResultIndex {
            pass_index: 0,
            block_index: 0,
            operation: 1,
        };
        let buffer = device
            .query_mut::<IRenderCompletionAbi>()
            .unwrap()
            .feedback_buffer(work.as_com_ref(), index, slot)
            .into_result()
            .unwrap();
        let replay = replay_positions(device, &resources, buffer.upcast::<IGpuBufferAbi>(), separate, 9);
        submit(device, &target, pass(1, 0), vec![replay], NC_OK);
        assert_eq!(read(device, &target, 0, NC_OK), vec![BLUE; 8]);
        drop((resources, stream));
        device.maintain().unwrap();
        assert!(info(device).is_ok());
    }
}

/// Record exactly one triangle. The separate outputs are three vec2 IDs
/// and three vec4 positions. The latter can be replayed without conversion.
#[cfg(all(feature = "glow", target_os = "linux"))]
fn capture_triangle(device: &mut Device, resources: &Resources) -> (ComArc<IRenderStreamAbi>, GpuResultIndex) {
    let p = pipeline(device, resources, GpuFeedbackMode::Separate, true);
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device
        .begin_view(frame.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: FULL, target: FULL })
        .into_result()
        .unwrap();
    device.bind_pipeline(view.as_com_mut(), p.as_com_ref()).into_result().unwrap();
    let operation = device
        .begin_transform_feedback(view.as_com_mut(), GpuFeedbackPrimitive::Triangles, NcCopyFromBufferOffset::new(0, &[24, 48]))
        .into_result()
        .unwrap();
    device.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    device.end_transform_feedback(view.as_com_mut(), operation).into_result().unwrap();
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let block = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    (stream(vec![block]), GpuResultIndex { pass_index: 0, block_index: 0, operation })
}

/// Measure actual GL allocation calls on both sides of feedback registration.
/// A successful replay alone would also pass with a lazy first allocation.
#[cfg(all(test, feature = "glow", target_os = "linux"))]
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn feedback_buffer_reserves_before_return_and_retries() {
    use crate::{gpu::endpoint::NativeDevice, platform::testing::calls};
    use neocogi_com_sdk::NC_E_OUT_OF_MEMORY;

    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let caps = device.capabilities().into_result().unwrap();
    assert_eq!(caps.feature(GpuFeature::TransformFeedback).into_result(), Ok(GpuSupport::Native));
    let target = color_target(device, F::Rgba8Unorm);
    let resources = target.clone();
    let (stream, index) = capture_triangle(device, &resources);
    let work = device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .submit_result(target.as_com_ref(), GpuPassInfo::color(EXTENT, 1, 1, [0.; 4]), stream.as_com_ref())
        .into_result()
        .unwrap();
    let register = |device: &mut Device, slot| {
        device
            .query_mut::<IRenderCompletionAbi>()
            .unwrap()
            .feedback_buffer(work.as_com_ref(), index, slot)
            .into_result()
    };
    let info = |device: &mut Device| {
        device
            .query_mut::<IRenderCompletionAbi>()
            .unwrap()
            .feedback_info(work.as_com_ref(), index, 1)
            .into_result()
    };
    assert_eq!(register(device, 1).err(), Some(RENDER_E_BUSY));
    wait(device, &work, NC_OK);
    let positions = info(device).unwrap();
    assert_eq!((positions.byte_len, positions.stride, positions.element_count), (48, 16, 3));

    // Retire earlier captures before observing this one.
    device.maintain().unwrap();

    calls::take();
    assert_eq!(register(device, 2).err(), Some(NC_E_OUT_OF_RANGE));
    assert_eq!(calls::take().vertex_stores_48(), 0);

    for (inject, status, stores) in [
        (NativeDevice::fail_next_reservation as fn(&mut NativeDevice), RENDER_E_BACKEND, 0),
        (NativeDevice::fail_next_buffer_registration, NC_E_OUT_OF_MEMORY, 1),
    ] {
        inject(native.probe.local(device.as_com_mut()).unwrap());
        assert_eq!(register(device, 1).err(), Some(status));
        assert_eq!(calls::take().vertex_stores_48(), stores);
        // Even an allocated store has no submitted use. Failure must
        // release it before returning, without any maintenance call.
        assert_eq!(info(device), Ok(positions));
    }

    let buffer = register(device, 1).unwrap();
    assert_eq!(calls::take().vertex_stores_48(), 1);
    let replay = replay_positions(device, &resources, buffer.upcast::<IGpuBufferAbi>(), true, positions.element_count);
    submit(device, &target, pass(1, 0), vec![replay], NC_OK);
    assert_eq!(calls::take().vertex_stores_48(), 0);
    assert_eq!(read(device, &target, 0, NC_OK), vec![BLUE; 8]);
}

/// A destination without ordinary COPY_DST still accepts the dedicated store.
fn check_slot(device: &mut Device, work: &Work, index: GpuResultIndex, slot: u32, expected: &[u8]) {
    let mut completion = device.query_mut::<IRenderCompletionAbi>().unwrap();
    let info = completion.feedback_info(work.as_com_ref(), index, slot).into_result().unwrap();
    assert_eq!(
        (info.byte_len, info.stride, info.element_count),
        (expected.len() as u64, expected.len() as u32 / 9, 9)
    );
    let buffer = completion.feedback_buffer(work.as_com_ref(), index, slot).into_result().unwrap();
    let desc = buffer.desc().into_result().unwrap();
    assert_eq!(desc.usage, GpuBufferUsage::VERTEX);
    assert_eq!(bytes(device, &buffer), expected);
    let mut dst = device
        .create_writable_buffer(GpuBufferDesc {
                byte_len: info.byte_len + 8,
                usage: GpuBufferUsage::NONE,
            })
        .into_result()
        .unwrap();
    let attempt = |device: &mut Device, dst: &mut ComBox<IWritableGpuBufferAbi>, operation, offset| {
        device
            .query_mut::<IRenderCompletionAbi>()
            .unwrap()
            .store_feedback_result(work.as_com_ref(), GpuResultIndex { operation, ..index }, slot, dst.as_com_mut(), offset)
            .into_result()
            .unwrap()
    };
    // No other use supplies a native usage flag in this case.
    let mut only = device
        .create_writable_buffer(GpuBufferDesc {
                byte_len: info.byte_len,
                usage: GpuBufferUsage::NONE,
            })
        .into_result()
        .unwrap();
    let dedicated = attempt(device, &mut only, 1, 0);
    wait(device, &dedicated, NC_OK);
    let ordinary = device
        .query_mut::<IRenderTransferAbi>()
        .unwrap()
        .copy_buffer_result(
            buffer.query_ref::<IGpuBufferAbi>().unwrap(),
            only.as_com_mut(),
            GpuBufferCopy {
                src_offset: 0,
                dst_offset: 0,
                byte_len: info.byte_len,
            },
        )
        .into_result()
        .unwrap();
    wait(device, &ordinary, NC_OK);
    let bad = attempt(device, &mut dst, 1, 1);
    wait(device, &bad, NC_E_INVALID_ARG);
    let overflow = attempt(device, &mut dst, 1, 12);
    wait(device, &overflow, NC_E_OUT_OF_RANGE);
    let store = device
        .query_mut::<IRenderCompletionAbi>()
        .unwrap()
        .store_feedback_result(work.as_com_ref(), index, slot, dst.as_com_mut(), 4)
        .into_result()
        .unwrap();
    wait(device, &store, NC_OK);
    let mut padded = vec![0; expected.len() + 8];
    padded[4..4 + expected.len()].copy_from_slice(expected);
    let noop = attempt(device, &mut dst, 3, info.byte_len + 8);
    wait(device, &noop, NC_OK);
    let len = padded.len() as u64;
    let read = device.query_mut::<IRenderTransferAbi>().unwrap().read_writable_buffer_result(dst.as_com_ref(), GpuBufferRange { offset: 0, byte_len: len }).into_result().unwrap();
    assert_eq!(result_bytes(device, &read, len), padded);
}

/// Floating-point positions encoded as raw RGBA8 bytes must survive image
/// copies and native vertex fetch. A CPU mirror alone cannot satisfy this draw.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn texture_bytes_become_vertex_positions_without_conversion() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let target = color_target(device, F::Rgba8Unorm);
    let mut data: Vec<_> = [-1., -1., 0.5, 1., 3., -1., 0.5, 1., -1., 3., 0.5, 1.].into_iter().flat_map(f32::to_le_bytes).collect();
    data.resize(256, 0x7d);
    let input = device.append_buffer(GpuBufferUsage::NONE, NcCopyFromBufferOffset::new(0, &data)).into_result().unwrap();
    let desc = GpuTextureDesc {
        usage: GpuTextureUsage::COPY_SRC | GpuTextureUsage::COPY_DST,
        ..GpuTextureDesc::sampled_2d(Size { width: 64, height: 1 }, F::Rgba8Unorm, GpuTextureUpdate::Device)
    };
    let mut a = device.create_texture(desc, ComOption::None).into_result().unwrap();
    let mut b = device.create_texture(desc, ComOption::None).into_result().unwrap();
    let mut vertices = device.create_writable_buffer(GpuBufferDesc { usage: GpuBufferUsage::VERTEX, byte_len: 256 }).into_result().unwrap();
    let region = GpuTextureRegion { x: 0, y: 0, z: 0, mip: 0, width: 64, height: 1, depth: 1 };
    let layout = GpuImageLayout::tightly_packed(256, 1).unwrap();
    let mut queue = device.query_mut::<IRenderTransferAbi>().unwrap();
    let unpack = queue.copy_buffer_to_texture_result(input.query_ref::<IGpuBufferAbi>().unwrap(), layout, a.as_com_mut(), region).into_result().unwrap();
    let copy = queue.copy_texture_result(a.as_com_ref(), b.as_com_mut(), GpuTextureCopy { src: region, dst: region }).into_result().unwrap();
    let pack = queue.copy_texture_to_buffer_result(b.as_com_ref(), region, vertices.as_com_mut(), layout).into_result().unwrap();
    drop((input, a, b));
    for work in [unpack, copy, pack] {
        wait(device, &work, NC_OK);
    }
    let block = replay_positions(device, &target, vertices.upcast::<IGpuBufferAbi>(), true, 3);
    submit(device, &target, pass(1, 0), vec![block], NC_OK);
    assert_eq!(read(device, &target, 0, NC_OK), vec![BLUE; 8]);
}

/// Rebind a captured prefix as geometry, then release the public buffer
/// and draw through the geometry's retained vertex registration.
fn replay_positions(
    device: &mut Device,
    resources: &Resources,
    buffer: ComBox<IGpuBufferAbi>,
    separate: bool,
    element_count: u32,
) -> ComBox<IRenderViewBlockAbi> {
    use crate::render::geometry::{create_geometry, GpuGeometryDesc, GpuVertexStream};
    let (stride, offset) = if separate { (16, 0) } else { (24, 8) };
    let geometry = create_geometry(
        &mut device.query_mut::<IRenderEncoderAbi>().unwrap(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[Some(GpuVertexStream {
                buffer: buffer.as_com_ref(),
                offset: 0,
                stride,
                element_count,
            })],
            indices: None,
            ranges: &[GpuDrawRange { first: 0, count: 3 }],
        },
    )
    .unwrap();
    drop(buffer);
    let source = Bytes::source(
        br#"(module
        (vertex vs ((p vec4 (location 0))) (returns vec4 (builtin position)) (return p))
        (fragment fs () (returns vec4 (location 0)) (return (vec4 0.0 0.0 1.0 1.0))))"#
            .to_vec(),
    );
    let mut shader = |stage, entry: &[u8]| device.create_shader(stage, source.as_com_ref(), NcCopyFromBufferOffset::new(0, entry)).unwrap();
    let vs = shader(GpuShaderStage::Vertex, b"vs");
    let fs = shader(GpuShaderStage::Fragment, b"fs");
    let desc = PipelineDesc {
        vertex_buffers: vec![GpuVertexBufferLayout {
            slot: 0,
            stride,
            step: GpuStepMode::Vertex,
        }],
        attributes: vec![GpuVertexAttribute::stream(
            0,
            0,
            offset,
            GpuVertexFormat::Float32x4,
        )],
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
    device.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1).into_result().unwrap();
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let block = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    block
}

/// An error rejects only its own view. Exercise all invalid transitions
/// through the generated encoder, including an overflow of one component.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn invalid_feedback_rejects_before_sealing() {
    use crate::render::geometry::{create_geometry, GpuGeometryDesc, GpuIndexData, GpuIndexDesc};
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let caps = device.capabilities().into_result().unwrap();
    if caps.feature(GpuFeature::TransformFeedback).into_result().unwrap() != GpuSupport::Native {
        return;
    }
    let target = color_target(device, F::Rgba8Unorm);
    let resources = target.clone();
    let p = pipeline(device, &resources, GpuFeedbackMode::Interleaved, false);
    let q = pipeline(device, &resources, GpuFeedbackMode::Interleaved, true);
    let indexed = create_geometry(
        &mut device.query_mut::<IRenderEncoderAbi>().unwrap(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[0, 1, 2]),
                editable: false,
            }),
            ranges: &[GpuDrawRange { first: 0, count: 3 }],
        },
    )
    .unwrap();
    for case in 0..13 {
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device
            .begin_view(frame.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: FULL, target: FULL })
            .into_result()
            .unwrap();
        device.bind_pipeline(view.as_com_mut(), p.as_com_ref()).into_result().unwrap();
        let mut begin = |caps: &[u64]| {
            device
                .begin_transform_feedback(view.as_com_mut(), GpuFeedbackPrimitive::Triangles, NcCopyFromBufferOffset::new(0, caps))
                .into_result()
        };
        if case < 3 {
            assert_eq!(
                begin(match case {
                    0 => &[0],
                    1 => &[73],
                    _ => &[72, 72],
                }),
                Err(NC_E_INVALID_ARG)
            );
        } else {
            let op = begin(&[if case == 3 { 68 } else { 72 }]).unwrap();
            let result = match case {
                3 => device.draw(view.as_com_mut(), 3, 1, 0),
                4 => device.end_transform_feedback(view.as_com_mut(), op + 1),
                5 => device.reset(view.as_com_mut()),
                6 => device.end_view(view.as_com_mut()),
                7 => device.resume_transform_feedback(view.as_com_mut()),
                8 => device.bind_pipeline(view.as_com_mut(), q.as_com_ref()),
                9 => device.clear_color(view.as_com_mut(), 0),
                10 => device.draw_geometry(view.as_com_mut(), indexed.as_com_ref(), 0, 1),
                _ => {
                    device.pause_transform_feedback(view.as_com_mut()).into_result().unwrap();
                    if case == 11 {
                        device.pause_transform_feedback(view.as_com_mut())
                    } else {
                        device.bind_pipeline(view.as_com_mut(), q.as_com_ref()).into_result().unwrap();
                        device.resume_transform_feedback(view.as_com_mut())
                    }
                }
            };
            assert_eq!(
                result.into_result(),
                Err(match case {
                    3 => NC_E_OUT_OF_RANGE,
                    10 => NC_E_INVALID_ARG,
                    _ => RENDER_E_STATE,
                }),
                "case {case}"
            );
        }
        let _ = device.abort_frame(frame.as_com_mut());
    }
}

/// Captures remain readable after their entire scene is gone. Even storing
/// an empty prefix would issue a fence, so both stores need transfer capacity.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn completed_feedback_and_queries_outlive_the_scene() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    if device
        .capabilities()
        .into_result()
        .unwrap()
        .feature(GpuFeature::TransformFeedback)
        .into_result()
        .unwrap()
        == GpuSupport::Unsupported
    {
        return;
    }
    let work = {
        let surface = color_target(device, F::Rgba8Unorm);
        let blocks = stream(vec![record(device, &surface, false, FULL)]);
        device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .submit_result(surface.as_com_ref(), GpuPassInfo::color(EXTENT, 1, 1, [0.; 4]), blocks.as_com_ref())
            .into_result()
            .unwrap()
    };
    wait(device, &work, NC_OK);
    device.maintain().unwrap();
    let at = |operation| GpuResultIndex { pass_index: 0, block_index: 0, operation };
    let check = |device: &mut Device| {
        let mut completion = device.query_mut::<IRenderCompletionAbi>().unwrap();
        assert_eq!(completion.query_result(work.as_com_ref(), at(2)).into_result(), Ok(3));
        assert_eq!(completion.feedback_info(work.as_com_ref(), at(1), 0).into_result().unwrap().byte_len, 216);
        assert_eq!(completion.feedback_info(work.as_com_ref(), at(3), 0).into_result().unwrap().byte_len, 0);
    };
    check(device);
    let buffer = device
        .query_mut::<IRenderCompletionAbi>()
        .unwrap()
        .feedback_buffer(work.as_com_ref(), at(1), 0)
        .into_result()
        .unwrap();
    assert_eq!(buffer.desc().into_result().unwrap().byte_len, 216);
    drop(buffer);
    let mut dst = device
        .create_writable_buffer(GpuBufferDesc {
                byte_len: 216,
                usage: GpuBufferUsage::NONE,
            })
        .into_result()
        .unwrap();
    for operation in [3, 1] {
        let copied = device
            .query_mut::<IRenderCompletionAbi>()
            .unwrap()
            .store_feedback_result(work.as_com_ref(), at(operation), 0, dst.as_com_mut(), 0)
            .into_result()
            .unwrap();
        wait(device, &copied, NC_OK);
        device.maintain().unwrap();
        check(device);
    }
}

/// A supported backend can create a destination and start capture directly.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn supported_feedback_accepts_destinations_and_capture() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    if device
        .capabilities()
        .into_result()
        .unwrap()
        .feature(GpuFeature::TransformFeedback)
        .into_result()
        .unwrap()
        == GpuSupport::Unsupported
    {
        return;
    }
    let desc = GpuBufferDesc {
        byte_len: 216,
        usage: GpuBufferUsage::NONE,
    };
    let _buffer = device.create_writable_buffer(desc).into_result().unwrap();
    let target = color_target(device, F::Rgba8Unorm);
    let program = pipeline(device, &target, GpuFeedbackMode::Interleaved, false);
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device
        .begin_view(frame.as_com_mut(), target.as_com_ref(), RenderViewRoot { local: FULL, target: FULL })
        .into_result()
        .unwrap();
    device.bind_pipeline(view.as_com_mut(), program.as_com_ref()).into_result().unwrap();
    assert_eq!(
        device
            .begin_transform_feedback(
                view.as_com_mut(),
                GpuFeedbackPrimitive::Triangles,
                neocogi_com_sdk::NcCopyFromBufferOffset::new(0, &[216])
            )
            .into_result(),
        Ok(0)
    );
    device.abort_frame(frame.as_com_mut()).into_result().unwrap();
}
