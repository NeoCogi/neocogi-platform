//! Exercise the generated device projections, including admission failures
//! where no public operation can be polled and no bytes should change.
use super::*;
use crate::gpu::testing::{Backend, Core, TestDevice};
use neocogi_com_sdk::{ComOption, NcOutputBuffer, NC_OK};

type DeviceFixture = TestDevice<Backend>;
type Buffer = ComBox<IGpuBufferAbi>;

/// Configure transfer pressure independently of the live storage ceiling.
fn setup(transfer_bytes: u64) -> DeviceFixture {
    DeviceFixture::with_budget(Core::new(), RenderBudget { transfer_bytes, ..Default::default() }).unwrap()
}

fn buffer(gpu: &mut DeviceFixture, memory: GpuMemory, usage: GpuBufferUsage) -> Buffer {
    gpu.create_buffer(GpuBufferDesc { memory, usage, byte_len: 8 }, ComOption::None)
        .into_result()
        .unwrap()
}

fn destination(gpu: &mut DeviceFixture) -> Buffer {
    buffer(
        gpu,
        GpuMemory::Device,
        GpuBufferUsage::COPY_DST | GpuBufferUsage::COPY_SRC | GpuBufferUsage::VERTEX | GpuBufferUsage::UNIFORM,
    )
}

/// Check both error channels, including the absence of work after rejection.
fn rejected(gpu: &mut DeviceFixture, work: ComBox<IGpuSubmissionAbi>, expected: NcStatus) {
    assert_eq!(work.accepted().into_result(), Ok(false));
    assert_eq!(work.status().into_result(), Ok(expected.code()));
    assert_eq!(gpu.completion().poll(work.as_com_ref()).into_result(), Err(RENDER_E_OWNER));
}

/// A marker rejected after destination upload leaves a failed, registered
/// receipt. The transfer cannot publish its candidate or invite replay.
fn failed_issue(gpu: &mut DeviceFixture, work: ComBox<IGpuSubmissionAbi>) {
    assert_eq!(work.accepted().into_result(), Ok(true));
    assert_eq!(work.status().into_result(), Ok(RENDER_E_BACKEND.code()));
    assert_eq!(gpu.completion().poll(work.as_com_ref()).into_result(), Ok(GpuCompletion::Failed));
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

/// Only an idle device may enqueue a copy. Failed writes during recording
/// preserve the prior generation, and the same copy can run after end_frame.
#[test]
fn device_buffer_requires_an_idle_copy_and_rejects_cpu_edits() {
    let mut gpu = setup(32);
    let mut src = buffer(&mut gpu, GpuMemory::Upload, GpuBufferUsage::COPY_SRC);
    let mut dst = destination(&mut gpu);
    let region = GpuBufferCopy {
        src_offset: 0,
        dst_offset: 0,
        byte_len: 8,
    };
    let copy = |gpu: &mut DeviceFixture, src: &ComBox<IGpuBufferPageAbi>, dst: &mut Buffer| {
        gpu.transfer()
            .copy_buffer_result(src.as_com_ref(), dst.as_com_mut(), region)
            .into_result()
            .unwrap()
    };
    let page = crate::gpu::testing::upload_page(&mut gpu, src.as_com_mut(), &[1; 8]).unwrap();
    let first = copy(&mut gpu, &page, &mut dst);
    wait(&mut gpu, &first);
    assert!(gpu.page_info(page.as_com_ref()).into_result().unwrap().sealed);
    let before = gpu.buffer_snapshot(dst.as_com_ref()).unwrap();
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let src = crate::gpu::testing::upload_page(&mut gpu, src.as_com_mut(), &[2; 8]).unwrap();
    assert_eq!(gpu.acquire_upload_page(dst.as_com_mut()).into_result().err(), Some(RENDER_E_PERMISSION));
    let refused = copy(&mut gpu, &src, &mut dst);
    rejected(&mut gpu, refused, RENDER_E_BUSY);
    let current = gpu.buffer_snapshot(dst.as_com_ref()).unwrap();
    assert_eq!(current.key, before.key);
    assert_eq!(current.bytes.as_slice(), &[1; 8]);
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    let retry = copy(&mut gpu, &src, &mut dst);
    wait(&mut gpu, &retry);
    let after = gpu.buffer_snapshot(dst.as_com_ref()).unwrap();
    assert_eq!(after.key.revision, before.key.revision + 1);
    assert_eq!(after.bytes.as_slice(), &[2; 8]);
    assert_eq!(before.bytes.as_slice(), &[1; 8]);
}

#[test]
fn exact_copy_and_readback_retain_the_submitted_revisions() {
    let mut gpu = setup(24);
    let mut src = buffer(&mut gpu, GpuMemory::Upload, GpuBufferUsage::COPY_SRC);
    let mut dst = destination(&mut gpu);
    let src = crate::gpu::testing::upload_page(&mut gpu, src.as_com_mut(), &[0, 1, 2, 3, 4, 5, 6, 7]).unwrap();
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
    let old = gpu.buffer_snapshot(dst.as_com_ref()).unwrap();
    assert_eq!(old.key.revision, 1);
    assert_eq!(old.bytes.as_slice(), &[0, 0, 1, 2, 3, 0, 0, 0]);
    let early = {
        let page = gpu.current_buffer_page(dst.as_com_ref()).into_result().unwrap();
        gpu.transfer()
            .read_buffer_result(page.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 8 })
            .into_result()
            .unwrap()
    };
    rejected(&mut gpu, early, RENDER_E_BUSY);
    wait(&mut gpu, &first);
    let prior = {
        let page = gpu.current_buffer_page(dst.as_com_ref()).into_result().unwrap();
        gpu.transfer()
            .read_buffer_result(page.as_com_ref(), GpuBufferRange { offset: 1, byte_len: 6 })
            .into_result()
            .unwrap()
    };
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
    let latest = {
        let page = gpu.current_buffer_page(dst.as_com_ref()).into_result().unwrap();
        gpu.transfer()
            .read_buffer_result(page.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 8 })
            .into_result()
            .unwrap()
    };
    assert_eq!(old.bytes.as_slice(), &[0, 0, 1, 2, 3, 0, 0, 0]);
    drop((src, dst, old));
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
fn invalid_ranges_and_failed_issue_preserve_the_old_destination() {
    let mut gpu = setup(4);
    let mut dst = destination(&mut gpu);
    let old = gpu.buffer_snapshot(dst.as_com_ref()).unwrap();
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
    failed_issue(&mut gpu, work);
    let denied = gpu.transfer().copy_within_buffer_result(dst.as_com_mut(), region).into_result().unwrap();
    rejected(&mut gpu, denied, NC_E_OUT_OF_RANGE);
    assert_eq!(gpu.live_bytes().unwrap(), 24);
    assert!(Rc::ptr_eq(&old, &gpu.buffer_snapshot(dst.as_com_ref()).unwrap()));
    let work = gpu.transfer().copy_within_buffer_result(dst.as_com_mut(), region).into_result().unwrap();
    wait(&mut gpu, &work);
    assert!(gpu.buffer_snapshot(dst.as_com_ref()).unwrap().key.revision >= 1);
}

