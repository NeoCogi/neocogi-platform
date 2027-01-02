//! Exercise the generated device projections, including admission failures
//! where no public operation can be polled and no bytes should change.
use super::*;
use crate::gpu::testing::{Backend, Core, TestDevice};
use neocogi_com_sdk::{ComOption, NcOutputBuffer, NC_OK};

type DeviceFixture = TestDevice<Backend>;
type Buffer = ComBox<IWritableGpuBufferAbi>;

/// Configure transfer pressure independently of the live storage ceiling.
fn setup() -> DeviceFixture {
    DeviceFixture::new(Core::new()).unwrap()
}

fn destination(gpu: &mut DeviceFixture) -> Buffer {
    gpu.create_writable_buffer(GpuBufferDesc { usage: GpuBufferUsage::VERTEX | GpuBufferUsage::UNIFORM, byte_len: 8 }).into_result().unwrap()
}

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
/// preserve the prior generation, and the same copy can run after the pass is dropped.
#[test]
fn device_buffer_requires_an_idle_copy_and_rejects_cpu_edits() {
    let mut gpu = setup();
    let mut dst = destination(&mut gpu);
    let region = GpuBufferCopy {
        src_offset: 0,
        dst_offset: 0,
        byte_len: 8,
    };
    let copy = |gpu: &mut DeviceFixture, src: &ComBox<IGpuBufferAbi>, dst: &mut Buffer| {
        gpu.transfer()
            .copy_buffer_result(src.as_com_ref(), dst.as_com_mut(), region)
            .into_result()
            .unwrap()
    };
    let page = crate::gpu::testing::upload(&mut gpu, GpuBufferUsage::NONE, &[1; 8]).unwrap();
    let first = copy(&mut gpu, &page, &mut dst);
    wait(&mut gpu, &first);
    let before = gpu.buffer_snapshot(dst.as_com_ref()).unwrap();
    let src = crate::gpu::testing::upload(&mut gpu, GpuBufferUsage::NONE, &[2; 8]).unwrap();
    let surface = gpu.framebuffer().unwrap();
    let active = gpu.begin_pass(surface.as_com_ref(), Size { width: 1, height: 1 }).into_result().unwrap();
    let refused = copy(&mut gpu, &src, &mut dst);
    rejected(&mut gpu, refused, RENDER_E_BUSY);
    let current = gpu.buffer_snapshot(dst.as_com_ref()).unwrap();
    assert_eq!(current.key, before.key);
    assert!(Rc::ptr_eq(&before, &current));
    drop(active);
    let retry = copy(&mut gpu, &src, &mut dst);
    wait(&mut gpu, &retry);
    let after = gpu.buffer_snapshot(dst.as_com_ref()).unwrap();
    assert_eq!(after.key.revision, before.key.revision + 1);
    assert!(!Rc::ptr_eq(&before, &after));
}

#[test]
fn exact_copy_and_readback_retain_the_submitted_revisions() {
    let mut gpu = setup();
    let mut dst = destination(&mut gpu);
    let src = crate::gpu::testing::upload(&mut gpu, GpuBufferUsage::NONE, &[0, 1, 2, 3, 4, 5, 6, 7]).unwrap();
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
    let early = {
        gpu.transfer()
            .read_writable_buffer_result(dst.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 8 })
            .into_result()
            .unwrap()
    };
    rejected(&mut gpu, early, RENDER_E_BUSY);
    wait(&mut gpu, &first);
    let prior = {
        gpu.transfer()
            .read_writable_buffer_result(dst.as_com_ref(), GpuBufferRange { offset: 1, byte_len: 6 })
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
        gpu.transfer()
            .read_writable_buffer_result(dst.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 8 })
            .into_result()
            .unwrap()
    };
    drop((src, dst, old));
    wait(&mut gpu, &prior);
    wait(&mut gpu, &latest);
    let mut queue = gpu.completion();
    assert_eq!(queue.readback(first.as_com_ref(), bytes.output(0, 0)).into_result(), Err(RENDER_E_STATE));
    for _ in 0..2 {
        queue.readback(prior.as_com_ref(), bytes.output(1, 5)).into_result().unwrap();
        assert_eq!(bytes.as_slice(), &[1; 5]);
        queue.readback(latest.as_com_ref(), bytes.output(0, 8)).into_result().unwrap();
        assert_eq!(bytes.as_slice(), &[0; 8]);
    }
    for base in [7, u64::MAX] {
        assert_eq!(queue.readback(latest.as_com_ref(), bytes.output(base, 2)).into_result(), Err(NC_E_OUT_OF_RANGE));
        assert!(bytes.is_empty());
    }
    queue.readback(latest.as_com_ref(), bytes.output(8, 0)).into_result().unwrap();
}

