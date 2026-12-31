//! Actual generated calls cover fixed storage, completion ownership and typed authoring.
use super::*;
use neocogi_com_sdk::NcCopyFromBufferOffset;
use crate::gpu::testing::{self, Backend, Preparation};

/// Construct a device with no target or application objects.
fn setup() -> testing::TestDevice<Backend> {
    testing::TestDevice::new(testing::Core::new()).unwrap()
}

use crate::render::source::Bytes;

#[test]
fn growth_keeps_exact_extents_and_does_not_copy_older_appends() {
    let mut gpu = setup();
    let mut owners = Vec::new();
    let mut versions = Vec::new();
    for i in 0..5 {
        let bytes = vec![i; 4096 << i];
        let input = testing::upload(&mut gpu, GpuBufferUsage::VERTEX, &bytes).unwrap();
        let payload = gpu.resources().input(input.as_com_ref()).unwrap().read();
        assert_eq!(payload.base, 0);
        assert_eq!(payload.current.with_prefix(<[u8]>::len), bytes.len());
        versions.push(Rc::downgrade(&payload.current));
        drop(payload);
        owners.push(input);
    }
    for (i, owner) in owners.iter().enumerate() {
        let version = gpu.input_snapshot(owner.as_com_ref()).unwrap();
        assert_eq!(version.bytes.as_slice(), vec![i as u8; 4096 << i]);
        assert_eq!(owner.desc().into_result().unwrap().byte_len, 4096 << i);
    }
    let after = testing::upload(&mut gpu, GpuBufferUsage::NONE, &[1]).unwrap();
    assert_eq!(gpu.resources().input(after.as_com_ref()).unwrap().read().base, 0);
    drop(owners);
    assert!(versions.iter().all(|v| v.upgrade().is_none()));
}

#[test]
fn alignment_gaps_and_failed_registration_are_private() {
    let mut gpu = setup();
    let first = testing::upload(&mut gpu, GpuBufferUsage::NONE, &[1, 2, 3]).unwrap();
    gpu.resources().fail_next_reservation::<ITransientGpuBufferAbi>();
    assert_eq!(testing::upload(&mut gpu, GpuBufferUsage::VERTEX, &[99]).err(), Some(NC_E_OUT_OF_MEMORY));
    let second = testing::upload(&mut gpu, GpuBufferUsage::VERTEX, &[4]).unwrap();
    let third = testing::upload(&mut gpu, GpuBufferUsage::VERTEX | GpuBufferUsage::UNIFORM, &[5]).unwrap();
    assert_eq!(gpu.resources().input(second.as_com_ref()).unwrap().read().base, 4);
    assert_eq!(gpu.resources().input(third.as_com_ref()).unwrap().read().base, 256);
    let version = gpu.input_snapshot(first.as_com_ref()).unwrap();
    assert!(Rc::ptr_eq(&version, &gpu.input_snapshot(third.as_com_ref()).unwrap()));
    let bytes = version.bytes.as_slice();
    assert_eq!(&bytes[..5], &[1, 2, 3, 0, 4]);
    assert!(bytes[5..256].iter().all(|b| *b == 0));
    assert_eq!(&bytes[256..], &[5]);
    let later = testing::upload(&mut gpu, GpuBufferUsage::NONE, &[6]).unwrap();
    assert!(!Rc::ptr_eq(&version, &gpu.input_snapshot(later.as_com_ref()).unwrap()));
}

#[test]
fn buffer_authority_is_a_single_leaf_and_metadata_survives_shutdown() {
    let mut gpu = setup();
    let desc = GpuBufferDesc { usage: GpuBufferUsage::NONE, byte_len: 3 };
    let data = Bytes::source(vec![1, 2, 3]);
    let immutable = gpu.create_immutable_buffer(desc, data.as_com_ref()).into_result().unwrap();
    let writable = gpu.create_writable_buffer(desc).into_result().unwrap();
    let transient = gpu.append_buffer(desc.usage, NcCopyFromBufferOffset::new(0, &[4, 5, 6])).into_result().unwrap();
    assert!(immutable.query_ref::<IWritableGpuBufferAbi>().is_err());
    assert!(immutable.query_ref::<ITransientGpuBufferAbi>().is_err());
    assert!(writable.query_ref::<IImmutableGpuBufferAbi>().is_err());
    assert!(writable.query_ref::<ITransientGpuBufferAbi>().is_err());
    assert!(transient.query_ref::<IImmutableGpuBufferAbi>().is_err());
    assert!(transient.query_ref::<IWritableGpuBufferAbi>().is_err());
    let id = gpu.driver_identity().into_result().unwrap();
    drop(gpu);
    for owner in [immutable.upcast::<IGpuBufferAbi>(), writable.upcast(), transient.upcast()] {
        assert_eq!(owner.desc().into_result().unwrap().byte_len, 3);
        assert_eq!(owner.driver_identity().into_result().unwrap().as_raw().object, id.as_raw().object);
    }
}

#[test]
fn native_reservation_and_mask_errors_leave_no_owner() {
    let mut gpu = setup();
    let desc = GpuBufferDesc { byte_len: 4, usage: GpuBufferUsage::NONE };
    for bit in 2..32 {
        let usage = GpuBufferUsage { bits: 1 << bit };
        assert_eq!(gpu.create_writable_buffer(GpuBufferDesc { usage, ..desc }).into_result().err(), Some(NC_E_INVALID_ARG));
    }
    gpu.fail_buffer_reservation_after(0);
    assert!(gpu.create_writable_buffer(desc).into_result().is_err());
    assert_eq!(gpu.resources().occupied::<IWritableGpuBufferAbi>(), 0);
    let buffer = gpu.create_writable_buffer(desc).into_result().unwrap();
    let version = gpu.buffer_snapshot(buffer.as_com_ref()).unwrap();
    assert_eq!(version.bytes.as_slice(), &[0; 4]);
    let core = gpu.core();
    core.fail_next();
    assert!(version.native(&mut Preparation::new(&core)).is_err());
    version.native(&mut Preparation::new(&core)).unwrap();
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
    gpu.core().lose();
    assert_eq!(
        gpu.append_buffer(GpuBufferUsage::VERTEX, NcCopyFromBufferOffset::new(0, &[1])).into_result().err(),
        Some(RENDER_E_BACKEND)
    );
}

/// Texture mapping uses the existing slot without separate scratch.
#[test]
fn dynamic_and_streamed_textures_can_be_created_without_initial_data() {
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

    drop(texture);

    let mut gpu = testing::TestDevice::<Backend>::new(testing::Core::new()).unwrap();
    assert!(matches!(
        gpu.create_texture(
            GpuTextureDesc {
                update: GpuTextureUpdate::Streamed,
                ..desc
            },
            neocogi_com_sdk::ComOption::None
        ),
        neocogi_com_sdk::ComResult::Ok(_)
    ));
}