#[test]
fn host_only_writes_and_transfer_authority_cannot_be_bypassed() {
    let mut gpu = setup(8);
    let mut dst = destination(&mut gpu);
    let mut bytes = NcOutputBuffer::new();
    let page = gpu.current_buffer_page(dst.as_com_ref()).into_result().unwrap();
    assert_eq!(
        gpu.read_page(page.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 4 }, bytes.output(0, 4))
            .into_result(),
        Err(RENDER_E_PERMISSION)
    );
    assert_eq!(gpu.acquire_upload_page(dst.as_com_mut()).into_result().err(), Some(RENDER_E_PERMISSION));
    let mut other = DeviceFixture::new(gpu.core()).unwrap();
    let mut no_access = buffer(&mut other, GpuMemory::Upload, GpuBufferUsage::COPY_SRC);
    let no_access = crate::gpu::testing::upload_page(&mut other, no_access.as_com_mut(), &[9]).unwrap();
    let mut no_usage = buffer(&mut gpu, GpuMemory::Upload, GpuBufferUsage::VERTEX);
    let no_usage = crate::gpu::testing::upload_page(&mut gpu, no_usage.as_com_mut(), &[9]).unwrap();
    for (handle, error) in [(&no_access, RENDER_E_OWNER), (&no_usage, RENDER_E_PERMISSION)] {
        let work = gpu
            .transfer()
            .read_buffer_result(handle.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 1 })
            .into_result()
            .unwrap();
        rejected(&mut gpu, work, error);
    }
    let mut foreign_dst = destination(&mut other);
    let region = GpuBufferCopy {
        src_offset: 0,
        dst_offset: 0,
        byte_len: 1,
    };
    let work = gpu
        .transfer()
        .copy_buffer_result(page.as_com_ref(), foreign_dst.as_com_mut(), region)
        .into_result()
        .unwrap();
    rejected(&mut gpu, work, RENDER_E_OWNER);
    let mut src = buffer(&mut gpu, GpuMemory::Upload, GpuBufferUsage::COPY_SRC);
    let src = crate::gpu::testing::upload_page(&mut gpu, src.as_com_mut(), &[8]).unwrap();
    let work = gpu
        .transfer()
        .copy_buffer_result(page.as_com_ref(), dst.as_com_mut(), region)
        .into_result()
        .unwrap();
    rejected(&mut gpu, work, NC_E_INVALID_ARG);
    let frame = gpu.begin_frame().into_result().unwrap();
    let work = gpu
        .transfer()
        .read_buffer_result(src.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 1 })
        .into_result()
        .unwrap();
    rejected(&mut gpu, work, RENDER_E_BUSY);
    drop(frame);
    let work = gpu
        .transfer()
        .read_buffer_result(src.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 1 })
        .into_result()
        .unwrap();
    wait(&mut gpu, &work);
}

