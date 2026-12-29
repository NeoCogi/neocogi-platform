//! Actual generated calls cover fixed storage, completion ownership and typed authoring.
use super::*;
use neocogi_com_sdk::NcCopyFromBufferOffset;
use crate::gpu::testing::{self, Backend, Preparation};

/// Construct a device with no target or application objects.
fn setup() -> testing::TestDevice<Backend> {
    testing::TestDevice::new(testing::Core::new()).unwrap()
}

use neocogi_com_sdk::{ComOption, NC_E_INVALID_TAG};
use crate::render::source::Bytes;

/// Test fixture with no implicit first epoch.
fn upload(gpu: &mut testing::TestDevice<Backend>, usage: GpuBufferUsage, byte_len: u64) -> ComBox<IGpuBufferAbi> {
    gpu.create_buffer(
        GpuBufferDesc {
            usage,
            byte_len,
            memory: GpuMemory::Upload,
        },
        ComOption::None,
    )
    .into_result()
    .unwrap()
}

/// Sealing returns a writer position immediately, even while the sealed
/// generation is pinned. Repeated seal and drop must not seal its replacement.
#[test]
fn a_reused_writer_never_reopens_an_older_page() {
    let mut gpu = setup();
    let mut buffer = upload(&mut gpu, GpuBufferUsage::VERTEX, 8);
    let mut older = testing::upload_page(&mut gpu, buffer.as_com_mut(), &[7; 4]).unwrap();
    gpu.seal_upload_page(older.as_com_mut()).into_result().unwrap();
    let mut newer = testing::upload_page(&mut gpu, buffer.as_com_mut(), &[2; 4]).unwrap();
    gpu.seal_upload_page(older.as_com_mut()).into_result().unwrap();
    assert_eq!(
        gpu.append_buffer(older.as_com_mut(), NcCopyFromBufferOffset::new(0, &[1])).into_result().err(),
        Some(RENDER_E_STATE)
    );
    let before = gpu.page_snapshot(older.as_com_ref()).unwrap();
    drop(older);
    gpu.maintain().unwrap();
    assert!(!gpu.page_info(newer.as_com_ref()).into_result().unwrap().sealed);
    gpu.append_buffer(newer.as_com_mut(), NcCopyFromBufferOffset::new(0, &[3; 4]))
        .into_result()
        .unwrap();
    let after = gpu.page_snapshot(newer.as_com_ref()).unwrap();
    assert_eq!(before.bytes.as_slice(), &[7; 4]);
    assert_eq!(after.bytes.as_slice(), &[2, 2, 2, 2, 3, 3, 3, 3]);
}

