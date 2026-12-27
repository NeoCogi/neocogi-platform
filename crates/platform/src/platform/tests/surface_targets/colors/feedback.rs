//! Capture canonical position and an otherwise unused varying through
//! an actual linked vertex program. Validate results on the public ABI.
use super::*;
use crate::gpu::testing::feedback::{expected, pipeline, record};
use neocogi_com_sdk::{NC_E_NOT_FOUND, NC_E_DROPPED, NC_E_OUT_OF_RANGE};
type Device = ComBox<IRenderDeviceAbi>;
type Resources = ComArc<IRenderResourcesAbi>;
type Work = ComBox<IGpuSubmissionAbi>;

/// Ordered readback through COPY_SRC checks the actual immutable registration.
pub(super) fn bytes(device: &mut Device, buffer: &ComBox<IGpuBufferAbi>) -> Vec<u8> {
    let len = device.buffer_info(buffer.as_com_ref()).into_result().unwrap().byte_len;
    let read = device
        .query_mut::<IRenderTransferAbi>()
        .unwrap()
        .read_buffer_result(buffer.as_com_ref(), 0, len)
        .into_result()
        .unwrap();
    wait(device, &read, NC_OK);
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
    let mut device = &mut native.window.device;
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
    let target = color_target(&mut device, F::Rgba8Unorm);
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
        let mut group = device
            .create_group(
                RenderGroupLimits {
                    query_count: 4,
                    feedback_bytes: 864,
                    transfer_bytes: 4096,
                    ..Default::default()
                },
                target.as_com_ref(),
                RenderGroupPermissions {
                    allow_queries: true,
                    allow_feedback: true,
                    allow_transfers: true,
                    ..color_permissions()
                },
            )
            .into_result()
            .unwrap();
        let resources = group.resources().into_result().unwrap();
        let stream = ComArc::<IRenderStreamAbi>::new(Repeat {
            block: record(&mut device, &resources, separate, root),
        });
        let issue = |device: &mut Device, n| {
            device
                .query_mut::<IRenderTargetsAbi>()
                .unwrap()
                .submit_result(target.as_com_ref(), GpuPassInfo::color(EXTENT, 1, n, [0.; 4]), stream.as_com_ref())
                .into_result()
                .unwrap()
        };
        let rejected = issue(&mut device, 3);
        wait(&mut device, &rejected, NC_E_OUT_OF_RANGE);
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
        let work = issue(&mut device, 2);
        #[cfg(feature = "glow")]
        preserved();
        let info = |device: &mut Device| {
            device
                .query_mut::<IRenderCompletionAbi>()
                .unwrap()
                .feedback_info(work.as_com_ref(), GpuResultIndex { block_index: 0, operation: 1 }, 0)
                .into_result()
        };
        assert_eq!(info(&mut device), Err(RENDER_E_BUSY));
        wait(&mut device, &work, NC_OK);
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
            let at = |operation| GpuResultIndex { block_index, operation };
            {
                let mut c = device.query_mut::<IRenderCompletionAbi>().unwrap();
                assert_eq!(c.query_result(work.as_com_ref(), at(0)).into_result(), Ok(u64::from(!separate && !empty_root)));
                assert_eq!(c.query_result(work.as_com_ref(), at(2)).into_result(), Ok(3));
                assert_eq!(c.query_result(work.as_com_ref(), at(1)).into_result(), Err(NC_E_INVALID_ARG));
                assert_eq!(c.feedback_info(work.as_com_ref(), at(0), 0).into_result(), Err(NC_E_INVALID_ARG));
                assert_eq!(c.feedback_info(work.as_com_ref(), at(3), 0).into_result().unwrap().byte_len, 0);
                assert_eq!(
                    c.feedback_buffer(work.as_com_ref(), at(3), 0, resources.as_com_ref()).into_result().err(),
                    Some(NC_E_NOT_FOUND)
                );
            }
            for slot in 0..if separate { 2 } else { 1 } {
                check_slot(&mut device, &resources, &work, at(1), slot, &expected(separate, slot));
            }
        }
        assert_eq!(
            read(&mut device, &target, 0, NC_OK),
            vec![if separate || empty_root { [0; 4] } else { GREEN }; 8]
        );
        let slot = u32::from(separate);
        let index = GpuResultIndex { block_index: 0, operation: 1 };
        let buffer = device
            .query_mut::<IRenderCompletionAbi>()
            .unwrap()
            .feedback_buffer(work.as_com_ref(), index, slot, resources.as_com_ref())
            .into_result()
            .unwrap();
        let replay = replay_positions(&mut device, &resources, buffer, separate, 9);
        submit(&mut device, &target, pass(1, 0), vec![replay], NC_OK);
        assert_eq!(read(&mut device, &target, 0, NC_OK), vec![BLUE; 8]);
        group.close().into_result().unwrap();
        assert_eq!(info(&mut device), Err(NC_E_DROPPED));
    }
}