#[test]
fn completed_reads_retain_budget_and_pinned_slots_apply_backpressure() {
    let mut gpu = setup(8);
    let mut dst = destination(&mut gpu);
    let handle = {
        let page = gpu.current_buffer_page(dst.as_com_ref()).into_result().unwrap();
        gpu.transfer()
            .read_buffer_result(page.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 8 })
            .into_result()
            .unwrap()
    };
    wait(&mut gpu, &handle);
    let work = {
        let page = gpu.current_buffer_page(dst.as_com_ref()).into_result().unwrap();
        gpu.transfer()
            .read_buffer_result(page.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 1 })
            .into_result()
            .unwrap()
    };
    rejected(&mut gpu, work, NC_E_OUT_OF_RANGE);
    drop(handle);
    let region = GpuBufferCopy {
        src_offset: 0,
        dst_offset: 1,
        byte_len: 1,
    };
    let mut pinned = vec![];
    for _ in 0..2 {
        pinned.push(gpu.buffer_snapshot(dst.as_com_ref()).unwrap());
        let work = gpu.transfer().copy_within_buffer_result(dst.as_com_mut(), region).into_result().unwrap();
        wait(&mut gpu, &work);
    }
    let work = gpu.transfer().copy_within_buffer_result(dst.as_com_mut(), region).into_result().unwrap();
    rejected(&mut gpu, work, RENDER_E_BUSY);
    drop(pinned);
    let work = gpu.transfer().copy_within_buffer_result(dst.as_com_mut(), region).into_result().unwrap();
    wait(&mut gpu, &work);
    // Idle backing is reserved until the allocation is dropped.
    assert_eq!(gpu.live_bytes().unwrap(), 24);
    drop(dst);
    assert_eq!(gpu.live_bytes().unwrap(), 0);
}

/// A pitched pair of small array layers. The four holes in the source
/// are deliberately distinguishable from the destination padding.
#[test]
fn pitched_array_pack_unpack_and_readback_preserve_distinct_padding() {
    let mut gpu = setup(64);
    let desc = GpuTextureDesc {
        dimension: GpuTextureDimension::D2Array,
        depth_or_layers: 2,
        usage: GpuTextureUsage::COPY_SRC | GpuTextureUsage::COPY_DST,
        ..GpuTextureDesc::sampled_2d(Size { width: 1, height: 2 }, GpuTextureFormat::R8Unorm, GpuTextureUpdate::Device)
    };
    let mut image = gpu.create_texture(desc, ComOption::None).into_result().unwrap();
    let mut src = buffer(&mut gpu, GpuMemory::Upload, GpuBufferUsage::COPY_SRC);
    let mut dst = destination(&mut gpu);
    let src = crate::gpu::testing::upload_page(&mut gpu, src.as_com_mut(), &[71, 1, 72, 2, 73, 3, 74, 4]).unwrap();
    let full = GpuBufferCopy {
        src_offset: 0,
        dst_offset: 0,
        byte_len: 8,
    };
    let seed = gpu
        .transfer()
        .copy_buffer_result(src.as_com_ref(), dst.as_com_mut(), full)
        .into_result()
        .unwrap();
    wait(&mut gpu, &seed);
    let region = GpuTextureRegion {
        mip: 0,
        x: 0,
        y: 0,
        z: 0,
        width: 1,
        height: 2,
        depth: 2,
    };
    let layout = GpuImageLayout { offset: 1, row_bytes: 2, slice_bytes: 4 };
    let too_long = GpuImageLayout { offset: 2, ..layout };
    let bad = gpu
        .transfer()
        .copy_buffer_to_texture_result(src.as_com_ref(), too_long, image.as_com_mut(), region)
        .into_result()
        .unwrap();
    rejected(&mut gpu, bad, NC_E_OUT_OF_RANGE);
    let work = gpu
        .transfer()
        .copy_buffer_to_texture_result(src.as_com_ref(), layout, image.as_com_mut(), region)
        .into_result()
        .unwrap();
    wait(&mut gpu, &work);
    let initial = gpu.texture_snapshot(image.as_com_ref()).unwrap();
    assert_eq!(initial.pixels().unwrap(), [1, 2, 3, 4]);
    let bad = gpu
        .transfer()
        .copy_texture_to_buffer_result(image.as_com_ref(), region, dst.as_com_mut(), too_long)
        .into_result()
        .unwrap();
    rejected(&mut gpu, bad, NC_E_OUT_OF_RANGE);
    let work = gpu
        .transfer()
        .copy_texture_to_buffer_result(image.as_com_ref(), region, dst.as_com_mut(), GpuImageLayout { offset: 0, ..layout })
        .into_result()
        .unwrap();
    wait(&mut gpu, &work);
    assert_eq!(gpu.buffer_snapshot(dst.as_com_ref()).unwrap().bytes.as_slice(), [1, 1, 2, 2, 3, 3, 4, 4]);
    let before = gpu.transfer().read_texture_result(image.as_com_ref(), region, layout).into_result().unwrap();
    let mut out = NcOutputBuffer::new();
    assert_eq!(
        gpu.completion().readback(before.as_com_ref(), out.output(0, 8)).into_result(),
        Err(RENDER_E_BUSY)
    );
    let layer = GpuTextureRegion { depth: 1, ..region };
    let copy = GpuTextureCopy {
        src: layer,
        dst: GpuTextureRegion { z: 1, ..layer },
    };
    let work = gpu.transfer().copy_within_texture_result(image.as_com_mut(), copy).into_result().unwrap();
    wait(&mut gpu, &work);
    assert_eq!(gpu.texture_snapshot(image.as_com_ref()).unwrap().pixels().unwrap(), [1, 2, 1, 2]);
    assert_eq!(initial.pixels().unwrap(), [1, 2, 3, 4]);
    drop(image);
    wait(&mut gpu, &before);
    gpu.completion().readback(before.as_com_ref(), out.output(0, 8)).into_result().unwrap();
    assert_eq!(out.as_slice(), [0, 1, 0, 2, 0, 3, 0, 4]);
}