/// Gaps are readable zeroes. Padding after the last payload is inaccessible.
#[test]
fn mixed_usage_alignment_overflow_sealing_and_exact_read() {
    let mut gpu = setup();
    let mut buffer = upload(&mut gpu, GpuBufferUsage::VERTEX | GpuBufferUsage::UNIFORM, 260);
    let mut page = gpu.acquire_upload_page(buffer.as_com_mut()).into_result().unwrap();
    let info = gpu.page_info(page.as_com_ref()).into_result().unwrap();
    assert_eq!((info.capacity, info.initialized, info.sealed), (260, 0, false));
    for (offset, bytes) in [(0, &[][..]), (1, &[1])] {
        assert_eq!(
            gpu.append_buffer(page.as_com_mut(), NcCopyFromBufferOffset::new(offset, bytes))
                .into_result()
                .err(),
            Some(NC_E_INVALID_ARG)
        )
    }
    let (_, trace) = testing::trace_uniform_uploads(|| {
        for (offset, payload) in [(0, &[9u8][..]), (256, &[1, 2, 3, 4])] {
            let r = gpu
                .append_buffer(page.as_com_mut(), NcCopyFromBufferOffset::new(0, payload))
                .into_result()
                .unwrap();
            assert_eq!((r.offset, r.byte_len), (offset, payload.len() as u64));
        }
        assert_eq!(
            gpu.append_buffer(page.as_com_mut(), NcCopyFromBufferOffset::new(0, &[5])).into_result().err(),
            Some(NC_E_OUT_OF_RANGE)
        );
    });
    assert_eq!(trace, [1, 4]);
    assert_eq!(gpu.page_info(page.as_com_ref()).into_result().unwrap().initialized, 260);
    let mut out = NcOutputBuffer::new();
    for (offset, byte_len, base, n) in [(0, 0, 0, 0), (0, 3, 0, 4), (0, 3, 1, 3), (260, 1, 0, 1), (u64::MAX, 2, 0, 2)] {
        assert!(
            gpu.read_page(page.as_com_ref(), GpuBufferRange { offset, byte_len }, out.output(base, n))
                .into_result()
                .is_err()
        );
        assert!(out.as_slice().is_empty());
    }
    for _ in 0..2 {
        gpu.seal_upload_page(page.as_com_mut()).into_result().unwrap();
    }
    assert!(gpu.page_info(page.as_com_ref()).into_result().unwrap().sealed);
    assert_eq!(
        gpu.append_buffer(page.as_com_mut(), NcCopyFromBufferOffset::new(0, &[0])).into_result().err(),
        Some(RENDER_E_STATE)
    );
    drop(buffer);
    gpu.read_page(page.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 260 }, out.output(0, 260))
        .into_result()
        .unwrap();
    drop((page, gpu));
    assert_eq!(out.as_slice()[0], 9);
    assert_eq!(&out.as_slice()[1..256], &[0; 255]);
    assert_eq!(&out.as_slice()[256..], &[1, 2, 3, 4]);
}

/// No staging growth, no overwrite under pressure, no alias through a second device.
#[test]
fn three_pinned_pages_refund_only_after_their_last_owner() {
    let mut gpu = setup();
    let mut buffer = upload(&mut gpu, GpuBufferUsage::VERTEX, 9);
    let other = upload(&mut gpu, GpuBufferUsage::VERTEX, 9);
    let mut pins = Vec::new();
    for i in 0..3 {
        let mut page = testing::upload_page(&mut gpu, buffer.as_com_mut(), &[i; 3]).unwrap();
        gpu.check_buffer_page(buffer.as_com_ref(), page.as_com_ref()).into_result().unwrap();
        assert_eq!(
            gpu.check_buffer_page(other.as_com_ref(), page.as_com_ref()).into_result().err(),
            Some(RENDER_E_OWNER)
        );
        assert_eq!(setup().page_info(page.as_com_ref()).into_result().err(), Some(RENDER_E_OWNER));
        let r = gpu
            .append_buffer(page.as_com_mut(), NcCopyFromBufferOffset::new(0, &[i; 5]))
            .into_result()
            .unwrap();
        assert_eq!((r.offset, r.byte_len), (4, 5));
        let capture = gpu.page_snapshot(page.as_com_ref()).unwrap();
        assert_eq!(capture.bytes.as_slice()[3], 0);
        pins.push(capture);
    }
    assert_eq!(gpu.acquire_upload_page(buffer.as_com_mut()).into_result().err(), Some(RENDER_E_BUSY));
    let old = pins.pop().unwrap().key;
    let page = testing::upload_page(&mut gpu, buffer.as_com_mut(), &[7]).unwrap();
    let new = gpu.page_snapshot(page.as_com_ref()).unwrap();
    assert_ne!(old, new.key);
    assert_eq!(new.bytes.as_slice(), &[7]);
    drop((page, buffer, other));
    assert_eq!(gpu.live_bytes().unwrap(), 27);
    drop((pins, new));
    assert_eq!(gpu.live_bytes().unwrap(), 0);
    assert_eq!(gpu.linear_backing_bytes().unwrap(), 0);
}

