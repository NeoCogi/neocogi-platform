//! WebGL exposes query and fence progress only across browser tasks.
use super::*;
use crate::gpu::{
    source::TargetDesc,
    testing::feedback::{FULL, record, expected},
};
use neocogi_com_sdk::{ComBox, NcOutputBuffer, NC_OK};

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