/// Two failed native markers pin two different private texture versions
/// beside the unchanged committed image. Neither one can be reused early.
#[test]
fn failed_texture_uploads_pin_their_history_slots() {
    let mut gpu = setup(64);
    let source = GpuTextureDesc {
        usage: GpuTextureUsage::COPY_SRC,
        ..GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::R8Unorm, GpuTextureUpdate::Static)
    };
    let data = crate::gpu::source::Bytes::source(vec![42]);
    let src = gpu.create_texture(source, Some(data.as_com_ref()).into()).into_result().unwrap();
    let mut dst = gpu
        .create_texture(
            GpuTextureDesc {
                usage: GpuTextureUsage::SAMPLED | GpuTextureUsage::COPY_DST,
                update: GpuTextureUpdate::Device,
                ..source
            },
            ComOption::None,
        )
        .into_result()
        .unwrap();
    let region = GpuTextureRegion {
        mip: 0,
        x: 0,
        y: 0,
        z: 0,
        width: 1,
        height: 1,
        depth: 1,
    };
    let copy = GpuTextureCopy { src: region, dst: region };
    let mut submit = |gpu: &mut DeviceFixture| {
        gpu.transfer()
            .copy_texture_result(src.as_com_ref(), dst.as_com_mut(), copy)
            .into_result()
            .unwrap()
    };
    // Delay the first fallback proof for one additional maintenance call.
    gpu.fail_next_transfer_wait();
    for _ in 0..2 {
        gpu.reject_next_submission();
        let work = submit(&mut gpu);
        failed_issue(&mut gpu, work);
    }
    let denied = submit(&mut gpu);
    rejected(&mut gpu, denied, RENDER_E_BUSY);
    let issued = submit(&mut gpu);
    wait(&mut gpu, &issued);
    assert_eq!(gpu.texture_snapshot(dst.as_com_ref()).unwrap().key.revision, 1);
}

/// Generation is an internal read. Its output is visible for sampling
/// even when the destination grants no permission to export texels.
#[test]
fn texture_copies_and_generation_are_atomic_and_obey_usage() {
    let mut gpu = setup(8);
    let source = GpuTextureDesc {
        usage: GpuTextureUsage::COPY_SRC,
        ..GpuTextureDesc::sampled_2d(Size { width: 5, height: 1 }, GpuTextureFormat::R8Unorm, GpuTextureUpdate::Static)
    };
    let data = crate::gpu::source::Bytes::source(vec![0, 0, 255, 255, 255]);
    let src = gpu.create_texture(source, Some(data.as_com_ref()).into()).into_result().unwrap();
    let desc = GpuTextureDesc {
        usage: GpuTextureUsage::SAMPLED | GpuTextureUsage::COPY_DST,
        update: GpuTextureUpdate::Device,
        mip_count: 3,
        ..source
    };
    assert_eq!(
        gpu.create_texture(desc, Some(data.as_com_ref()).into()).into_result().err(),
        Some(NC_E_INVALID_ARG)
    );
    let mut dst = gpu.create_texture(desc, ComOption::None).into_result().unwrap();
    let old = gpu.texture_snapshot(dst.as_com_ref()).unwrap();
    let region = GpuTextureRegion {
        mip: 0,
        x: 0,
        y: 0,
        z: 0,
        width: 5,
        height: 1,
        depth: 1,
    };
    let copy = GpuTextureCopy { src: region, dst: region };
    let bad = gpu
        .transfer()
        .copy_texture_result(
            src.as_com_ref(),
            dst.as_com_mut(),
            GpuTextureCopy {
                dst: GpuTextureRegion { width: 4, ..region },
                ..copy
            },
        )
        .into_result()
        .unwrap();
    rejected(&mut gpu, bad, NC_E_INVALID_ARG);
    gpu.reject_next_submission();
    let bad = gpu
        .transfer()
        .copy_texture_result(src.as_com_ref(), dst.as_com_mut(), copy)
        .into_result()
        .unwrap();
    failed_issue(&mut gpu, bad);
    assert!(Rc::ptr_eq(&old, &gpu.texture_snapshot(dst.as_com_ref()).unwrap()));
    // The fallback marker is pending. The earlier five-byte transfer
    // still occupies five of eight bytes despite its failed status.
    let denied = gpu
        .transfer()
        .copy_texture_result(src.as_com_ref(), dst.as_com_mut(), copy)
        .into_result()
        .unwrap();
    rejected(&mut gpu, denied, NC_E_OUT_OF_RANGE);
    assert!(Rc::ptr_eq(&old, &gpu.texture_snapshot(dst.as_com_ref()).unwrap()));
    let work = gpu
        .transfer()
        .copy_texture_result(src.as_com_ref(), dst.as_com_mut(), copy)
        .into_result()
        .unwrap();
    wait(&mut gpu, &work);
    let middle = gpu.texture_snapshot(dst.as_com_ref()).unwrap();
    for (base, last, status) in [(0, 0, NC_E_INVALID_ARG), (2, 1, NC_E_INVALID_ARG), (0, 3, NC_E_OUT_OF_RANGE)] {
        let bad = gpu.transfer().generate_mipmaps_result(dst.as_com_mut(), base, last).into_result().unwrap();
        rejected(&mut gpu, bad, status);
    }
    let work = gpu.transfer().generate_mipmaps_result(dst.as_com_mut(), 0, 2).into_result().unwrap();
    wait(&mut gpu, &work);
    let latest = gpu.texture_snapshot(dst.as_com_ref()).unwrap();
    assert_eq!(latest.key.revision, 2);
    assert_eq!(latest.pixels().unwrap(), [0, 0, 255, 255, 255, 51, 255, 153]);
    assert_eq!(old.pixels().unwrap(), [0; 8]);
    assert_eq!(middle.pixels().unwrap(), [0, 0, 255, 255, 255, 0, 0, 0]);
    let busy = gpu.transfer().generate_mipmaps_result(dst.as_com_mut(), 0, 1).into_result().unwrap();
    rejected(&mut gpu, busy, RENDER_E_BUSY);
    let bad = gpu
        .transfer()
        .read_texture_result(dst.as_com_ref(), region, GpuImageLayout::tightly_packed(5, 1).unwrap())
        .into_result()
        .unwrap();
    rejected(&mut gpu, bad, RENDER_E_PERMISSION);
    drop(old);
    let work = gpu.transfer().generate_mipmaps_result(dst.as_com_mut(), 1, 2).into_result().unwrap();
    wait(&mut gpu, &work);
}