/// A failed refresh retries the full initialized prefix, including gaps.
#[test]
fn native_owners_and_failed_uploads_preserve_exact_epochs() {
    let mut gpu = setup();
    let core = gpu.core();
    let mut buffer = upload(&mut gpu, GpuBufferUsage::VERTEX, 16);
    let mut page = testing::upload_page(&mut gpu, buffer.as_com_mut(), &[8; 16]).unwrap();
    let first = gpu.page_snapshot(page.as_com_ref()).unwrap();
    let native = first.native(&mut Preparation::new(&core)).unwrap();
    let key = first.key;
    drop((page, first));
    let second = testing::upload_page(&mut gpu, buffer.as_com_mut(), &[7; 16]).unwrap();
    let third = testing::upload_page(&mut gpu, buffer.as_com_mut(), &[6; 16]).unwrap();
    assert_eq!(gpu.acquire_upload_page(buffer.as_com_mut()).into_result().err(), Some(RENDER_E_BUSY));
    drop(native);
    page = testing::upload_page(&mut gpu, buffer.as_com_mut(), &[1; 3]).unwrap();
    gpu.append_buffer(page.as_com_mut(), NcCopyFromBufferOffset::new(0, &[2; 3]))
        .into_result()
        .unwrap();
    let value = gpu.page_snapshot(page.as_com_ref()).unwrap();
    assert_ne!(value.key, key);
    assert_eq!(value.dirty_range(), 0..7);
    let mut probe = testing::RefreshProbe { fail_next: true, ..Default::default() };
    assert!(value.native(&mut Preparation::with_probe(&core, &mut probe)).is_err());
    assert_eq!(value.dirty_range(), 0..7);
    let _ = value.native(&mut Preparation::with_probe(&core, &mut probe)).unwrap();
    assert_eq!(probe.attempts, [0..7, 0..7]);
    assert_eq!(&probe.bytes[..7], &[1, 1, 1, 0, 2, 2, 2]);
    assert_eq!(core.created(), 1);
    drop((second, third));
}

/// Test both limits independently at and immediately below the exact footprint.
#[test]
fn all_backing_is_charged_before_publication() {
    let physical = if cfg!(feature = "wgpu") { 144 } else { 96 };
    for (live_bytes, linear_backing_bytes, success) in [(48, physical, true), (47, physical, false), (48, physical - 1, false)] {
        let mut gpu = testing::TestDevice::<Backend>::with_budget(
            testing::Core::new(),
            RenderBudget {
                live_bytes,
                linear_backing_bytes,
                feedback_bytes: 0,
                transfer_bytes: 0,
                ..Default::default()
            },
        )
        .unwrap();
        let result = gpu
            .create_buffer(
                GpuBufferDesc {
                    byte_len: 16,
                    usage: GpuBufferUsage::UNIFORM,
                    memory: GpuMemory::Upload,
                },
                ComOption::None,
            )
            .into_result();
        assert_eq!(result.is_ok(), success);
        assert_eq!(gpu.linear_backing_bytes().unwrap(), if success { physical } else { 0 });
        assert_eq!(gpu.live_bytes().unwrap(), if success { 48 } else { 0 });
    }
}

#[test]
fn failed_native_reservation_refunds_all_slots() {
    for successful in 0..3 {
        let mut gpu = setup();
        gpu.fail_buffer_reservation_after(successful);
        assert_eq!(
            gpu.create_buffer(
                GpuBufferDesc {
                    byte_len: 16,
                    usage: GpuBufferUsage::VERTEX,
                    memory: GpuMemory::Upload
                },
                ComOption::None
            )
            .into_result()
            .err(),
            Some(RENDER_E_BACKEND)
        );
        assert_eq!(gpu.live_bytes().unwrap(), 0);
        assert_eq!(gpu.linear_backing_bytes().unwrap(), 0);
    }
}

