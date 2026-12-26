//! Exercise the generated device projections, including admission failures
//! where no public operation can be polled and no bytes should change.
use super::*;
use crate::gpu::testing::{Backend, Core, TestDevice};
use neocogi_com_sdk::{ComOption, NcCopyFromBufferOffset, NcOutputBuffer, NC_E_DROPPED, NC_OK};

type DeviceFixture = TestDevice<Backend>;
type Buffer = ComBox<IGpuBufferAbi>;

/// A group with an explicit, small transfer budget and no extra host powers.
fn setup(budget: u64) -> (DeviceFixture, ComBox<IRenderResourceGroupAbi>, ComArc<IRenderResourcesAbi>) {
    let mut gpu = DeviceFixture::new(Core::new()).unwrap();
    let owner = gpu
        .group(
            RenderGroupLimits {
                transfer_bytes: budget,
                ..Default::default()
            },
            RenderGroupPermissions {
                allow_transfers: true,
                ..Default::default()
            },
        )
        .unwrap();
    let resources = owner.resources().into_result().unwrap();
    (gpu, owner, resources)
}

fn buffer(gpu: &mut DeviceFixture, r: &ComArc<IRenderResourcesAbi>, update: GpuBufferUpdate, usage: GpuBufferUsage) -> Buffer {
    gpu.create_buffer(r.as_com_ref(), GpuBufferDesc { update, usage, byte_len: 8 }, ComOption::None)
        .into_result()
        .unwrap()
}

fn destination(gpu: &mut DeviceFixture, r: &ComArc<IRenderResourcesAbi>) -> Buffer {
    buffer(
        gpu,
        r,
        GpuBufferUpdate::Device,
        GpuBufferUsage::COPY_DST | GpuBufferUsage::COPY_SRC | GpuBufferUsage::VERTEX | GpuBufferUsage::UNIFORM,
    )
}

/// Check both error channels, including the absence of work after rejection.
fn rejected(gpu: &mut DeviceFixture, work: ComBox<IGpuSubmissionAbi>, expected: NcStatus) {
    assert_eq!(work.status().into_result(), Ok(expected.code()));
    assert_eq!(gpu.completion().poll(work.as_com_ref()).into_result(), Err(RENDER_E_OWNER));
}

fn wait(gpu: &mut DeviceFixture, work: &ComBox<IGpuSubmissionAbi>) {
    assert_eq!(work.status().into_result(), Ok(NC_OK.code()));
    let mut queue = gpu.completion();
    for _ in 0..2 {
        if queue.poll(work.as_com_ref()).into_result() == Ok(GpuCompletion::Complete) {
            return;
        }
    }
    panic!("fixture did not retire the submission");
}