/// A malformed depth word hidden in a byte buffer cannot bypass the
/// upload rules. Stage before commit and reject self-copy overlap.
#[cfg(target_endian = "little")]
#[test]
fn invalid_depth_unpack_and_overlapping_copies_leave_revision_zero() {
    let mut gpu = setup(16);
    let mut src = buffer(&mut gpu, GpuMemory::Upload, GpuBufferUsage::COPY_SRC);
    let src = crate::gpu::testing::upload_page(&mut gpu, src.as_com_mut(), &[[0; 4], f32::NAN.to_le_bytes()].concat()).unwrap();
    let desc = GpuTextureDesc {
        usage: GpuTextureUsage::SAMPLED | GpuTextureUsage::COPY_DST | GpuTextureUsage::COPY_SRC,
        mip_count: 2,
        ..GpuTextureDesc::sampled_2d(Size { width: 4, height: 1 }, GpuTextureFormat::Depth32Float, GpuTextureUpdate::Device)
    };
    let mut image = gpu.create_texture(desc, ComOption::None).into_result().unwrap();
    let r0 = GpuTextureRegion {
        mip: 0,
        x: 0,
        y: 0,
        z: 0,
        width: 2,
        height: 1,
        depth: 1,
    };
    let layout = GpuImageLayout::tightly_packed(8, 1).unwrap();
    let bad = gpu
        .transfer()
        .copy_buffer_to_texture_result(src.as_com_ref(), layout, image.as_com_mut(), r0)
        .into_result()
        .unwrap();
    rejected(&mut gpu, bad, NC_E_INVALID_ARG);
    let bad = gpu.transfer().generate_mipmaps_result(image.as_com_mut(), 0, 1).into_result().unwrap();
    rejected(&mut gpu, bad, RENDER_E_UNSUPPORTED);
    for x in 0..2 {
        let bad = gpu
            .transfer()
            .copy_within_texture_result(
                image.as_com_mut(),
                GpuTextureCopy {
                    src: r0,
                    dst: GpuTextureRegion { x, ..r0 },
                },
            )
            .into_result()
            .unwrap();
        rejected(&mut gpu, bad, NC_E_INVALID_ARG);
    }
    assert_eq!(gpu.texture_snapshot(image.as_com_ref()).unwrap().key.revision, 0);
    for dst in [GpuTextureRegion { x: 2, ..r0 }, GpuTextureRegion { mip: 1, ..r0 }] {
        let work = gpu
            .transfer()
            .copy_within_texture_result(image.as_com_mut(), GpuTextureCopy { src: r0, dst })
            .into_result()
            .unwrap();
        wait(&mut gpu, &work);
    }
}

