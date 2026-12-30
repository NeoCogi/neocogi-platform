//! WebGL exposes query and fence progress only across browser tasks.
use super::*;
use crate::gpu::{
    source::TargetDesc,
    testing::feedback::{FULL, record, expected},
};
use neocogi_com_sdk::{ComBox, NcOutputBuffer, NC_OK};

#[wasm_bindgen(inline_js = r#"
export function lose_during_begin(canvas, entry, submit) {
    const gl = canvas.getContext("webgl2");
    const extension = gl.getExtension("WEBGL_lose_context");
    if (!extension) throw new Error("missing WebGL context loss extension");
    const names = [
        entry, "getError", "endQuery", "endTransformFeedback", "bindBufferBase",
        "bindVertexArray", "bindBuffer", "bindTransformFeedback", "useProgram",
        "bindFramebuffer", "deleteQuery", "deleteBuffer", "deleteShader", "deleteProgram",
        "deleteTexture", "deleteFramebuffer", "deleteVertexArray", "deleteTransformFeedback",
        "deleteSync", "clientWaitSync", "finish", "flush"
    ];
    const original = new Map();
    let failed = false;
    let triggered = false;
    try {
        for (const name of names) {
            const call = gl[name];
            original.set(name, Object.getOwnPropertyDescriptor(gl, name));
            gl[name] = function(...args) {
                if (failed) throw new Error("WebGL call after terminal loss " + name);
                const value = call.apply(this, args);
                if (name === entry && !triggered) {
                    triggered = true;
                    extension.loseContext();
                }
                if (name === "getError" && value === gl.CONTEXT_LOST_WEBGL) failed = true;
                return value;
            };
        }
        submit();
        if (!triggered || !failed) throw new Error("loss was not observed at " + entry);
    } finally {
        for (const [name, descriptor] of original) {
            if (descriptor) Object.defineProperty(gl, name, descriptor);
            else delete gl[name];
        }
    }
}
"#)]
extern "C" {
    /// Observe the actual native entry and all subsequent cleanup calls.
    fn lose_during_begin(canvas: &HtmlCanvasElement, entry: &str, submit: &js_sys::Function);
}

/// Loss inside begin invalidates the generation before query, binding
/// and frame cleanup. Drop all owners while the instrumentation is active.
fn terminal_cleanup(size: Size) {
    for entry in ["beginQuery", "beginTransformFeedback"] {
        let mut window = PlatformObject::new().window("terminal cleanup", size).unwrap();
        let canvas = window.window.clone();
        let target = {
            let mut targets = window.device.query_mut::<IRenderTargetsAbi>().unwrap();
            let color = targets.create_attachment(GpuAttachmentDesc::color(size)).into_result().unwrap();
            let source = TargetDesc::color(color).source().unwrap();
            targets.create_target(source.as_com_ref()).into_result().unwrap()
        };
        let stream: ComArc<IRenderStreamAbi> = ComArc::new(SurfaceBlocks {
            blocks: vec![record(&mut window.device, &target, true, FULL)],
        });
        let mut owner = Some(window);
        let submit = Closure::<dyn FnMut()>::own_assert_unwind_safe(move || {
            let mut window = owner.take().unwrap();
            let work = window
                .device
                .query_mut::<IRenderTargetsAbi>()
                .unwrap()
                .submit_result(target.as_com_ref(), GpuPassInfo::color(size, 1, 1, [0.; 4]), stream.as_com_ref())
                .into_result()
                .unwrap();
            assert_eq!(work.status().into_result(), Ok(RENDER_E_BACKEND.code()));
            drop((work, window));
        });
        lose_during_begin(&canvas, entry, submit.as_ref().unchecked_ref());
    }
}