#[test]
fn exact_copy_and_readback_retain_the_submitted_revisions() {
    let (mut gpu, group, r) = setup(24);
    let mut src = buffer(&mut gpu, &r, GpuBufferUpdate::Dynamic, GpuBufferUsage::COPY_SRC);
    let mut dst = destination(&mut gpu, &r);
    gpu.upload_buffer(src.as_com_mut(), NcCopyFromBufferOffset::new(0, &[0, 1, 2, 3, 4, 5, 6, 7]))
        .into_result()
        .unwrap();
    let region = GpuBufferCopy {
        src_offset: 1,
        dst_offset: 2,
        byte_len: 3,
    };
    let first = gpu
        .transfer()
        .copy_buffer_result(src.as_com_ref(), dst.as_com_mut(), region)
        .into_result()
        .unwrap();
    assert_eq!(first.status().into_result(), Ok(NC_OK.code()));
    let old = gpu.buffer_snapshot(r.as_com_ref(), dst.as_com_ref()).unwrap();
    assert_eq!(old.key.revision, 1);
    assert_eq!(old.bytes.as_slice(), &[0, 0, 1, 2, 3, 0, 0, 0]);
    let prior = gpu.transfer().read_buffer_result(dst.as_com_ref(), 1, 6).into_result().unwrap();
    let mut bytes = NcOutputBuffer::new();
    assert_eq!(
        gpu.completion().readback(prior.as_com_ref(), bytes.output(0, 6)).into_result(),
        Err(RENDER_E_BUSY)
    );
    assert!(bytes.is_empty());
    let second = gpu
        .transfer()
        .copy_within_buffer_result(
            dst.as_com_mut(),
            GpuBufferCopy {
                src_offset: 2,
                dst_offset: 5,
                byte_len: 3,
            },
        )
        .into_result()
        .unwrap();
    wait(&mut gpu, &second);
    let latest = gpu.transfer().read_buffer_result(dst.as_com_ref(), 0, 8).into_result().unwrap();
    assert_eq!(old.bytes.as_slice(), &[0, 0, 1, 2, 3, 0, 0, 0]);
    drop((group, r, src, dst, old));
    wait(&mut gpu, &prior);
    wait(&mut gpu, &latest);
    let mut queue = gpu.completion();
    assert_eq!(queue.readback(first.as_com_ref(), bytes.output(0, 0)).into_result(), Err(RENDER_E_STATE));
    for _ in 0..2 {
        queue.readback(prior.as_com_ref(), bytes.output(1, 5)).into_result().unwrap();
        assert_eq!(bytes.as_slice(), &[1, 2, 3, 0, 0]);
        queue.readback(latest.as_com_ref(), bytes.output(0, 8)).into_result().unwrap();
        assert_eq!(bytes.as_slice(), &[0, 0, 1, 2, 3, 1, 2, 3]);
    }
    for base in [7, u64::MAX] {
        assert_eq!(queue.readback(latest.as_com_ref(), bytes.output(base, 2)).into_result(), Err(NC_E_OUT_OF_RANGE));
        assert!(bytes.is_empty());
    }
    queue.readback(latest.as_com_ref(), bytes.output(8, 0)).into_result().unwrap();
}

#[test]
fn invalid_ranges_and_rejected_issue_preserve_the_old_destination() {
    let (mut gpu, _group, r) = setup(8);
    let mut dst = destination(&mut gpu, &r);
    let old = gpu.buffer_snapshot(r.as_com_ref(), dst.as_com_ref()).unwrap();
    for (src_offset, dst_offset, byte_len, error) in [
        (0, 0, 0, NC_E_INVALID_ARG),
        (2, 2, 1, NC_E_INVALID_ARG),
        (0, 2, 3, NC_E_INVALID_ARG),
        (2, 0, 3, NC_E_INVALID_ARG),
        (0, 7, 2, NC_E_OUT_OF_RANGE),
        (u64::MAX, 0, 2, NC_E_OUT_OF_RANGE),
        (1, u64::MAX, 1, NC_E_OUT_OF_RANGE),
    ] {
        let work = gpu
            .transfer()
            .copy_within_buffer_result(dst.as_com_mut(), GpuBufferCopy { src_offset, dst_offset, byte_len })
            .into_result()
            .unwrap();
        rejected(&mut gpu, work, error);
    }
    gpu.reject_next_submission();
    let region = GpuBufferCopy {
        src_offset: 0,
        dst_offset: 4,
        byte_len: 4,
    };
    let work = gpu.transfer().copy_within_buffer_result(dst.as_com_mut(), region).into_result().unwrap();
    rejected(&mut gpu, work, RENDER_E_BACKEND);
    assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), 8);
    assert!(Rc::ptr_eq(&old, &gpu.buffer_snapshot(r.as_com_ref(), dst.as_com_ref()).unwrap()));
    let work = gpu.transfer().copy_within_buffer_result(dst.as_com_mut(), region).into_result().unwrap();
    wait(&mut gpu, &work);
    assert_eq!(gpu.buffer_snapshot(r.as_com_ref(), dst.as_com_ref()).unwrap().key.revision, 1);
}