#[test]
fn invalid_ranges_and_failed_issue_preserve_the_old_destination() {
    let mut gpu = setup();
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

    assert!(Rc::ptr_eq(&old, &gpu.buffer_snapshot(dst.as_com_ref()).unwrap()));
    let work = gpu.transfer().copy_within_buffer_result(dst.as_com_mut(), region).into_result().unwrap();
    wait(&mut gpu, &work);
    assert!(gpu.buffer_snapshot(dst.as_com_ref()).unwrap().key.revision >= 1);
}

#[test]
fn rejected_copy_leaves_the_open_input_and_destination_unchanged() {
    let mut gpu = setup();
    let mut other = setup();
    let mut dst = destination(&mut gpu);
    let mut foreign = destination(&mut other);
    let region = GpuBufferCopy { src_offset: 0, dst_offset: 0, byte_len: 2 };
    let src = gpu.append_buffer(GpuBufferUsage::NONE, neocogi_com_sdk::NcCopyFromBufferOffset::new(0, &[8])).into_result().unwrap();
    let input = src.query_ref::<IGpuBufferAbi>().unwrap();
    let adjacent = crate::gpu::testing::upload(&mut gpu, GpuBufferUsage::VERTEX, &[23; 8]).unwrap();
    let mut image = gpu.create_texture(GpuTextureDesc {
        usage: GpuTextureUsage::COPY_DST,
        ..GpuTextureDesc::sampled_2d(Size { width: 2, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Device)
    }, ComOption::None).into_result().unwrap();
    let region2 = GpuTextureRegion { x: 0, y: 0, z: 0, width: 2, height: 1, depth: 1, mip: 0 };
    let bad = GpuImageLayout { offset: 0, row_bytes: 4, slice_bytes: 8 };
    let work = gpu.transfer().copy_buffer_to_texture_result(adjacent.as_com_ref(), bad, image.as_com_mut(), region2).into_result().unwrap();
    rejected(&mut gpu, work, neocogi_com_sdk::NC_E_INVALID_ARG);
    assert_eq!(gpu.texture_snapshot(image.as_com_ref()).unwrap().key.revision, 0);
    let work = gpu.transfer().copy_buffer_result(input, foreign.as_com_mut(), region).into_result().unwrap();
    rejected(&mut gpu, work, RENDER_E_OWNER);
    let work = gpu.transfer().copy_buffer_result(input, dst.as_com_mut(), region).into_result().unwrap();
    rejected(&mut gpu, work, NC_E_OUT_OF_RANGE);
    let work = gpu.transfer().read_writable_buffer_result(dst.as_com_ref(), GpuBufferRange { offset: 7, byte_len: 2 }).into_result().unwrap();
    rejected(&mut gpu, work, NC_E_OUT_OF_RANGE);
    // Simulate a leaked recorder observation. Reject before sealing the
    // source, even when both the requested interval and owner are valid.
    let observer = gpu.resources().observe(dst.as_com_ref()).unwrap();
    let valid = GpuBufferCopy { byte_len: 1, ..region };
    let work = gpu.transfer().copy_buffer_result(input, dst.as_com_mut(), valid).into_result().unwrap();
    rejected(&mut gpu, work, RENDER_E_BUSY);
    drop(observer);
    assert_eq!(gpu.buffer_snapshot(dst.as_com_ref()).unwrap().key.revision, 0);
    let next = crate::gpu::testing::upload(&mut gpu, GpuBufferUsage::VERTEX, &[9, 10]).unwrap();
    assert!(Rc::ptr_eq(&gpu.input_snapshot(input).unwrap(), &gpu.input_snapshot(next.as_com_ref()).unwrap()));
    let work = gpu.transfer().copy_buffer_result(next.as_com_ref(), dst.as_com_mut(), region).into_result().unwrap();
    wait(&mut gpu, &work);
    assert_eq!(gpu.buffer_snapshot(dst.as_com_ref()).unwrap().key.revision, 1);
}

#[test]
fn completed_reads_and_pinned_buffer_revisions_do_not_limit_writes() {
    let mut gpu = setup();
    let mut dst = destination(&mut gpu);
    let handle = {
        gpu.transfer()
            .read_writable_buffer_result(dst.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 8 })
            .into_result()
            .unwrap()
    };
    wait(&mut gpu, &handle);
    let work = {
        gpu.transfer()
            .read_writable_buffer_result(dst.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 1 })
            .into_result()
            .unwrap()
    };
    wait(&mut gpu, &work);
    drop(handle);
    let region = GpuBufferCopy {
        src_offset: 0,
        dst_offset: 1,
        byte_len: 1,
    };
    let mut pinned = vec![];
    for _ in 0..16 {
        pinned.push(gpu.buffer_snapshot(dst.as_com_ref()).unwrap());
        let work = gpu.transfer().copy_within_buffer_result(dst.as_com_mut(), region).into_result().unwrap();
        wait(&mut gpu, &work);
    }
    let work = gpu.transfer().copy_within_buffer_result(dst.as_com_mut(), region).into_result().unwrap();
    wait(&mut gpu, &work);
    for (index, version) in pinned.iter().enumerate() {
        assert_eq!(version.key.revision, index as u64);
        assert_eq!(Rc::strong_count(version), 1);
    }
    drop(dst);
}