/// Require both immediate admission and successful asynchronous completion.
async fn complete(device: &mut ComBox<IRenderDeviceAbi>, work: &ComBox<IGpuSubmissionAbi>) {
    assert_eq!(work.status().into_result(), Ok(NC_OK.code()));
    let mut queue = device.query_mut::<IRenderCompletionAbi>().unwrap();
    for _ in 0..200 {
        match queue.poll(work.as_com_ref()).into_result().unwrap() {
            GpuCompletion::Complete => {
                let result = queue.completion_result(work.as_com_ref()).into_result().unwrap();
                assert_eq!(result.status().into_result(), Ok(NC_OK.code()));
                return;
            }
            GpuCompletion::Pending => wasm_bindgen_futures::JsFuture::from(next_test_task()).await.unwrap(),
            status => panic!("WebGL feedback failed: {status:?}"),
        };
    }
    panic!("WebGL feedback timed out");
}

/// Two distinct captured buffers contain the unused varying and canonical
/// position. Verify all bytes, including the paused and clipped draw cases.
pub(super) async fn run() {
    let size = Size { width: FULL.width, height: FULL.height };
    terminal_cleanup(size);
    let mut canvas = PlatformObject::new().window("WebGL separate feedback", size).unwrap();
    let device = &mut canvas.device;
    let caps = device.capabilities().into_result().unwrap();
    assert_eq!(caps.feature(GpuFeature::TransformFeedback).into_result(), Ok(GpuSupport::Native));
    let target = {
        let mut targets = device.query_mut::<IRenderTargetsAbi>().unwrap();
        let color = targets.create_attachment(GpuAttachmentDesc::color(size)).into_result().unwrap();
        let source = TargetDesc::color(color).source().unwrap();
        targets.create_target(source.as_com_ref()).into_result().unwrap()
    };
    let resources = target.clone();
    let versions = crate::gpu::testing::transfers::issue(device);
    for version in versions.into_iter().rev() {
        complete(device, &version.read).await;
        if let Some(copy) = &version.copy {
            complete(device, copy).await;
        }
        version.check(device);
    }
    let stream: ComArc<IRenderStreamAbi> = ComArc::new(SurfaceBlocks {
        blocks: vec![record(device, &resources, true, FULL)],
    });
    let work = device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .submit_result(target.as_com_ref(), GpuPassInfo::color(size, 1, 1, [0.; 4]), stream.as_com_ref())
        .into_result()
        .unwrap();
    drop(stream);
    complete(device, &work).await;
    let at = |operation| GpuResultIndex { pass_index: 0, block_index: 0, operation };
    {
        let mut queue = device.query_mut::<IRenderCompletionAbi>().unwrap();
        assert_eq!(queue.query_result(work.as_com_ref(), at(0)).into_result(), Ok(0));
        assert_eq!(queue.query_result(work.as_com_ref(), at(2)).into_result(), Ok(3));
        assert_eq!(queue.feedback_info(work.as_com_ref(), at(3), 0).into_result().unwrap().byte_len, 0);
    }
    for slot in 0..2 {
        let bytes = expected(true, slot);
        let buffer = device
            .query_mut::<IRenderCompletionAbi>()
            .unwrap()
            .feedback_buffer(work.as_com_ref(), at(1), slot)
            .into_result()
            .unwrap();
        let page = device
            .query_mut::<IRenderEncoderAbi>()
            .unwrap()
            .current_buffer_page(buffer.as_com_ref())
            .into_result()
            .unwrap();
        let read = device
            .query_mut::<IRenderTransferAbi>()
            .unwrap()
            .read_buffer_result(page.as_com_ref(), GpuBufferRange { offset: 0, byte_len: bytes.len() as u64 })
            .into_result()
            .unwrap();
        drop((page, buffer));
        complete(device, &read).await;
        let mut actual = NcOutputBuffer::new();
        device
            .query_mut::<IRenderCompletionAbi>()
            .unwrap()
            .readback(read.as_com_ref(), actual.output(0, bytes.len()))
            .into_result()
            .unwrap();
        assert_eq!(actual.as_slice(), bytes);
    }
}