/// Compressed copies move canonical blocks, including every final
/// short row at a mip edge. Reject a partial block in the interior.
#[test]
fn compressed_edge_copies_preserve_exact_blocks_and_bound_readback() {
    let mut gpu = setup(96);
    for format in (0..=GpuTextureFormat::Stencil8.0)
        .map(GpuTextureFormat)
        .filter(|f| f.info().unwrap().compressed())
    {
        let n = usize::from(format.info().unwrap().bytes);
        let desc = GpuTextureDesc {
            usage: GpuTextureUsage::COPY_SRC,
            mip_count: 2,
            ..GpuTextureDesc::sampled_2d(Size { width: 12, height: 12 }, format, GpuTextureUpdate::Static)
        };
        let payload = (0..13 * n).map(|i| i as u8).collect::<Vec<_>>();
        let data = crate::gpu::source::Bytes::source(payload.clone());
        let src = gpu.create_texture(desc, Some(data.as_com_ref()).into()).into_result().unwrap();
        let mut dst = gpu
            .create_texture(
                GpuTextureDesc {
                    update: GpuTextureUpdate::Device,
                    usage: GpuTextureUsage::COPY_SRC | GpuTextureUsage::COPY_DST,
                    ..desc
                },
                ComOption::None,
            )
            .into_result()
            .unwrap();
        let edge = GpuTextureRegion {
            mip: 1,
            x: 4,
            y: 0,
            z: 0,
            width: 2,
            height: 6,
            depth: 1,
        };
        let copy = GpuTextureCopy { src: edge, dst: edge };
        let bad = gpu
            .transfer()
            .copy_texture_result(
                src.as_com_ref(),
                dst.as_com_mut(),
                GpuTextureCopy {
                    src: GpuTextureRegion { x: 0, ..edge },
                    ..copy
                },
            )
            .into_result()
            .unwrap();
        rejected(&mut gpu, bad, NC_E_OUT_OF_RANGE);
        let work = gpu
            .transfer()
            .copy_texture_result(src.as_com_ref(), dst.as_com_mut(), copy)
            .into_result()
            .unwrap();
        wait(&mut gpu, &work);
        let mut expected = vec![0; 13 * n];
        for i in [10, 12] {
            expected[i * n..(i + 1) * n].copy_from_slice(&payload[i * n..(i + 1) * n]);
        }
        assert_eq!(gpu.texture_snapshot(dst.as_com_ref()).unwrap().pixels().unwrap(), expected);
        let layout = GpuImageLayout::tightly_packed(n as u64, 2).unwrap();
        for offset in [97 - 2 * n as u64, u64::MAX] {
            let bad = gpu
                .transfer()
                .read_texture_result(dst.as_com_ref(), edge, GpuImageLayout { offset, ..layout })
                .into_result()
                .unwrap();
            rejected(&mut gpu, bad, NC_E_OUT_OF_RANGE);
        }
        let read = gpu.transfer().read_texture_result(dst.as_com_ref(), edge, layout).into_result().unwrap();
        wait(&mut gpu, &read);
        let mut out = NcOutputBuffer::new();
        gpu.completion().readback(read.as_com_ref(), out.output(0, 2 * n)).into_result().unwrap();
        assert_eq!(out.as_slice(), [&payload[10 * n..11 * n], &payload[12 * n..]].concat());
    }
}

/// Imported transfers must yield on nonblocking drivers. Retrying with
/// another box or buffer must never leak an old position or a future write.
#[test]
fn imported_copy_retry_is_scoped_to_one_source_box_and_reauthorizes_the_destination() {
    use crate::gpu::testing::Image;
    let mut gpu = setup(4);
    let image = Image::ordinary(gpu.core(), Size { width: 4, height: 1 }, 1);
    let source = gpu.import_native(image.clone()).unwrap();
    let mut first = destination(&mut gpu);
    let mut second = destination(&mut gpu);
    let mut readonly = buffer(&mut gpu, GpuMemory::Upload, GpuBufferUsage::COPY_SRC);
    let request = |gpu: &mut DeviceFixture, source: &ComBox<IGpuTextureAbi>, x, dst: &mut Buffer, offset| {
        let region = GpuTextureRegion {
            mip: 0,
            x,
            y: 0,
            z: 0,
            width: 1,
            height: 1,
            depth: 1,
        };
        let layout = GpuImageLayout { offset, row_bytes: 4, slice_bytes: 4 };
        gpu.transfer()
            .copy_texture_to_buffer_result(source.as_com_ref(), region, dst.as_com_mut(), layout)
            .into_result()
            .unwrap()
    };
    // A failed observation retains all eight bytes of staging (the
    // private buffer plus the canonical scratch) until actual completion.
    // Never reuse that failed read on a later successful observation.
    let baseline = gpu.live_bytes().unwrap();
    // Both calls return the same status. Only the attempted native read
    // owns staging and needs a fallback proof. Neither owns a destination.
    for attempted in [false, true] {
        gpu.fail_read_issue(attempted);
        let work = request(&mut gpu, &source, 1, &mut first, 0);
        rejected(&mut gpu, work, RENDER_E_BACKEND);
        assert_eq!(gpu.live_bytes().unwrap(), baseline + if attempted { 8 } else { 0 });
        assert_eq!(gpu.buffer_snapshot(first.as_com_ref()).unwrap().key.revision, 0);
    }
    // The old request times out again when a new rectangle supersedes it.
    // Keep its source alive. Maintenance alone must release the allowance.
    gpu.maintain_result().into_result().unwrap();
    let account = gpu.account().unwrap();
    gpu.delay_read();
    for x in [1, 2] {
        let denied = request(&mut gpu, &source, x, &mut first, 0);
        rejected(&mut gpu, denied, RENDER_E_BUSY);
    }
    assert_eq!(account.live_bytes(), baseline + 8);
    gpu.maintain_result().into_result().unwrap();
    assert_eq!(account.live_bytes(), baseline);
    gpu.fail_next_read_wait();
    let uncertain = request(&mut gpu, &source, 1, &mut first, 0);
    rejected(&mut gpu, uncertain, RENDER_E_BACKEND);
    assert_eq!(gpu.live_bytes().unwrap(), baseline + 8);
    let pending = request(&mut gpu, &source, 1, &mut first, 0);
    rejected(&mut gpu, pending, RENDER_E_BUSY);
    let replaced = request(&mut gpu, &source, 2, &mut first, 0);
    rejected(&mut gpu, replaced, RENDER_E_BUSY);
    let denied = request(&mut gpu, &source, 2, &mut readonly, 0);
    rejected(&mut gpu, denied, RENDER_E_PERMISSION);
    let accepted = request(&mut gpu, &source, 2, &mut second, 3);
    wait(&mut gpu, &accepted);
    assert_eq!(gpu.buffer_snapshot(first.as_com_ref()).unwrap().key.revision, 0);
    assert_eq!(gpu.buffer_snapshot(second.as_com_ref()).unwrap().bytes.as_slice(), &[0, 0, 0, 2, 2, 2, 2, 0]);
    drop(accepted);

    // Dropping the import refunds the entire pending four-byte allowance
    // even when the native image still has another public import.
    let other = gpu.import_native(image).unwrap();
    // A recorded draw still owns this version. Its lifetime must neither
    // authorize another read nor keep abandoned staging charged.
    let sealed_draw = gpu.texture_snapshot(source.as_com_ref()).unwrap();
    let owners = Rc::strong_count(&sealed_draw);
    let abandoned = request(&mut gpu, &source, 1, &mut first, 0);
    rejected(&mut gpu, abandoned, RENDER_E_BUSY);
    assert_eq!(Rc::strong_count(&sealed_draw), owners + 1);
    drop(source);
    let read = {
        let page = gpu.current_buffer_page(first.as_com_ref()).into_result().unwrap();
        gpu.transfer()
            .read_buffer_result(page.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 4 })
            .into_result()
            .unwrap()
    };
    wait(&mut gpu, &read);
    assert_eq!(Rc::strong_count(&sealed_draw), 1);
    drop(read);
    let pending = request(&mut gpu, &other, 1, &mut first, 0);
    rejected(&mut gpu, pending, RENDER_E_BUSY);
    let completed = request(&mut gpu, &other, 1, &mut first, 0);
    wait(&mut gpu, &completed);
    assert_eq!(gpu.buffer_snapshot(first.as_com_ref()).unwrap().key.revision, 1);
    drop(completed);

    // No proof for the private read. Its staging must stay protected and
    // the failed read can never be used to complete a different copy.
    let baseline = gpu.live_bytes().unwrap();
    gpu.fail_read_issue(true);
    gpu.reject_next_submission();
    for _ in 0..3 {
        let denied = request(&mut gpu, &other, 1, &mut first, 0);
        rejected(&mut gpu, denied, RENDER_E_BACKEND);
        assert_eq!(gpu.live_bytes().unwrap(), baseline + 8);
        assert_eq!(gpu.buffer_snapshot(first.as_com_ref()).unwrap().key.revision, 1);
    }
}