/// Record exactly one triangle. The separate outputs are three vec2 IDs
/// and three vec4 positions. The latter can be replayed without conversion.
#[cfg(all(feature = "glow", target_os = "linux"))]
fn capture_triangle(device: &mut Device, resources: &Resources) -> (ComArc<IRenderStreamAbi>, GpuResultIndex) {
    let p = pipeline(device, resources, GpuFeedbackMode::Separate, true);
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: FULL, target: FULL }, resources.as_com_ref())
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
    (stream(vec![block]), GpuResultIndex { block_index: 0, operation })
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
    let mut device = &mut native.window.device;
    let caps = device.capabilities().into_result().unwrap();
    assert_eq!(caps.feature(GpuFeature::TransformFeedback).into_result(), Ok(GpuSupport::Native));
    let target = color_target(&mut device, F::Rgba8Unorm);
    let group = |device: &mut Device, allow_feedback| {
        device
            .create_group(
                RenderGroupLimits {
                    feedback_bytes: 72,
                    transfer_bytes: 48,
                    ..Default::default()
                },
                target.as_com_ref(),
                RenderGroupPermissions {
                    allow_feedback,
                    allow_transfers: true,
                    ..color_permissions()
                },
            )
            .into_result()
            .unwrap()
    };
    // A disabled controller cannot create a feedback destination at all.
    // Use a different enabled controller for the later cross-group rejection.
    let disabled = group(&mut device, false);
    let destination = GpuBufferDesc {
        byte_len: 48,
        usage: GpuBufferUsage::TRANSFORM_FEEDBACK,
        update: GpuBufferUpdate::Device,
    };
    calls::take();
    let denied = device.create_buffer(disabled.resources().into_result().unwrap().as_com_ref(), destination, ComOption::None);
    assert_eq!(denied.into_result().err(), Some(RENDER_E_PERMISSION));
    assert_eq!(calls::take().vertex_stores_48(), 0);
    let other = group(&mut device, true);
    let foreign = other.resources().into_result().unwrap();
    // Revocation requires its own originating controller and completed result.
    for revoke in [false, true] {
        let controller = group(&mut device, true);
        let resources = controller.resources().into_result().unwrap();
        let (stream, index) = capture_triangle(&mut device, &resources);
        let work = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .submit_result(target.as_com_ref(), GpuPassInfo::color(EXTENT, 1, 1, [0.; 4]), stream.as_com_ref())
            .into_result()
            .unwrap();
        let register = |device: &mut Device, group: &Resources, slot| {
            device
                .query_mut::<IRenderCompletionAbi>()
                .unwrap()
                .feedback_buffer(work.as_com_ref(), index, slot, group.as_com_ref())
                .into_result()
        };
        let info = |device: &mut Device| {
            device
                .query_mut::<IRenderCompletionAbi>()
                .unwrap()
                .feedback_info(work.as_com_ref(), index, 1)
                .into_result()
        };
        assert_eq!(register(&mut device, &resources, 1).err(), Some(RENDER_E_BUSY));
        wait(&mut device, &work, NC_OK);
        let positions = info(&mut device).unwrap();
        assert_eq!((positions.byte_len, positions.stride, positions.element_count), (48, 16, 3));

        // Drain earlier captures once. All subsequent charge checks are passive.
        native.probe.live_bytes(device.as_com_mut(), resources.as_com_ref()).unwrap();
        let charges = native.probe.local(device.as_com_mut()).unwrap().observe_charges(resources.as_com_ref());
        let baseline = charges();
        calls::take();
        if revoke {
            native.probe.local(device.as_com_mut()).unwrap().close_after_reservation(controller);
            assert_eq!(register(&mut device, &resources, 1).err(), Some(NC_E_DROPPED));
            assert_eq!(calls::take().vertex_stores_48(), 1);
            assert_eq!(charges(), baseline);
            assert_eq!(info(&mut device), Err(NC_E_DROPPED));
            continue;
        }
        assert_eq!(register(&mut device, &foreign, 1).err(), Some(RENDER_E_OWNER));
        assert_eq!(register(&mut device, &resources, 2).err(), Some(NC_E_OUT_OF_RANGE));
        assert_eq!(calls::take().vertex_stores_48(), 0);
        assert_eq!(charges(), baseline);

        for (inject, status, stores) in [
            (NativeDevice::fail_next_reservation as fn(&mut NativeDevice), RENDER_E_BACKEND, 0),
            (NativeDevice::fail_next_buffer_registration, NC_E_OUT_OF_MEMORY, 1),
            (NativeDevice::fail_next_vertex_registration, NC_E_OUT_OF_MEMORY, 1),
        ] {
            inject(native.probe.local(device.as_com_mut()).unwrap());
            assert_eq!(register(&mut device, &resources, 1).err(), Some(status));
            assert_eq!(calls::take().vertex_stores_48(), stores);
            assert_eq!(charges(), baseline);
            assert_eq!(info(&mut device), Ok(positions));
        }

        let buffer = register(&mut device, &resources, 1).unwrap();
        assert_eq!(calls::take().vertex_stores_48(), 1);
        assert_eq!(charges(), (baseline.0 + 1, baseline.1 + 48));
        let replay = replay_positions(&mut device, &resources, buffer, true, positions.element_count);
        submit(&mut device, &target, pass(1, 0), vec![replay], NC_OK);
        assert_eq!(calls::take().vertex_stores_48(), 0);
        assert_eq!(read(&mut device, &target, 0, NC_OK), vec![BLUE; 8]);
    }
}

