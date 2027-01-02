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
        let payload = gpu.resources().input(input.as_com_ref()).unwrap();
        assert_eq!(payload.base, 0);
        assert_eq!(payload.current.with_prefix(<[u8]>::len), bytes.len());
        versions.push(Rc::downgrade(&payload.current));
        owners.push(input);
    }
    for (i, owner) in owners.iter().enumerate() {
        let version = gpu.input_snapshot(owner.as_com_ref()).unwrap();
        assert_eq!(version.upload_bytes().unwrap().as_ref(), vec![i as u8; 4096 << i]);
        assert_eq!(owner.desc().into_result().unwrap().byte_len, 4096 << i);
    }
    let after = testing::upload(&mut gpu, GpuBufferUsage::NONE, &[1]).unwrap();
    assert_eq!(gpu.resources().input(after.as_com_ref()).unwrap().base, 0);
    drop(owners);
    // The last size remains in the rotation. Intermediate sizes have
    // no device owner, even though each still has a weak test observer.
    assert_eq!(versions.pop().unwrap().strong_count(), 1);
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
    assert_eq!(gpu.resources().input(second.as_com_ref()).unwrap().base, 4);
    assert_eq!(gpu.resources().input(third.as_com_ref()).unwrap().base, 256);
    let version = gpu.input_snapshot(first.as_com_ref()).unwrap();
    assert!(Rc::ptr_eq(&version, &gpu.input_snapshot(third.as_com_ref()).unwrap()));
    let bytes = version.upload_bytes().unwrap();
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
    drop(gpu);
    let mut next = setup();
    for owner in [immutable.upcast::<IGpuBufferAbi>(), writable.upcast(), transient.upcast()] {
        assert_eq!(owner.desc().into_result().unwrap().byte_len, 3);
        assert_eq!(next.resources().input(owner.as_com_ref()).err(), Some(RENDER_E_OWNER));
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
    assert!(version.zero_initial());
    assert!(version.input().is_none());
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

/// A burst may grow several times. Once consumers release their slices, the next
/// burst starts at zero with the final vector and the same native allocation.
#[test]
fn only_the_last_growth_survives_and_restarts_with_a_fresh_identity() {
    let mut gpu = setup();
    let core = gpu.core();
    let mut prep = Preparation::new(&core);
    let mut inputs = Vec::new();
    for len in [4096, 4096, 8192, 16384] {
        inputs.push(testing::upload(&mut gpu, GpuBufferUsage::VERTEX, &vec![9; len]).unwrap());
    }
    let mut snapshots = inputs.iter().map(|input| gpu.input_snapshot(input.as_com_ref()).unwrap()).collect::<Vec<_>>();
    for source in &snapshots {
        drop(source.native(&mut prep).unwrap());
    }
    let last = snapshots.pop().unwrap();
    let capacity = last.capacity();
    let pointer = last.upload_bytes().unwrap().as_ref().as_ptr();
    let key = last.key;
    assert!(capacity >= 32768);
    drop((inputs, snapshots, last));
    assert_eq!((core.created(), core.destroyed()), (4, 3));

    let small = testing::upload(&mut gpu, GpuBufferUsage::VERTEX, &[7; 3]).unwrap();
    let large = testing::upload(&mut gpu, GpuBufferUsage::UNIFORM, &vec![5; capacity - 256]).unwrap();
    let version = gpu.input_snapshot(small.as_com_ref()).unwrap();
    assert!(Rc::ptr_eq(&version, &gpu.input_snapshot(large.as_com_ref()).unwrap()));
    assert_ne!(version.key, key);
    assert_eq!(version.upload_bytes().unwrap().as_ref().as_ptr(), pointer);
    assert!(version.pending_upload());
    assert_eq!(version.byte_len(), capacity);
    assert!(version.upload_bytes().unwrap().as_ref()[3..256].iter().all(|&x| x == 0));
    assert!(version.upload_bytes().unwrap().as_ref()[256..].iter().all(|&x| x == 5));
    drop(version.native(&mut prep).unwrap());
    version.seal();
    assert!(!version.pending_upload());
    assert_eq!(core.created(), 4);
    drop((version, small, large, gpu));
    assert_eq!(core.destroyed(), 4);
}

/// Simulate two submitted users plus one recording. Repeated bursts must
/// keep all three native allocations, even after a fully idle interval.
#[test]
fn three_buffers_catch_up_independently_and_survive_idle_maintenance() {
    let mut gpu = setup();
    let core = gpu.core();
    let mut prep = Preparation::new(&core);
    let sizes = |gpu: &mut testing::TestDevice<Backend>| gpu.resources().appends.each_ref().map(|v| v.capacity());
    assert_eq!(sizes(&mut gpu), [4096; 3]);
    let mut write = |gpu: &mut testing::TestDevice<Backend>, len: usize| {
        let owner = testing::upload(gpu, GpuBufferUsage::UNIFORM, &vec![8; len]).unwrap();
        let source = gpu.input_snapshot(owner.as_com_ref()).unwrap();
        source.native(&mut prep).unwrap()
    };
    let a = write(&mut gpu, 5000);
    assert_eq!(sizes(&mut gpu), [8192, 4096, 4096]);
    let b = write(&mut gpu, 16);
    assert_eq!(sizes(&mut gpu), [8192, 8192, 4096]);
    let c = write(&mut gpu, 32);
    assert_eq!(sizes(&mut gpu), [8192; 3]);
    let mut ids = [&a, &b, &c].map(Rc::as_ptr);
    ids.sort();
    assert!(ids.windows(2).all(|pair| pair[0] != pair[1]));
    drop((a, b, c));
    for _ in 0..4 {
        gpu.maintain().unwrap();
        let held = [write(&mut gpu, 4), write(&mut gpu, 5), write(&mut gpu, 6)];
        let mut next = held.each_ref().map(Rc::as_ptr);
        next.sort();
        assert_eq!(next, ids);
        assert_eq!((core.created(), core.destroyed()), (3, 0));
    }
    drop(gpu);
    assert_eq!(core.destroyed(), 3);
}

/// A replayable recording can own every slot indefinitely. Replacement
/// must preserve each retained prefix, including the one evicted first.
#[test]
fn retained_slices_do_not_limit_new_recordings_or_extend_the_pool() {
    let mut gpu = setup();
    let mut held = Vec::new();
    for i in 0..9u8 {
        let owner = testing::upload(&mut gpu, GpuBufferUsage::VERTEX, &[i; 64]).unwrap();
        held.push(gpu.input_snapshot(owner.as_com_ref()).unwrap());
    }
    for (i, source) in held.iter().enumerate() {
        assert_eq!(source.upload_bytes().unwrap().as_ref(), &[i as u8; 64]);
        assert_eq!(Rc::strong_count(source), if i < 6 { 1 } else { 2 });
    }
}

/// Acceptance clears pooled scratch without losing capacity or native length.
/// Displacement releases consumed scratch immediately, and unconsumed
/// scratch only when the earlier capture has successfully uploaded it.
#[test]
fn append_commit_and_displacement_release_only_consumed_prefixes() {
    for upload_first in [false, true] {
        let mut gpu = setup();
        let first = testing::upload(&mut gpu, GpuBufferUsage::VERTEX, &[42; 93]).unwrap();
        let version = gpu.input_snapshot(first.as_com_ref()).unwrap();
        let input = version.initial().unwrap();
        let ptr = input.pin().unwrap().as_ptr();
        // Cancelling a tentative upload leaves the entire prefix available.
        drop(input.clone());
        assert_eq!(version.upload_bytes().unwrap().as_ref(), &[42; 93]);
        if upload_first {
            input.commit();
            let cleared = input.pin().unwrap();
            assert!(cleared.is_empty());
            assert!(cleared.capacity() >= version.capacity());
            assert_eq!(cleared.as_ptr(), ptr);
            assert!(version.input().is_none());
        }
        let mut held = Vec::new();
        for _ in 0..3 {
            let slice = testing::upload(&mut gpu, GpuBufferUsage::UNIFORM, &[9; 4]).unwrap();
            held.push(gpu.input_snapshot(slice.as_com_ref()).unwrap());
        }
        if !upload_first {
            assert_eq!(version.upload_bytes().unwrap().as_ref(), &[42; 93]);
            assert_eq!(input.pin().unwrap().as_ptr(), ptr);
            input.commit();
        }
        assert!(input.pin().is_none());
        assert!(version.input().is_none());
        assert_eq!(version.byte_len(), 93);
    }
}

/// Failure at either reservation must preserve the cursor. An owner
/// allocation error must not reach the native reservation.
#[test]
fn failed_growth_preserves_the_cursor_and_all_three_reservations() {
    let mut gpu = setup();
    let a = testing::upload(&mut gpu, GpuBufferUsage::VERTEX, &[1; 4]).unwrap();
    let before = gpu.resources().appends.each_ref().map(Rc::as_ptr);
    gpu.resources().fail_next_reservation::<ITransientGpuBufferAbi>();
    gpu.fail_buffer_reservation_after(0);
    for error in [NC_E_OUT_OF_MEMORY, RENDER_E_BACKEND] {
        assert_eq!(testing::upload(&mut gpu, GpuBufferUsage::VERTEX, &[2; 4096]).err(), Some(error));
        assert_eq!(gpu.resources().occupied::<ITransientGpuBufferAbi>(), 1);
        assert_eq!(gpu.resources().appends.each_ref().map(Rc::as_ptr), before);
    }
    let b = testing::upload(&mut gpu, GpuBufferUsage::VERTEX, &[3; 4]).unwrap();
    let source = gpu.input_snapshot(a.as_com_ref()).unwrap();
    assert!(Rc::ptr_eq(&source, &gpu.input_snapshot(b.as_com_ref()).unwrap()));
    assert_eq!(source.upload_bytes().unwrap().as_ref(), &[1, 1, 1, 1, 3, 3, 3, 3]);
}

/// Assigning a new uniform to a field keeps the previous handle alive through
/// the append. Those two versions should alternate without further allocation.
#[test]
fn replacing_a_live_handle_reuses_both_overlapping_streams() {
    let mut gpu = setup();
    let core = gpu.core();
    let mut prep = Preparation::new(&core);
    let mut previous = None;
    let mut addresses = [None; 2];
    for fill in 0..12u8 {
        let next = testing::upload(&mut gpu, GpuBufferUsage::UNIFORM, &[fill; 16]).unwrap();
        if let Some(old) = previous.replace(next) {
            let snapshot = gpu.input_snapshot(old.as_com_ref()).unwrap();
            assert_eq!(snapshot.upload_bytes().unwrap().as_ref(), &[fill - 1; 16]);
        }
        let source = gpu.input_snapshot(previous.as_ref().unwrap().as_com_ref()).unwrap();
        let native = source.native(&mut prep).unwrap();
        let identity = (source.upload_bytes().unwrap().as_ref().as_ptr(), Rc::as_ptr(&native));
        assert_eq!(*addresses[fill as usize % 2].get_or_insert(identity), identity);
        drop((source, native));
        gpu.maintain().unwrap();
    }
    assert_ne!(addresses[0], addresses[1]);
    assert_eq!((core.created(), core.destroyed()), (2, 0));
    drop(previous);
    gpu.maintain().unwrap();
    assert_eq!(core.destroyed(), 0);
    drop(gpu);
    assert_eq!(core.destroyed(), 2);
}

/// A sealed replay owner pins its own bytes and native identity. Releasing an
/// unconsumed append must also permit a reset, even without a frame boundary.
#[test]
fn captured_prefix_survives_restart_and_unused_uploads_clear() {
    let mut gpu = setup();
    let core = gpu.core();
    let first = testing::upload(&mut gpu, GpuBufferUsage::VERTEX, &[1; 8192]).unwrap();
    let capture = gpu.input_snapshot(first.as_com_ref()).unwrap();
    drop(first);
    let unused = testing::upload(&mut gpu, GpuBufferUsage::VERTEX, &[3; 7]).unwrap();
    drop(unused);
    let next = testing::upload(&mut gpu, GpuBufferUsage::UNIFORM, &[2; 19]).unwrap();
    let version = gpu.input_snapshot(next.as_com_ref()).unwrap();
    assert_eq!(version.capacity(), capture.capacity());
    assert_eq!(version.upload_bytes().unwrap().as_ref(), &[2; 19]);
    assert_eq!(capture.upload_bytes().unwrap().as_ref(), &[1; 8192]);
    let mut prep = Preparation::new(&core);
    assert!(!Rc::ptr_eq(&capture.native(&mut prep).unwrap(), &version.native(&mut prep).unwrap()));
}