/// One four-byte image, its four-byte readback and a native four-byte
/// staging allocation must all fit before any GPU work can be accepted.
#[test]
fn imported_read_charges_native_staging_only_until_completion() {
    use crate::gpu::testing::Image;
    for live_bytes in [11, 12] {
        let mut gpu = DeviceFixture::with_budget(
            Core::new(),
            RenderBudget {
                live_bytes,
                transfer_bytes: 4,
                feedback_bytes: 0,
                ..Default::default()
            },
        )
        .unwrap();
        let image = Image::ordinary(gpu.core(), Size { width: 1, height: 1 }, 1);
        let source = gpu.import_native(image).unwrap();
        let region = GpuTextureRegion {
            mip: 0,
            x: 0,
            y: 0,
            z: 0,
            width: 1,
            height: 1,
            depth: 1,
        };
        let layout = GpuImageLayout::tightly_packed(4, 1).unwrap();
        let work = gpu.transfer().read_texture_result(source.as_com_ref(), region, layout).into_result().unwrap();
        if live_bytes == 11 {
            rejected(&mut gpu, work, NC_E_OUT_OF_RANGE);
            assert_eq!(gpu.live_bytes().unwrap(), 4);
        } else {
            assert_eq!(gpu.live_bytes().unwrap(), 12);
            wait(&mut gpu, &work);
            assert_eq!(gpu.live_bytes().unwrap(), 8);
        }
    }
}

/// The presentation fence may signal before a mapping callback is observed.
/// A late callback keeps the shared proof and the source alive.
#[test]
fn window_copy_waits_for_the_final_draw_and_the_readback() {
    struct Proof {
        polls: u8,
    }
    impl Fence for Proof {
        fn wait(&mut self, timeout: u64) -> Result<bool, String> {
            assert_eq!(timeout, 100);
            self.polls += 1;
            Ok(self.polls > 2)
        }
        fn wait_gpu(&self) -> Result<(), String> {
            Ok(())
        }
        fn resolve_pixels(&mut self, dst: &mut [u8]) -> Result<(), String> {
            assert!(self.polls > 2);
            dst.copy_from_slice(&[1, 2, 3, 4]);
            Ok(())
        }
    }
    let image = crate::gpu::testing::Image::ordinary(Core::new(), Size { width: 1, height: 1 }, 1);
    let weak = Rc::downgrade(&image);
    let images = PassImages {
        colors: [Some(image), None, None, None],
        depth: None,
    };
    let mut outputs = batch::ChargedList::new(&Account::new(RenderBudget::default()).unwrap(), 1).unwrap();
    outputs.items.push(images);
    let mut work = SubmissionFence::<Backend, _>::batch(Some(Proof { polls: 0 }), outputs, batch::ChargedList::empty());
    work.wait_gpu().unwrap();
    assert!(!work.wait(100).unwrap());
    assert!(!work.wait(100).unwrap());
    assert!(weak.upgrade().is_some());
    assert!(work.wait(100).unwrap());
    let mut pixels = [0; 4];
    work.resolve_pixels(&mut pixels).unwrap();
    assert_eq!(pixels, [1, 2, 3, 4]);
    drop(work);
    assert!(weak.upgrade().is_none());
}