/// A destination without ordinary COPY_DST still accepts the dedicated store.
fn check_slot(device: &mut Device, resources: &Resources, work: &Work, index: GpuResultIndex, slot: u32, expected: &[u8]) {
    let mut completion = device.query_mut::<IRenderCompletionAbi>().unwrap();
    let info = completion.feedback_info(work.as_com_ref(), index, slot).into_result().unwrap();
    assert_eq!(
        (info.byte_len, info.stride, info.element_count),
        (expected.len() as u64, expected.len() as u32 / 9, 9)
    );
    let buffer = completion
        .feedback_buffer(work.as_com_ref(), index, slot, resources.as_com_ref())
        .into_result()
        .unwrap();
    let desc = device.buffer_info(buffer.as_com_ref()).into_result().unwrap();
    assert_eq!(desc.usage, GpuBufferUsage::VERTEX | GpuBufferUsage::COPY_SRC);
    assert_eq!(desc.update, GpuBufferUpdate::Device);
    assert_eq!(bytes(device, &buffer), expected);
    let mut dst = device
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: info.byte_len + 8,
                update: GpuBufferUpdate::Device,
                usage: GpuBufferUsage::TRANSFORM_FEEDBACK | GpuBufferUsage::COPY_SRC,
            },
            ComOption::None,
        )
        .into_result()
        .unwrap();
    let attempt = |device: &mut Device, dst: &mut ComBox<IGpuBufferAbi>, operation, offset| {
        device
            .query_mut::<IRenderCompletionAbi>()
            .unwrap()
            .store_feedback_result(work.as_com_ref(), GpuResultIndex { operation, ..index }, slot, dst.as_com_mut(), offset)
            .into_result()
            .unwrap()
    };
    // No other use supplies a native usage flag in this case.
    let mut only = device
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: info.byte_len,
                update: GpuBufferUpdate::Device,
                usage: GpuBufferUsage::TRANSFORM_FEEDBACK,
            },
            ComOption::None,
        )
        .into_result()
        .unwrap();
    let dedicated = attempt(device, &mut only, 1, 0);
    wait(device, &dedicated, NC_OK);
    let ordinary = device
        .query_mut::<IRenderTransferAbi>()
        .unwrap()
        .copy_buffer_result(
            buffer.as_com_ref(),
            only.as_com_mut(),
            GpuBufferCopy {
                src_offset: 0,
                dst_offset: 0,
                byte_len: info.byte_len,
            },
        )
        .into_result()
        .unwrap();
    wait(device, &ordinary, RENDER_E_PERMISSION);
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
    assert_eq!(bytes(device, &dst), padded);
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
        resources.as_com_ref(),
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
    let mut shader = |stage, entry: &[u8]| {
        device
            .create_shader(resources.as_com_ref(), stage, source.as_com_ref(), NcCopyFromBufferOffset::new(0, entry))
            .unwrap()
    };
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
            GpuVertexFormat::Float32,
            4,
            GpuVertexConversion::Float,
        )],
        ..Default::default()
    };
    let pipeline = device
        .create_pipeline(resources.as_com_ref(), desc.source().unwrap().as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: FULL, target: FULL }, resources.as_com_ref())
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
    let mut device = &mut native.window.device;
    let caps = device.capabilities().into_result().unwrap();
    if caps.feature(GpuFeature::TransformFeedback).into_result().unwrap() != GpuSupport::Native {
        return;
    }
    let target = color_target(&mut device, F::Rgba8Unorm);
    let group = device
        .create_group(
            RenderGroupLimits {
                feedback_bytes: 256,
                ..Default::default()
            },
            target.as_com_ref(),
            RenderGroupPermissions {
                allow_feedback: true,
                ..color_permissions()
            },
        )
        .into_result()
        .unwrap();
    let resources = group.resources().into_result().unwrap();
    let p = pipeline(&mut device, &resources, GpuFeedbackMode::Interleaved, false);
    let q = pipeline(&mut device, &resources, GpuFeedbackMode::Interleaved, true);
    let indexed = create_geometry(
        &mut device.query_mut::<IRenderEncoderAbi>().unwrap(),
        resources.as_com_ref(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[0, 1, 2]),
                update: GpuBufferUpdate::Static,
            }),
            ranges: &[GpuDrawRange { first: 0, count: 3 }],
        },
    )
    .unwrap();
    for case in 0..13 {
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device
            .begin_view(frame.as_com_mut(), RenderViewRoot { local: FULL, target: FULL }, resources.as_com_ref())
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
