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
    let mut device = &mut canvas.device;
    let caps = device.capabilities().into_result().unwrap();
    assert_eq!(caps.feature(GpuFeature::TransformFeedback).into_result(), Ok(GpuSupport::Native));
    let target = {
        let mut targets = device.query_mut::<IRenderTargetsAbi>().unwrap();
        let color = targets.create_attachment(GpuAttachmentDesc::color(size)).into_result().unwrap();
        let source = TargetDesc::color(color).source().unwrap();
        targets.create_target(source.as_com_ref()).into_result().unwrap()
    };
    let group = device
        .create_group(
            RenderGroupLimits {
                transfer_bytes: 4096,
                query_count: 4,
                feedback_bytes: 864,
                ..Default::default()
            },
            target.as_com_ref(),
            RenderGroupPermissions {
                color_slots: 1,
                write_color: true,
                write_resources: true,
                allow_queries: true,
                allow_feedback: true,
                allow_transfers: true,
                ..RenderGroupPermissions::none()
            },
        )
        .into_result()
        .unwrap();
    let resources = group.resources().into_result().unwrap();
    let versions = crate::gpu::testing::transfers::issue(&mut device, &resources);
    for version in versions.into_iter().rev() {
        complete(&mut device, &version.read).await;
        if let Some(copy) = &version.copy {
            complete(&mut device, copy).await;
        }
        version.check(&mut device);
    }
    let stream: ComArc<IRenderStreamAbi> = ComArc::new(SurfaceBlocks {
        blocks: vec![record(&mut device, &resources, true, FULL)],
    });
    let work = device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .submit_result(target.as_com_ref(), GpuPassInfo::color(size, 1, 1, [0.; 4]), stream.as_com_ref())
        .into_result()
        .unwrap();
    drop(stream);
    complete(&mut device, &work).await;
    let at = |operation| GpuResultIndex { block_index: 0, operation };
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
            .feedback_buffer(work.as_com_ref(), at(1), slot, resources.as_com_ref())
            .into_result()
            .unwrap();
        let read = device
            .query_mut::<IRenderTransferAbi>()
            .unwrap()
            .read_buffer_result(buffer.as_com_ref(), 0, bytes.len() as u64)
            .into_result()
            .unwrap();
        drop(buffer);
        complete(&mut device, &read).await;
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