/// Failure belongs to the exact generation. Later retirement can release
/// native owners but cannot make an unsuccessful write readable.
#[test]
fn failed_write_denies_partial_preservation_and_all_reads_until_replaced() {
    let mut gpu = setup(64);
    let mut src = buffer(&mut gpu, GpuMemory::Upload, GpuBufferUsage::COPY_SRC);
    let page = crate::gpu::testing::upload_page(&mut gpu, src.as_com_mut(), &[42; 8]).unwrap();
    let mut dst = destination(&mut gpu);
    let region = GpuBufferCopy {
        src_offset: 0,
        dst_offset: 0,
        byte_len: 8,
    };
    gpu.fail_next_transfer_wait();
    let work = gpu
        .transfer()
        .copy_buffer_result(page.as_com_ref(), dst.as_com_mut(), region)
        .into_result()
        .unwrap();
    let invalid = gpu.current_buffer_page(dst.as_com_ref()).into_result().unwrap();
    assert_eq!(gpu.buffer_snapshot(dst.as_com_ref()).unwrap().ready(), Err(RENDER_E_BUSY));
    assert_eq!(gpu.completion().poll(work.as_com_ref()).into_result(), Ok(GpuCompletion::Failed));
    drop(work);
    for _ in 0..3 {
        gpu.maintain().unwrap();
    }
    let partial = gpu
        .transfer()
        .copy_buffer_result(page.as_com_ref(), dst.as_com_mut(), GpuBufferCopy { byte_len: 7, ..region })
        .into_result()
        .unwrap();
    rejected(&mut gpu, partial, RENDER_E_BACKEND);
    let replacement = gpu
        .transfer()
        .copy_buffer_result(page.as_com_ref(), dst.as_com_mut(), region)
        .into_result()
        .unwrap();
    wait(&mut gpu, &replacement);
    let range = GpuBufferRange { offset: 0, byte_len: 8 };
    let stale = gpu.transfer().read_buffer_result(invalid.as_com_ref(), range).into_result().unwrap();
    rejected(&mut gpu, stale, RENDER_E_BACKEND);
    let current = gpu.current_buffer_page(dst.as_com_ref()).into_result().unwrap();
    let read = gpu.transfer().read_buffer_result(current.as_com_ref(), range).into_result().unwrap();
    wait(&mut gpu, &read);
    let mut out = NcOutputBuffer::new();
    gpu.completion().readback(read.as_com_ref(), out.output(0, 8)).into_result().unwrap();
    assert_eq!(out.as_slice(), &[42; 8]);
}

/// The native copy-source bit on a dedicated readback primary is private.
#[test]
fn readback_allows_only_ordered_host_results() {
    let mut gpu = setup(32);
    let mut readback = buffer(&mut gpu, GpuMemory::Readback, GpuBufferUsage::COPY_DST);
    let mut src = buffer(&mut gpu, GpuMemory::Upload, GpuBufferUsage::COPY_SRC);
    let input = crate::gpu::testing::upload_page(&mut gpu, src.as_com_mut(), &[8, 9, 10]).unwrap();
    let copy = GpuBufferCopy {
        src_offset: 0,
        dst_offset: 2,
        byte_len: 3,
    };
    let work = gpu
        .transfer()
        .copy_buffer_result(input.as_com_ref(), readback.as_com_mut(), copy)
        .into_result()
        .unwrap();
    wait(&mut gpu, &work);
    let page = gpu.current_buffer_page(readback.as_com_ref()).into_result().unwrap();
    let range = GpuBufferRange { offset: 1, byte_len: 5 };
    let mut bytes = NcOutputBuffer::new();
    assert_eq!(
        gpu.read_page(page.as_com_ref(), range, bytes.output(0, 5)).into_result(),
        Err(RENDER_E_PERMISSION)
    );
    let mut dst = destination(&mut gpu);
    let denied = gpu
        .transfer()
        .copy_buffer_result(page.as_com_ref(), dst.as_com_mut(), copy)
        .into_result()
        .unwrap();
    rejected(&mut gpu, denied, RENDER_E_PERMISSION);
    let read = gpu.transfer().read_buffer_result(page.as_com_ref(), range).into_result().unwrap();
    drop((page, readback, src, input));
    wait(&mut gpu, &read);
    gpu.completion().readback(read.as_com_ref(), bytes.output(0, 5)).into_result().unwrap();
    assert_eq!(bytes.as_slice(), [0, 8, 9, 10, 0]);
}