/// Two failed native markers pin two different private texture versions
/// beside the unchanged committed image. Neither one can be reused early.
#[test]
fn failed_texture_uploads_leave_the_destination_available() {
    let mut gpu = setup();
    let source = GpuTextureDesc {
        usage: GpuTextureUsage::COPY_SRC,
        ..GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static)
    };
    let data = crate::gpu::source::Bytes::source(vec![42; 4]);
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

    let issued = submit(&mut gpu);
    wait(&mut gpu, &issued);
    assert_eq!(gpu.texture_snapshot(dst.as_com_ref()).unwrap().key.revision, 1);
}

/// A transfer without a native encoding must never consult application data.
#[test]
fn no_cpu_emulation_for_unsupported_image_copies() {
    let mut gpu = setup();
    let desc = GpuTextureDesc {
        usage: GpuTextureUsage::COPY_DST,
        ..GpuTextureDesc::sampled_2d(Size { width: 4, height: 4 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Device)
    };
    for unsupported in [
        GpuTextureDesc { mip_count: 2, ..desc },
        GpuTextureDesc { dimension: GpuTextureDimension::D2Array, depth_or_layers: 2, ..desc },
        GpuTextureDesc { format: GpuTextureFormat::Depth24Unorm, ..desc },
        GpuTextureDesc { format: GpuTextureFormat::Etc2Rgb8Unorm, ..desc },
    ] {
        assert_eq!(gpu.capabilities().into_result().unwrap().texture_support(unsupported, 1).into_result(), Ok(GpuSupport::Unsupported));
        assert!(matches!(gpu.create_texture(unsupported, ComOption::None).into_result(), Err(RENDER_E_UNSUPPORTED)));
    }
}

/// One four-byte image, its four-byte readback and a native four-byte
/// staging allocation must all fit before any GPU work can be accepted.
#[test]
fn imported_read_waits_for_native_staging() {
    use crate::gpu::testing::Image;
    {
        let mut gpu = DeviceFixture::new(Core::new()).unwrap();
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
        wait(&mut gpu, &work);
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

    let outputs = vec![images];
    let mut work = SubmissionFence::<Backend, _>::batch(Some(Proof { polls: 0 }), outputs, Vec::new());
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
    let mut gpu = setup();
    let page = crate::gpu::testing::upload(&mut gpu, GpuBufferUsage::NONE, &[42; 8]).unwrap();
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
    let invalid = gpu.buffer_snapshot(dst.as_com_ref()).unwrap();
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
    assert_eq!(invalid.ready(), Err(RENDER_E_BACKEND));
    let read = gpu.transfer().read_writable_buffer_result(dst.as_com_ref(), range).into_result().unwrap();
    wait(&mut gpu, &read);
    let mut out = NcOutputBuffer::new();
    gpu.completion().readback(read.as_com_ref(), out.output(0, 8)).into_result().unwrap();
    assert_eq!(out.as_slice(), &[0; 8]);
}

/// A transfer-only destination can be read after its owner is gone.
#[test]
fn odd_read_survives_owner_release() {
    let mut gpu = setup();
    let mut readback = gpu.create_writable_buffer(GpuBufferDesc { usage: GpuBufferUsage::NONE, byte_len: 8 }).into_result().unwrap();
    let input = crate::gpu::testing::upload(&mut gpu, GpuBufferUsage::NONE, &[8, 9, 10]).unwrap();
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
    let range = GpuBufferRange { offset: 1, byte_len: 5 };
    let mut bytes = NcOutputBuffer::new();
    let read = gpu.transfer().read_writable_buffer_result(readback.as_com_ref(), range).into_result().unwrap();
    drop((readback, input));
    wait(&mut gpu, &read);
    gpu.completion().readback(read.as_com_ref(), bytes.output(0, 5)).into_result().unwrap();
    assert_eq!(bytes.as_slice(), [1; 5]);
}