#[test]
fn memory_policy_and_initialization_are_distinct_from_usage() {
    let mut gpu = setup();
    let src = Bytes::source(vec![1; 4]);
    for (memory, usage, supplied, status) in [
        (GpuMemory::Device, GpuBufferUsage::VERTEX, false, NC_E_INVALID_ARG),
        (GpuMemory::Upload, GpuBufferUsage::VERTEX, true, NC_E_INVALID_ARG),
        (GpuMemory::Readback, GpuBufferUsage::COPY_SRC, false, NC_E_INVALID_ARG),
        (GpuMemory::Readback, GpuBufferUsage::COPY_DST, true, NC_E_INVALID_ARG),
        (GpuMemory::Device, GpuBufferUsage::COPY_DST, true, NC_E_INVALID_ARG),
        (GpuMemory(99), GpuBufferUsage::VERTEX, false, NC_E_INVALID_TAG),
    ] {
        let result = gpu
            .create_buffer(GpuBufferDesc { byte_len: 4, memory, usage }, supplied.then(|| src.as_com_ref()).into())
            .into_result();
        assert_eq!(result.err(), Some(status));
    }
}

#[test]
fn validate_masks_and_initial_contents_on_the_generated_interfaces() {
    use neocogi_com_sdk::ComOption;
    let mut gpu = setup();
    let desc = GpuBufferDesc {
        byte_len: 4,
        usage: GpuBufferUsage::UNIFORM,
        memory: GpuMemory::Upload,
    };
    for usage in [
        GpuBufferUsage { bits: 0 },
        GpuBufferUsage { bits: 1 << 31 },
        GpuBufferUsage::COPY_DST,
        GpuBufferUsage::TRANSFORM_FEEDBACK,
    ] {
        assert!(matches!(
            gpu.create_buffer(GpuBufferDesc { usage, ..desc }, ComOption::None),
            ComResult::Err(NC_E_INVALID_ARG)
        ));
    }
    let image = GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Dynamic);
    for usage in [
        GpuTextureUsage { bits: 0 },
        GpuTextureUsage { bits: 1 << 31 },
        GpuTextureUsage::COPY_DST,
        GpuTextureUsage::RENDER_ATTACHMENT,
    ] {
        assert!(matches!(
            gpu.create_texture(GpuTextureDesc { usage, ..image }, ComOption::None),
            ComResult::Err(NC_E_INVALID_ARG)
        ));
    }
    assert_eq!(gpu.live_bytes().unwrap(), 0);
    let provider = neocogi_platform::render::source::Bytes::source(vec![1, 2, 3, 4]);
    let source = ComOption::Some(provider.as_com_ref());
    let buffer = gpu
        .create_buffer(GpuBufferDesc { memory: GpuMemory::Device, ..desc }, source)
        .into_result()
        .unwrap();
    let texture = gpu.create_texture(image, source).into_result().unwrap();
    assert!(buffer.query_ref::<IGpuTextureAbi>().is_err());
    assert!(texture.query_ref::<IGpuBufferAbi>().is_err());
    assert_eq!(gpu.texture_info(texture.as_com_ref()).into_result(), Ok(image));
    assert_eq!(gpu.texture_snapshot(texture.as_com_ref()).unwrap().pixels().unwrap(), &[1, 2, 3, 4]);
    assert_eq!(gpu.buffer_snapshot(buffer.as_com_ref()).unwrap().bytes().as_slice(), &[1, 2, 3, 4]);
    assert_eq!(gpu.live_bytes().unwrap(), 8);
}