#[test]
fn host_only_writes_and_transfer_authority_cannot_be_bypassed() {
    let (mut gpu, group, r) = setup(8);
    let mut dst = destination(&mut gpu, &r);
    let mut bytes = NcOutputBuffer::new();
    assert_eq!(gpu.read_buffer(dst.as_com_ref(), bytes.output(0, 4)).into_result(), Err(RENDER_E_PERMISSION));
    assert_eq!(
        gpu.upload_buffer(dst.as_com_mut(), NcCopyFromBufferOffset::new(0, &[8])).into_result(),
        Err(RENDER_E_PERMISSION)
    );
    let info = GpuMapInfo {
        offset: 0,
        byte_len: 8,
        mode: GpuMapMode::Read,
        invalidate: GpuInvalidate::Preserve,
        unsynchronized: false,
        explicit_flush: false,
    };
    assert!(matches!(gpu.encoder().begin_map(dst.as_com_mut(), info), ComResult::Err(RENDER_E_PERMISSION)));
    let other = gpu.group(Default::default(), Default::default()).unwrap();
    let foreign = other.resources().into_result().unwrap();
    let no_access = buffer(&mut gpu, &foreign, GpuBufferUpdate::Dynamic, GpuBufferUsage::COPY_SRC);
    let no_usage = buffer(&mut gpu, &r, GpuBufferUpdate::Dynamic, GpuBufferUsage::VERTEX);
    for handle in [&no_access, &no_usage] {
        let work = gpu.transfer().read_buffer_result(handle.as_com_ref(), 0, 1).into_result().unwrap();
        rejected(&mut gpu, work, RENDER_E_PERMISSION);
    }
    let mut foreign_dst = destination(&mut gpu, &foreign);
    let region = GpuBufferCopy {
        src_offset: 0,
        dst_offset: 0,
        byte_len: 1,
    };
    let work = gpu
        .transfer()
        .copy_buffer_result(dst.as_com_ref(), foreign_dst.as_com_mut(), region)
        .into_result()
        .unwrap();
    rejected(&mut gpu, work, RENDER_E_OWNER);
    let mut src = buffer(&mut gpu, &r, GpuBufferUpdate::Dynamic, GpuBufferUsage::COPY_SRC);
    let token = gpu.encoder().begin_map(src.as_com_mut(), info).into_result().unwrap();
    let work = gpu
        .transfer()
        .copy_buffer_result(src.as_com_ref(), dst.as_com_mut(), region)
        .into_result()
        .unwrap();
    rejected(&mut gpu, work, RENDER_E_BUSY);
    drop(token);
    let frame = gpu.begin_frame().into_result().unwrap();
    let work = gpu.transfer().read_buffer_result(src.as_com_ref(), 0, 1).into_result().unwrap();
    rejected(&mut gpu, work, RENDER_E_BUSY);
    drop(frame);
    drop(group);
    let work = gpu.transfer().read_buffer_result(src.as_com_ref(), 0, 1).into_result().unwrap();
    rejected(&mut gpu, work, NC_E_DROPPED);
}

#[test]
fn completed_reads_retain_budget_and_pinned_slots_apply_backpressure() {
    let (mut gpu, _group, r) = setup(8);
    let mut dst = destination(&mut gpu, &r);
    let handle = gpu.transfer().read_buffer_result(dst.as_com_ref(), 0, 8).into_result().unwrap();
    wait(&mut gpu, &handle);
    let work = gpu.transfer().read_buffer_result(dst.as_com_ref(), 0, 1).into_result().unwrap();
    rejected(&mut gpu, work, NC_E_OUT_OF_RANGE);
    drop(handle);
    let region = GpuBufferCopy {
        src_offset: 0,
        dst_offset: 1,
        byte_len: 1,
    };
    let mut pinned = vec![];
    for _ in 0..2 {
        pinned.push(gpu.buffer_snapshot(r.as_com_ref(), dst.as_com_ref()).unwrap());
        let work = gpu.transfer().copy_within_buffer_result(dst.as_com_mut(), region).into_result().unwrap();
        wait(&mut gpu, &work);
    }
    let work = gpu.transfer().copy_within_buffer_result(dst.as_com_mut(), region).into_result().unwrap();
    rejected(&mut gpu, work, RENDER_E_BUSY);
    drop(pinned);
    let work = gpu.transfer().copy_within_buffer_result(dst.as_com_mut(), region).into_result().unwrap();
    wait(&mut gpu, &work);
    // The two history slots are weak observations of native and logical
    // receipts. Once retired they no longer consume the live-byte budget.
    assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), 8);
}