#[test]
fn pitched_texture_transfers_validate_before_replacing_rows() {
    let mut gpu = setup();
    let mut texture = gpu
        .create_texture(
            GpuTextureDesc::sampled_2d(Size { width: 3, height: 2 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Dynamic),
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let region = GpuTextureRegion {
        mip: 0,
        x: 1,
        y: 0,
        z: 0,
        width: 1,
        height: 2,
        depth: 1,
    };
    let layout = GpuImageLayout { offset: 2, row_bytes: 6, slice_bytes: 12 };
    let source = neocogi_platform::render::source::Bytes::source(vec![0; 11]);
    assert_eq!(
        gpu.upload_texture(texture.as_com_mut(), region, layout, source.as_com_ref()),
        ComResult::Err(NC_E_OUT_OF_RANGE)
    );
    let source = neocogi_platform::render::source::Bytes::source(vec![9, 9, 1, 2, 3, 4, 9, 9, 5, 6, 7, 8, 9]);
    for bad in [GpuImageLayout { row_bytes: 3, ..layout }, GpuImageLayout { slice_bytes: 11, ..layout }] {
        assert_eq!(
            gpu.upload_texture(texture.as_com_mut(), region, bad, source.as_com_ref()),
            ComResult::Err(NC_E_INVALID_ARG)
        );
    }
    for bad in [GpuTextureRegion { x: u32::MAX, ..region }, GpuTextureRegion { y: 1, ..region }] {
        assert_eq!(
            gpu.upload_texture(texture.as_com_mut(), bad, layout, source.as_com_ref()),
            ComResult::Err(NC_E_OUT_OF_RANGE)
        );
    }
    assert_eq!(
        gpu.upload_texture(texture.as_com_mut(), region, GpuImageLayout { offset: u64::MAX, ..layout }, source.as_com_ref()),
        ComResult::Err(NC_E_OUT_OF_RANGE)
    );
    assert_eq!(gpu.texture_snapshot(texture.as_com_ref()).unwrap().pixels().unwrap(), &[0; 24]);
    gpu.upload_texture(texture.as_com_mut(), region, layout, source.as_com_ref())
        .into_result()
        .unwrap();
    let capture = gpu.texture_snapshot(texture.as_com_ref()).unwrap();
    assert_eq!(
        capture.pixels().unwrap(),
        &[0, 0, 0, 0, 1, 2, 3, 4, 0, 0, 0, 0, 0, 0, 0, 0, 5, 6, 7, 8, 0, 0, 0, 0]
    );
}

/// Device loss rejects both further appends and acquisition.
#[test]
fn observed_native_loss_rejects_transfers() {
    let mut gpu = setup();
    let mut buffer = upload(&mut gpu, GpuBufferUsage::VERTEX, 4);
    let mut page = gpu.acquire_upload_page(buffer.as_com_mut()).into_result().unwrap();
    gpu.core().lose();
    assert_eq!(
        gpu.append_buffer(page.as_com_mut(), NcCopyFromBufferOffset::new(0, &[1])).into_result().err(),
        Some(RENDER_E_BACKEND)
    );
    assert_eq!(gpu.acquire_upload_page(buffer.as_com_mut()).into_result().err(), Some(RENDER_E_BACKEND));
}

/// Texture capacity is charged exactly once per slot, with no extra mapping scratch.
#[test]
fn texture_capacity_is_fixed_and_failed_creation_refunds_every_slot() {
    let mut gpu = setup();
    let desc = GpuTextureDesc::sampled_2d(Size { width: 2, height: 2 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static);
    let texture = gpu
        .create_texture(
            GpuTextureDesc {
                update: GpuTextureUpdate::Dynamic,
                ..desc
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let account = gpu.account().unwrap();
    assert_eq!(account.live_bytes(), 16);
    drop(texture);
    assert_eq!(gpu.live_bytes().unwrap(), 0);
    assert_eq!(account.live_bytes(), 0);
    let mut gpu = testing::TestDevice::<Backend>::with_budget(
        testing::Core::new(),
        RenderBudget {
            live_bytes: 47,
            transfer_bytes: 0,
            feedback_bytes: 0,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(matches!(
        gpu.create_texture(
            GpuTextureDesc {
                update: GpuTextureUpdate::Streamed,
                ..desc
            },
            neocogi_com_sdk::ComOption::None
        ),
        neocogi_com_sdk::ComResult::Err(NC_E_OUT_OF_RANGE)
    ));
    assert_eq!(gpu.live_bytes().unwrap(), 0);
}
