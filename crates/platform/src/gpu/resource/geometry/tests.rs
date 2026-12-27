//! Generated calls prove range validation, authority and storage rollback.
use super::*;
use crate::gpu::testing::{Backend, Core, TestDevice};
use crate::render::geometry::{create_geometry, GpuGeometryDesc, GpuVertexStream, GpuIndexDesc, GpuIndexData};
use neocogi_com_sdk::{ComOption, NcCopyFromBufferOffset};

type Fixture = TestDevice<Backend>;
const TRIANGLE: &[GpuDrawRange] = &[GpuDrawRange { first: 0, count: 3 }];

/// Open an independent CPU target with the requested upload authority.
fn setup(write_resources: bool) -> (Fixture, ComBox<IRenderResourceGroupAbi>, ComArc<IRenderResourcesAbi>) {
    let mut gpu = Fixture::new(Core::new()).unwrap();
    let group = gpu
        .group(Default::default(), RenderGroupPermissions { write_resources, ..Default::default() })
        .unwrap();
    let resources = group.resources().into_result().unwrap();
    (gpu, group, resources)
}

/// Take the exact byte snapshot a draw would retain, including the physical busy rule.
fn snapshot(gpu: &mut Fixture, handle: &ComBox<IGpuGeometryAbi>) -> Rc<BufferVersion<Backend>> {
    gpu.tables()
        .geometries
        .get(handle.as_com_ref())
        .unwrap()
        .capture(0, 1)
        .unwrap()
        .1
        .unwrap()
        .buffer
}

/// Remaining capacity is the minimum across independent sparse streams.
/// A base at the end of either source cannot supply even its first record.
#[test]
fn distinct_streams_use_the_tightest_remaining_record_count() {
    let (mut gpu, _group, r) = setup(true);
    let a = gpu
        .create_buffer(
            r.as_com_ref(),
            GpuBufferDesc {
                byte_len: 1260,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Dynamic,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let b = gpu
        .create_buffer(
            r.as_com_ref(),
            GpuBufferDesc {
                byte_len: 64,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Dynamic,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let before = gpu.live_bytes(r.as_com_ref()).unwrap();
    for (first, second, index, error) in [
        (1, 2, 3, None),
        (1, 2, 4, Some(NC_E_OUT_OF_RANGE)),
        (1, 6, 2, Some(NC_E_OUT_OF_RANGE)),
        (5, 0, 0, Some(NC_E_OUT_OF_RANGE)),
        (0, 8, 0, Some(NC_E_OUT_OF_RANGE)),
    ] {
        let streams = [
            Some(GpuVertexStream {
                buffer: a.as_com_ref(),
                offset: u64::from(first) * 252,
                stride: 252,
                element_count: 5u32.saturating_sub(first).max(1),
            }),
            None,
            None,
            None,
            None,
            None,
            None,
            Some(GpuVertexStream {
                buffer: b.as_com_ref(),
                offset: u64::from(second) * 8,
                stride: 8,
                element_count: 8u32.saturating_sub(second).max(1),
            }),
        ];
        let desc = GpuGeometryDesc {
            primitive: Default::default(),
            streams: &streams,
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[0, 0, index]),
                update: GpuBufferUpdate::Static,
            }),
            ranges: TRIANGLE,
        };
        assert_eq!(create_geometry(&mut gpu.encoder(), r.as_com_ref(), desc).err(), error);
        // Isolate base validation from any index or range that needs a record.
        let empty = [GpuDrawRange { first: 0, count: 0 }];
        let vertices = GpuGeometryDesc {
            primitive: Default::default(),
            streams: &streams,
            indices: None,
            ranges: &empty,
        };
        let invalid_base = first == 5 || second == 8;
        assert_eq!(
            create_geometry(&mut gpu.encoder(), r.as_com_ref(), vertices).err(),
            invalid_base.then_some(NC_E_OUT_OF_RANGE)
        );
        assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), before);
    }
}

/// Direct ranges stop at the smallest remaining stream or, for vertex-ID
/// rendering, at the portable signed draw limit. The end is exclusive.
#[test]
fn direct_ranges_accept_the_exact_end_and_reject_one_past_it() {
    let (mut gpu, _group, r) = setup(true);
    let a = gpu
        .create_buffer(
            r.as_com_ref(),
            GpuBufferDesc {
                byte_len: 32,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Dynamic,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let b = gpu
        .create_buffer(
            r.as_com_ref(),
            GpuBufferDesc {
                byte_len: 40,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Dynamic,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let streams = [
        Some(GpuVertexStream {
            buffer: a.as_com_ref(),
            offset: 8,
            stride: 4,
            element_count: 6,
        }),
        None,
        None,
        None,
        None,
        None,
        None,
        Some(GpuVertexStream {
            buffer: b.as_com_ref(),
            offset: 8,
            stride: 8,
            element_count: 4,
        }),
    ];
    for (inputs, end) in [(&streams[..], 4), (&[][..], i32::MAX as u32)] {
        for (count, error) in [(1, None), (2, Some(NC_E_OUT_OF_RANGE))] {
            let ranges = [GpuDrawRange { first: end - 1, count }];
            let desc = GpuGeometryDesc {
                primitive: Default::default(),
                streams: inputs,
                indices: None,
                ranges: &ranges,
            };
            assert_eq!(create_geometry(&mut gpu.encoder(), r.as_com_ref(), desc).err(), error);
        }
    }
}

/// A gap cannot hide an invalid vertex. Later updates validate only the supplied elements.
#[test]
fn sparse_shared_streams_bound_all_indices_and_dynamic_writes_are_atomic() {
    let (mut gpu, _group, r) = setup(true);
    let mut v = gpu
        .create_buffer(
            r.as_com_ref(),
            GpuBufferDesc {
                byte_len: 32,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Dynamic,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let streams = [
        Some(GpuVertexStream {
            buffer: v.as_com_ref(),
            offset: 8,
            stride: 4,
            element_count: 6,
        }),
        None,
        None,
        None,
        None,
        None,
        None,
        Some(GpuVertexStream {
            buffer: v.as_com_ref(),
            offset: 16,
            stride: 4,
            element_count: 4,
        }),
    ];
    let ranges = [
        GpuDrawRange { first: 0, count: 2 },
        GpuDrawRange { first: 3, count: 1 },
        GpuDrawRange { first: 4, count: 0 },
    ];
    let desc = |indices| GpuGeometryDesc {
        primitive: Default::default(),
        streams: &streams,
        indices: Some(GpuIndexDesc {
            data: GpuIndexData::U16(indices),
            update: GpuBufferUpdate::Dynamic,
        }),
        ranges: &ranges,
    };
    let prior = gpu.live_bytes(r.as_com_ref()).unwrap();
    assert!(matches!(
        create_geometry(&mut gpu.encoder(), r.as_com_ref(), desc(&[0, 1, 4, 3])),
        Err(NC_E_OUT_OF_RANGE)
    ));
    assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), prior);
    let mut a = create_geometry(&mut gpu.encoder(), r.as_com_ref(), desc(&[0, 1, 2, 3])).unwrap();
    let b = create_geometry(&mut gpu.encoder(), r.as_com_ref(), desc(&[0, 1, 2, 3])).unwrap();
    crate::gpu::testing::write_buffer(&mut gpu, v.as_com_mut(), 1, &[7]).unwrap();
    drop(v);
    let before = snapshot(&mut gpu, &a);
    assert_eq!(before.key.revision, 0);
    gpu.update_indices_u16(a.as_com_mut(), NcCopyFromBufferOffset::new(0, &[2]))
        .into_result()
        .unwrap();
    let second = snapshot(&mut gpu, &a);
    assert_eq!(second.key.storage, before.key.storage);
    assert_eq!(second.key.revision, 1);
    assert_eq!(second.bytes.as_slice(), &[2, 0, 1, 0, 2, 0, 3, 0]);
    assert_eq!(before.bytes.as_slice(), &[0, 0, 1, 0, 2, 0, 3, 0]);
    assert_eq!(gpu.update_indices_u16(a.as_com_mut(), NcCopyFromBufferOffset::new(4, &[])), ComResult::Ok(()));
    gpu.update_indices_u16(a.as_com_mut(), NcCopyFromBufferOffset::new(0, &[1]))
        .into_result()
        .unwrap();
    let third = snapshot(&mut gpu, &a);
    assert_eq!(
        gpu.update_indices_u16(a.as_com_mut(), NcCopyFromBufferOffset::new(0, &[2])),
        ComResult::Err(RENDER_E_BUSY)
    );
    drop(before);
    gpu.update_indices_u16(a.as_com_mut(), NcCopyFromBufferOffset::new(0, &[0]))
        .into_result()
        .unwrap();
    assert_eq!(snapshot(&mut gpu, &a).key.revision, 3);
    drop((second, third));
    for (first, data, status) in [
        (1, &[3u16, 2, 4][..], NC_E_OUT_OF_RANGE),
        (1, &[2, u16::MAX], NC_E_OUT_OF_RANGE),
        (u64::MAX, &[1], NC_E_OUT_OF_RANGE),
        (5, &[], NC_E_OUT_OF_RANGE),
    ] {
        assert_eq!(
            gpu.update_indices_u16(a.as_com_mut(), NcCopyFromBufferOffset::new(first, data)),
            ComResult::Err(status)
        );
    }
    assert_eq!(
        gpu.update_indices_u32(a.as_com_mut(), NcCopyFromBufferOffset::new(0, &[0])),
        ComResult::Err(NC_E_INVALID_ARG)
    );
    assert!(snapshot(&mut gpu, &a).dirty.get().is_some());
    assert_eq!(snapshot(&mut gpu, &a).key.revision, 3);
    assert_eq!(snapshot(&mut gpu, &a).bytes.as_slice(), &[0, 0, 1, 0, 2, 0, 3, 0]);
    gpu.update_indices_u16(a.as_com_mut(), NcCopyFromBufferOffset::new(1, &[3, 0]))
        .into_result()
        .unwrap();
    assert_eq!(snapshot(&mut gpu, &a).bytes.as_slice(), &[0, 0, 3, 0, 0, 0, 3, 0]);
    assert_eq!(snapshot(&mut gpu, &b).bytes.as_slice(), &[0, 0, 1, 0, 2, 0, 3, 0]);
    drop((a, b));
    assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), 0);
}

/// Streamed replacement selects a free slot, clears both ends and never grows.
#[test]
fn streamed_indices_preserve_captures_and_reuse_retired_slots() {
    let (mut gpu, _group, r) = setup(true);
    let mut mesh = create_geometry(
        &mut gpu.encoder(),
        r.as_com_ref(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U32(&[0xff_ffff, 1, 2]),
                update: GpuBufferUpdate::Streamed,
            }),
            ranges: TRIANGLE,
        },
    )
    .unwrap();
    let charge = gpu.live_bytes(r.as_com_ref()).unwrap();
    let a = snapshot(&mut gpu, &mesh);
    let initial = gpu.tables().geometries.get(mesh.as_com_ref()).unwrap().audit_indices();
    assert_eq!(
        gpu.update_indices_u32(mesh.as_com_mut(), NcCopyFromBufferOffset::new(3, &[])),
        ComResult::Ok(())
    );
    assert_eq!(
        gpu.update_indices_u32(mesh.as_com_mut(), NcCopyFromBufferOffset::new(u64::MAX, &[0])),
        ComResult::Err(NC_E_OUT_OF_RANGE)
    );
    assert_eq!(
        gpu.update_indices_u16(mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, &[0])),
        ComResult::Err(NC_E_INVALID_ARG)
    );
    for (value, status) in [(1 << 24, NC_E_OUT_OF_RANGE), (u32::MAX, NC_E_OUT_OF_RANGE)] {
        assert_eq!(
            gpu.update_indices_u32(mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, &[1, 2, value])),
            ComResult::Err(status)
        );
        assert!(Rc::ptr_eq(&a, &snapshot(&mut gpu, &mesh)));
        assert_eq!(gpu.tables().geometries.get(mesh.as_com_ref()).unwrap().audit_indices(), initial);
        assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), charge);
    }
    gpu.update_indices_u32(mesh.as_com_mut(), NcCopyFromBufferOffset::new(1, &[0xff_ffff]))
        .into_result()
        .unwrap();
    let b = snapshot(&mut gpu, &mesh);
    assert_eq!(b.bytes.as_slice(), &[0, 0, 0, 0, 255, 255, 255, 0, 0, 0, 0, 0]);
    gpu.update_indices_u32(mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, &[2]))
        .into_result()
        .unwrap();
    let c = snapshot(&mut gpu, &mesh);
    assert_eq!(
        gpu.update_indices_u32(mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, &[0])),
        ComResult::Err(RENDER_E_BUSY)
    );
    assert!(Rc::ptr_eq(&c, &snapshot(&mut gpu, &mesh)));
    assert_eq!(a.bytes.as_slice(), &[255, 255, 255, 0, 1, 0, 0, 0, 2, 0, 0, 0]);
    let ptr = Rc::as_ptr(&a);
    drop(a);
    gpu.update_indices_u32(mesh.as_com_mut(), NcCopyFromBufferOffset::new(2, &[3]))
        .into_result()
        .unwrap();
    let reused = snapshot(&mut gpu, &mesh);
    assert_eq!(Rc::as_ptr(&reused), ptr);
    assert_eq!(reused.bytes.as_slice(), &[0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0]);
    assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), charge);
    drop(mesh);
    assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), 36);
    drop((b, c, reused));
    assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), 0);
}

/// No native write authority is required to initialize a new resource.
#[test]
fn construction_limits_permissions_and_revocation_apply_to_both_widths() {
    let (mut gpu, group, r) = setup(false);
    let (mut foreign, _other, _) = setup(true);
    for (data, error) in [
        (&[0u32, 1, 1 << 24][..], NC_E_OUT_OF_RANGE),
        (&[0, 1, u32::MAX], NC_E_OUT_OF_RANGE),
        (&[], NC_E_INVALID_ARG),
    ] {
        assert!(
            matches!(create_geometry(&mut gpu.encoder(),r.as_com_ref(),GpuGeometryDesc{primitive:Default::default(),streams:&[],indices:Some(GpuIndexDesc{data:GpuIndexData::U32(data),update:GpuBufferUpdate::Static}),ranges:TRIANGLE}),Err(e) if e==error)
        );
    }
    for ranges in [&[][..], &[GpuDrawRange { first: u32::MAX, count: 1 }], &[GpuDrawRange { first: 1, count: 3 }]] {
        assert!(
            create_geometry(
                &mut gpu.encoder(),
                r.as_com_ref(),
                GpuGeometryDesc {
                    primitive: Default::default(),
                    streams: &[],
                    indices: Some(GpuIndexDesc {
                        data: GpuIndexData::U16(&[0, 1, 2]),
                        update: GpuBufferUpdate::Streamed
                    }),
                    ranges
                }
            )
            .is_err()
        );
    }
    assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), 0);
    let mut mesh = create_geometry(
        &mut gpu.encoder(),
        r.as_com_ref(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[0, 1, 2]),
                update: GpuBufferUpdate::Dynamic,
            }),
            ranges: TRIANGLE,
        },
    )
    .unwrap();
    let mut wide = create_geometry(
        &mut gpu.encoder(),
        r.as_com_ref(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U32(&[0, 1, 2]),
                update: GpuBufferUpdate::Streamed,
            }),
            ranges: TRIANGLE,
        },
    )
    .unwrap();
    // Do not hold a capture. Either update would succeed with write permission.
    let prior = gpu.live_bytes(r.as_com_ref()).unwrap();
    let narrow_before = gpu.tables().geometries.get(mesh.as_com_ref()).unwrap().audit_indices();
    let wide_before = gpu.tables().geometries.get(wide.as_com_ref()).unwrap().audit_indices();
    assert_eq!(
        gpu.update_indices_u16(mesh.as_com_mut(), NcCopyFromBufferOffset::new(1, &[2])),
        ComResult::Err(RENDER_E_PERMISSION)
    );
    assert_eq!(
        gpu.update_indices_u32(wide.as_com_mut(), NcCopyFromBufferOffset::new(1, &[2])),
        ComResult::Err(RENDER_E_PERMISSION)
    );
    assert_eq!(
        gpu.update_indices_u32(wide.as_com_mut(), NcCopyFromBufferOffset::new(0, &[])),
        ComResult::Err(RENDER_E_PERMISSION)
    );
    assert_eq!(gpu.tables().geometries.get(mesh.as_com_ref()).unwrap().audit_indices(), narrow_before);
    assert_eq!(gpu.tables().geometries.get(wide.as_com_ref()).unwrap().audit_indices(), wide_before);
    assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), prior);
    let empty = || NcCopyFromBufferOffset::new(0, &[] as &[u16]);
    assert_eq!(gpu.update_indices_u16(mesh.as_com_mut(), empty()), ComResult::Err(RENDER_E_PERMISSION));
    assert_eq!(foreign.update_indices_u16(mesh.as_com_mut(), empty()), ComResult::Err(RENDER_E_OWNER));
    drop(group);
    assert_eq!(gpu.update_indices_u16(mesh.as_com_mut(), empty()), ComResult::Err(NC_E_DROPPED));
}

/// An invalid initial offset is checked inside the encoder. The stale
/// recording must be released even though storage will never be selected.
#[test]
fn invalid_creation_offsets_still_discard_an_abandoned_frame() {
    use ComOption::None as Empty;
    let (mut gpu, _owner, r) = setup(true);
    let account = gpu.domain(r.as_com_ref()).unwrap().account.clone();
    let rect = Rect { x: 0, y: 0, width: 4, height: 4 };
    for (wide, range_offset, index_offset) in [(false, 1, 0), (true, 1, 0), (false, 0, 1), (true, 0, 1)] {
        let mut frame = gpu.begin_frame().into_result().unwrap();
        let mut view = gpu
            .begin_view(frame.as_com_mut(), RenderViewRoot { local: rect, target: rect }, r.as_com_ref())
            .into_result()
            .unwrap();
        gpu.clear_color(view.as_com_mut(), 0).into_result().unwrap();
        drop(frame);
        assert!(account.pending_bytes() > 0);

        let group = r.as_com_ref();
        let ranges = NcCopyFromBufferOffset::new(range_offset, TRIANGLE);
        let update = GpuBufferUpdate::Static;
        let result = if wide {
            let indices = NcCopyFromBufferOffset::new(index_offset, &[0, 1, 2]);
            gpu.create_indexed_geometry_u32(
                group,
                Default::default(),
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                [GpuVertexStreamInfo::EMPTY; 16],
                ranges,
                update,
                indices,
            )
        } else {
            let indices = NcCopyFromBufferOffset::new(index_offset, &[0, 1, 2]);
            gpu.create_indexed_geometry_u16(
                group,
                Default::default(),
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                [GpuVertexStreamInfo::EMPTY; 16],
                ranges,
                update,
                indices,
            )
        };
        assert!(matches!(result, ComResult::Err(NC_E_INVALID_ARG)));
        assert_eq!(
            account.pending_bytes(),
            0,
            "wide={wide}, range offset={range_offset}, index offset={index_offset}"
        );
    }
}

/// Call the raw generated methods to cover checks which a Rust helper normally supplies.
#[test]
fn constructor_checks_offsets_roles_authority_and_failed_registration() {
    use ComOption::{None as Empty, Some as Stream};
    let (mut gpu, _group, r) = setup(true);
    let other = gpu.group(Default::default(), Default::default()).unwrap();
    let foreign = other.resources().into_result().unwrap();
    let v = gpu
        .create_buffer(
            r.as_com_ref(),
            GpuBufferDesc {
                byte_len: 12,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Dynamic,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let u = gpu
        .create_buffer(
            r.as_com_ref(),
            GpuBufferDesc {
                byte_len: 12,
                usage: GpuBufferUsage::UNIFORM,
                update: GpuBufferUpdate::Dynamic,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let account = gpu.domain(r.as_com_ref()).unwrap().account.clone();
    let prior = account.live_bytes();
    let mut attempt = |resources, buffer, offset: u64, ranges, indices, update| {
        let mut streams = [GpuVertexStreamInfo::EMPTY; 16];
        streams[0] = GpuVertexStreamInfo { offset: 0, stride: 4, element_count: 3 };
        streams[1].offset = offset;
        gpu.create_indexed_geometry_u16(
            resources,
            Default::default(),
            Stream(buffer),
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            streams,
            NcCopyFromBufferOffset::new(ranges, TRIANGLE),
            update,
            NcCopyFromBufferOffset::new(indices, &[0, 1, 2]),
        )
        .into_result()
        .err()
    };
    let update = GpuBufferUpdate::Static;
    assert_eq!(attempt(foreign.as_com_ref(), v.as_com_ref(), 0, 0, 0, update), Some(RENDER_E_OWNER));
    assert_eq!(attempt(r.as_com_ref(), u.as_com_ref(), 0, 0, 0, update), Some(NC_E_INVALID_ARG));
    for (first, range_offset, data_offset, mode) in [(0, 1, 0, update), (0, 0, 1, update), (1, 0, 0, update)] {
        assert_eq!(
            attempt(r.as_com_ref(), v.as_com_ref(), first, range_offset, data_offset, mode),
            Some(NC_E_INVALID_ARG)
        );
    }
    // A valid GPU-only policy would bypass validation of index elements.
    assert_eq!(
        attempt(r.as_com_ref(), v.as_com_ref(), 0, 0, 0, GpuBufferUpdate::Device),
        Some(NC_E_INVALID_ARG)
    );
    // An invalid enum discriminant is rejected by generated decoding before dispatch.
    assert_eq!(
        attempt(r.as_com_ref(), v.as_com_ref(), 0, 0, 0, GpuBufferUpdate(99)),
        Some(neocogi_com_sdk::NC_E_INVALID_TAG)
    );
    let streams = [None; 17];
    assert!(matches!(
        create_geometry(
            &mut gpu.encoder(),
            r.as_com_ref(),
            GpuGeometryDesc {
                primitive: Default::default(),
                streams: &streams,
                indices: None,
                ranges: TRIANGLE
            }
        ),
        Err(NC_E_INVALID_ARG)
    ));
    let stream = Some(GpuVertexStream {
        buffer: v.as_com_ref(),
        offset: 0,
        stride: 4,
        element_count: 3,
    });
    gpu.fail_next_geometry_registration();
    assert!(matches!(
        create_geometry(
            &mut gpu.encoder(),
            r.as_com_ref(),
            GpuGeometryDesc {
                primitive: Default::default(),
                streams: &[stream],
                indices: Some(GpuIndexDesc {
                    data: GpuIndexData::U32(&[0, 1, 2]),
                    update: GpuBufferUpdate::Streamed
                }),
                ranges: TRIANGLE
            }
        ),
        Err(NC_E_OUT_OF_MEMORY)
    ));
    assert_eq!(account.live_bytes(), prior);
}

/// A failed reservation at any point must return the owner's slot, the
/// range storage and all earlier index versions. Derive the metadata size
/// from the target architecture instead of hard-coding a pointer size.
#[test]
fn each_geometry_reservation_rolls_back_and_temporary_meshes_reuse_their_budget() {
    let metadata = (size_of::<[Option<Stream>; 16]>() + std::mem::size_of_val(TRIANGLE)) as u64;
    for limit in [metadata - 1, metadata + 5, metadata + 11, metadata + 17, metadata + 18] {
        let mut device = Fixture::new(Core::new()).unwrap();
        let group = device
            .group(
                RenderGroupLimits {
                    resources: 1,
                    live_bytes: limit,
                    ..Default::default()
                },
                Default::default(),
            )
            .unwrap();
        let r = group.resources().into_result().unwrap();
        let desc = || GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[0, 1, 2]),
                update: GpuBufferUpdate::Streamed,
            }),
            ranges: TRIANGLE,
        };
        for _ in 0..128 {
            VALIDATED.set(0);
            let result = create_geometry(&mut device.encoder(), r.as_com_ref(), desc());
            if limit == metadata + 18 {
                let mesh = result.unwrap();
                assert_eq!(VALIDATED.get(), 3);
                assert_eq!(device.live_bytes(r.as_com_ref()).unwrap(), limit);
                assert!(matches!(create_geometry(&mut device.encoder(), r.as_com_ref(), desc()), Err(NC_E_OUT_OF_RANGE)));
                drop(mesh);
            } else {
                assert!(matches!(result, Err(NC_E_OUT_OF_RANGE)));
                assert_eq!(VALIDATED.get(), 0);
            }
            assert_eq!(device.live_bytes(r.as_com_ref()).unwrap(), 0);
            assert!(device.tables().geometries.entries.is_empty());
            // Probe the resource count independently of the byte limit.
            let probe = device
                .create_buffer(
                    r.as_com_ref(),
                    GpuBufferDesc {
                        byte_len: 4,
                        usage: GpuBufferUsage::UNIFORM,
                        update: GpuBufferUpdate::Dynamic,
                    },
                    neocogi_com_sdk::ComOption::None,
                )
                .into_result()
                .unwrap();
            drop(probe);
        }
    }
}

/// A correct identity returned by foreign code cannot replace device registration.
#[test]
fn geometry_requires_registration_even_with_the_matching_driver_identity() {
    #[com_object(persist = false, interfaces(IGpuGeometry), ownership = exclusive)]
    struct ForeignGeometry {
        identity: DriverIdentity,
    }
    impl IRenderDriverBound for ForeignGeometry {
        fn driver_identity(&self) -> ComResult<neocogi_com_sdk::ComArc<IRenderDriverIdentityAbi>, neocogi_com_sdk::NcStatus> {
            ComResult::Ok(self.identity.clone())
        }
    }
    impl IGpuGeometry for ForeignGeometry {}
    let (mut device, _owner, r) = setup(true);
    let mut fake: ComBox<IGpuGeometryAbi> = ComBox::new(ForeignGeometry {
        identity: device.driver_identity().into_result().unwrap(),
    });
    assert_eq!(
        device.update_indices_u16(fake.as_com_mut(), NcCopyFromBufferOffset::new(0, &[])),
        ComResult::Err(RENDER_E_OWNER)
    );
    let mut direct = create_geometry(
        &mut device.encoder(),
        r.as_com_ref(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: None,
            ranges: TRIANGLE,
        },
    )
    .unwrap();
    assert_eq!(
        device.update_indices_u32(direct.as_com_mut(), NcCopyFromBufferOffset::new(0, &[])),
        ComResult::Err(RENDER_E_STATE)
    );
}

/// A pinned revision never requires another charge during an update, even at the exact limit.
#[test]
fn dynamic_slots_are_charged_before_first_use() {
    let mut gpu = Fixture::new(Core::new()).unwrap();
    for indices in [false, true] {
        let metadata = if indices {
            size_of::<[Option<Stream>; 16]>() + std::mem::size_of_val(TRIANGLE)
        } else {
            0
        };
        let limit = metadata as u64 + if indices { 18 } else { 24 };
        let group = gpu
            .group(RenderGroupLimits { live_bytes: limit, ..Default::default() }, Default::default())
            .unwrap();
        let r = group.resources().into_result().unwrap();
        if indices {
            let desc = GpuGeometryDesc {
                primitive: Default::default(),
                streams: &[],
                indices: Some(GpuIndexDesc {
                    data: GpuIndexData::U16(&[0, 1, 2]),
                    update: GpuBufferUpdate::Dynamic,
                }),
                ranges: TRIANGLE,
            };
            let mut mesh = create_geometry(&mut gpu.encoder(), r.as_com_ref(), desc).unwrap();
            let captured = snapshot(&mut gpu, &mesh);
            assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), limit);
            gpu.update_indices_u16(mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, &[2]))
                .into_result()
                .unwrap();
            assert_eq!(captured.bytes.as_slice(), &[0, 0, 1, 0, 2, 0]);
            assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), limit);
        } else {
            let mut buffer = gpu
                .create_buffer(
                    r.as_com_ref(),
                    GpuBufferDesc {
                        byte_len: 6,
                        usage: GpuBufferUsage::UNIFORM,
                        update: GpuBufferUpdate::Dynamic,
                    },
                    neocogi_com_sdk::ComOption::None,
                )
                .into_result()
                .unwrap();
            let captured = gpu.buffer_snapshot(r.as_com_ref(), buffer.as_com_ref()).unwrap();
            assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), limit);
            gpu.upload_buffer(buffer.as_com_mut(), NcCopyFromBufferOffset::new(2, &[9]))
                .into_result()
                .unwrap();
            assert_eq!(captured.bytes.as_slice(), &[0; 6]);
            assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), limit);
        }
    }
}

/// Both construction and mutation use the source width even when a backend
/// requires wider elements. Metadata never exposes the upload slot.
#[test]
fn byte_indices_and_sparse_metadata_use_source_units() {
    use crate::render::geometry::update_indices;
    let (mut gpu, group, r) = setup(true);
    let v = gpu
        .create_buffer(
            r.as_com_ref(),
            GpuBufferDesc {
                byte_len: 1028,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Dynamic,
            },
            ComOption::None,
        )
        .into_result()
        .unwrap();
    let mut streams = [None; 16];
    streams[15] = Some(GpuVertexStream {
        buffer: v.as_com_ref(),
        offset: 4,
        stride: 4,
        element_count: 256,
    });
    let mut mesh = create_geometry(
        &mut gpu.encoder(),
        r.as_com_ref(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &streams,
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U8(&[255, 1, 2, 3]),
                update: GpuBufferUpdate::Dynamic,
            }),
            ranges: &[GpuDrawRange { first: 1, count: 3 }, GpuDrawRange { first: 0, count: 2 }],
        },
    )
    .unwrap();
    drop(v);
    let meta = gpu.geometry_info(mesh.as_com_ref()).into_result().unwrap();
    assert_eq!(meta.stream_mask, 1 << 15);
    assert_eq!(meta.primitive.topology, GpuPrimitiveTopology::Triangles);
    assert!(!meta.primitive.restart);
    assert_eq!(meta.range_count, 2);
    assert!(matches!(meta.vertex_capacity, ComOption::Some(256)));
    let ComOption::Some(info) = meta.indices else { panic!() };
    assert_eq!(info.format, GpuIndexFormat::U8);
    assert_eq!(info.update, GpuBufferUpdate::Dynamic);
    assert_eq!(info.element_count, 4);
    let span = gpu.geometry_stream(mesh.as_com_ref(), 15).into_result().unwrap();
    assert_eq!((span.offset, span.stride, span.element_count), (4, 4, 256));
    assert_eq!(gpu.geometry_stream(mesh.as_com_ref(), 14).into_result().err(), Some(NC_E_INVALID_ARG));
    assert_eq!(gpu.geometry_stream(mesh.as_com_ref(), 16).into_result().err(), Some(NC_E_OUT_OF_RANGE));
    let range = gpu.geometry_range(mesh.as_com_ref(), 1).into_result().unwrap();
    assert_eq!((range.first, range.count), (0, 2));
    assert_eq!(gpu.geometry_range(mesh.as_com_ref(), 2).into_result().err(), Some(NC_E_OUT_OF_RANGE));
    let previous = snapshot(&mut gpu, &mesh);
    assert_eq!(update_indices(&mut gpu.encoder(), &mut mesh, 2, GpuIndexData::U16(&[7])), Err(NC_E_INVALID_ARG));
    assert_eq!(update_indices(&mut gpu.encoder(), &mut mesh, 4, GpuIndexData::U8(&[7])), Err(NC_E_OUT_OF_RANGE));
    assert_eq!(update_indices(&mut gpu.encoder(), &mut mesh, 4, GpuIndexData::U8(&[])), Ok(()));
    assert!(Rc::ptr_eq(&previous, &snapshot(&mut gpu, &mesh)));
    update_indices(&mut gpu.encoder(), &mut mesh, 2, GpuIndexData::U8(&[255])).unwrap();
    assert_eq!(snapshot(&mut gpu, &mesh).bytes.as_slice(), &[255, 0, 1, 0, 255, 0, 3, 0]);
    assert_eq!(previous.bytes.as_slice(), &[255, 0, 1, 0, 2, 0, 3, 0]);
    let (mut foreign, _group, _r) = setup(true);
    assert_eq!(foreign.geometry_info(mesh.as_com_ref()).into_result().err(), Some(RENDER_E_OWNER));
    drop(group);
    assert_eq!(gpu.geometry_info(mesh.as_com_ref()).into_result().err(), Some(NC_E_DROPPED));
    assert_eq!(gpu.geometry_stream(mesh.as_com_ref(), 15).into_result().err(), Some(NC_E_DROPPED));
    assert_eq!(gpu.geometry_range(mesh.as_com_ref(), 0).into_result().err(), Some(NC_E_DROPPED));
}

/// A legal future patch at the upper boundary must fit the chosen native slot.
#[test]
fn maximum_disabled_restart_index_survives_physical_conversion() {
    let data = IndexData::U16(&[0, 65535]);
    assert_eq!(data.validate(Some(65535)), Err(NC_E_OUT_OF_RANGE));
    data.validate(Some(65536)).unwrap();
    assert_eq!(data.physical(false, None), IndexFormat::U16);
    assert_eq!(data.physical(true, Some(65535)), IndexFormat::U16);
    assert_eq!(data.physical(true, Some(65536)), IndexFormat::U32);
    let mut bytes = [0; 8];
    data.copy_to(data.physical(true, None), &mut bytes);
    assert_eq!(bytes, [0, 0, 0, 0, 255, 255, 0, 0]);
}

/// Decode just the submitted slice. Prefix and tail capacity stay private.
fn physical(gpu: &mut Fixture, mesh: &ComBox<IGpuGeometryAbi>, ordinal: u32) -> Vec<u32> {
    let (range, binding) = gpu.tables().geometries.get(mesh.as_com_ref()).unwrap().capture(ordinal, 1).unwrap();
    let DrawRange::Indices { first, count, .. } = range else {
        panic!("expected indexed list")
    };
    let binding = binding.unwrap();
    let width = binding.format.width();
    binding
        .buffer
        .bytes
        .as_slice()
        .chunks_exact(width)
        .skip(first as usize)
        .take(count as usize)
        .map(|chunk| {
            let mut buf = [0; 4];
            buf[..width].copy_from_slice(chunk);
            u32::from_le_bytes(buf)
        })
        .collect()
}

/// The ordinal selects a range. Its first element is independent of the
/// physical width, and assembly can assign a different physical first.
#[test]
fn index_ranges_select_elements_in_the_whole_allocation() {
    let (mut gpu, _owner, r) = setup(true);
    let ranges = [GpuDrawRange { first: 3, count: 2 }];
    for (data, width) in [
        (GpuIndexData::U8(&[0, 0, 0, 7, 8]), 2),
        (GpuIndexData::U16(&[0, 0, 0, 7, 8]), if cfg!(target_arch = "wasm32") { 4 } else { 2 }),
        (GpuIndexData::U32(&[0, 0, 0, 7, 8]), 4),
    ] {
        let mesh = create_geometry(
            &mut gpu.encoder(),
            r.as_com_ref(),
            GpuGeometryDesc {
                streams: &[],
                primitive: GpuPrimitiveState {
                    topology: GpuPrimitiveTopology::Points,
                    restart: false,
                },
                indices: Some(GpuIndexDesc { data, update: GpuBufferUpdate::Static }),
                ranges: &ranges,
            },
        )
        .unwrap();
        let (range, index) = gpu.tables().geometries.get(mesh.as_com_ref()).unwrap().capture(0, 1).unwrap();
        let DrawRange::Indices { first, count, .. } = range else {
            panic!("indexed points")
        };
        let index = index.unwrap();
        assert_eq!((first, count), (3, 2));
        assert_eq!(first as usize * index.format.width(), 3 * width);
        assert_eq!(index.buffer.bytes.len(), 5 * width);
        assert_eq!(physical(&mut gpu, &mesh, 0), [7, 8]);
    }

    // Two line strips expand into successive line lists. The second authored
    // range starts at zero but its physical indices follow four earlier ones.
    let ranges = [GpuDrawRange { first: 3, count: 3 }, GpuDrawRange { first: 0, count: 3 }];
    let mesh = create_geometry(
        &mut gpu.encoder(),
        r.as_com_ref(),
        GpuGeometryDesc {
            streams: &[],
            primitive: GpuPrimitiveState {
                topology: GpuPrimitiveTopology::LineStrip,
                restart: false,
            },
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U8(&[0, 1, 2, 3, 4, 5]),
                update: GpuBufferUpdate::Static,
            }),
            ranges: &ranges,
        },
    )
    .unwrap();
    for (ordinal, expected) in [(0, 0), (1, 4)] {
        let (range, _) = gpu.tables().geometries.get(mesh.as_com_ref()).unwrap().capture(ordinal, 1).unwrap();
        assert!(matches!(range, DrawRange::Indices { first, count: 4, .. } if first == expected));
        assert_eq!(
            gpu.geometry_range(mesh.as_com_ref(), ordinal).into_result().unwrap().first,
            ranges[ordinal as usize].first
        );
    }
    assert_eq!(physical(&mut gpu, &mesh, 0), [3, 4, 4, 5]);
    assert_eq!(physical(&mut gpu, &mesh, 1), [0, 1, 1, 2]);
}

/// Use the real encoder thunks over all source widths, with and without
/// splitting. The odd strip triangle must keep its winding and last vertex.
#[test]
fn declared_widths_and_modes_assemble_the_same_primitives() {
    use GpuPrimitiveTopology as T;
    let (mut gpu, _owner, r) = setup(true);
    let cases: &[(T, &[u32], &[u32])] = &[
        (T::Points, &[0, 1, 2, 3], &[0, 1, 2, 3, 4, 5, 6]),
        (T::Lines, &[0, 1, 2, 3], &[0, 1, 2, 3, 4, 5]),
        (T::LineStrip, &[0, 1, 1, 2, 2, 3], &[0, 1, 1, 2, 2, 3, 4, 5, 5, 6]),
        (T::LineLoop, &[0, 1, 1, 2, 2, 3, 3, 0], &[0, 1, 1, 2, 2, 3, 3, 0, 4, 5, 5, 6, 6, 4]),
        (T::Triangles, &[0, 1, 2, 3], &[0, 1, 2, 4, 5, 6]),
        (T::TriangleStrip, &[0, 1, 2, 2, 1, 3], &[0, 1, 2, 2, 1, 3, 4, 5, 6]),
        (T::TriangleFan, &[0, 1, 2, 0, 2, 3], &[0, 1, 2, 0, 2, 3, 4, 5, 6]),
    ];
    for &(topology, whole, split) in cases {
        for restart in [false, true] {
            let values = &[u32::MAX, 0, 1, 2, 3, u32::MAX, u32::MAX, 4, 5, 6, u32::MAX];
            let shorts = values.map(|x| x as u16);
            let bytes = values.map(|x| x as u8);
            let ranges = [if restart {
                GpuDrawRange { first: 0, count: 11 }
            } else {
                GpuDrawRange { first: 1, count: 4 }
            }];
            // Use valid gap elements even for wide disabled-restart input.
            let plain = values.map(|x| x.min(6));
            for data in [
                GpuIndexData::U8(&bytes),
                GpuIndexData::U16(&shorts),
                GpuIndexData::U32(if restart { values } else { &plain }),
            ] {
                let mesh = create_geometry(
                    &mut gpu.encoder(),
                    r.as_com_ref(),
                    GpuGeometryDesc {
                        streams: &[],
                        primitive: GpuPrimitiveState { topology, restart },
                        indices: Some(GpuIndexDesc { data, update: GpuBufferUpdate::Static }),
                        ranges: &ranges,
                    },
                )
                .unwrap();
                // Native independent lists leave tail assembly to the GPU.
                assert_eq!(
                    physical(&mut gpu, &mesh, 0),
                    if restart { split } else { whole },
                    "mode {topology:?}, restart {restart}"
                );
                assert_eq!(gpu.geometry_range(mesh.as_com_ref(), 0).into_result().unwrap().count, ranges[0].count);
            }
        }
    }
}

/// Joining overlapping strips changes counts and parity. Earlier recordings
/// retain the old bytes, while failed or busy patches keep the active table.
#[test]
fn restart_patches_preserve_prior_versions_and_recompile_intersections() {
    use crate::render::geometry::update_indices;
    let (mut gpu, _owner, r) = setup(true);
    let v = gpu
        .create_buffer(
            r.as_com_ref(),
            GpuBufferDesc {
                byte_len: 28,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Dynamic,
            },
            ComOption::None,
        )
        .into_result()
        .unwrap();
    let ranges = [
        GpuDrawRange { first: 0, count: 8 },
        GpuDrawRange { first: 1, count: 7 },
        GpuDrawRange { first: 5, count: 3 },
        GpuDrawRange { first: 3, count: 2 },
    ];
    for update in [GpuBufferUpdate::Dynamic, GpuBufferUpdate::Streamed] {
        let mut mesh = create_geometry(
            &mut gpu.encoder(),
            r.as_com_ref(),
            GpuGeometryDesc {
                streams: &[Some(GpuVertexStream {
                    buffer: v.as_com_ref(),
                    offset: 0,
                    stride: 4,
                    element_count: 7,
                })],
                primitive: GpuPrimitiveState {
                    topology: GpuPrimitiveTopology::TriangleStrip,
                    restart: true,
                },
                indices: Some(GpuIndexDesc {
                    data: GpuIndexData::U8(&[0, 1, 2, 3, 255, 4, 5, 6]),
                    update,
                }),
                ranges: &ranges,
            },
        )
        .unwrap();
        assert_eq!(physical(&mut gpu, &mesh, 0), [0, 1, 2, 2, 1, 3, 4, 5, 6]);
        assert_eq!(physical(&mut gpu, &mesh, 1), [1, 2, 3, 4, 5, 6]);
        let old = snapshot(&mut gpu, &mesh);
        let old_bytes = old.bytes.as_slice().to_vec();
        assert_eq!(update_indices(&mut gpu.encoder(), &mut mesh, 4, GpuIndexData::U8(&[7])), Err(NC_E_OUT_OF_RANGE));
        assert!(Rc::ptr_eq(&snapshot(&mut gpu, &mesh), &old));
        update_indices(&mut gpu.encoder(), &mut mesh, 4, GpuIndexData::U8(&[2])).unwrap();
        assert!(physical(&mut gpu, &mesh, 3).is_empty());
        if update == GpuBufferUpdate::Dynamic {
            assert_eq!(physical(&mut gpu, &mesh, 0), [0, 1, 2, 2, 1, 3, 2, 3, 2, 2, 3, 4, 2, 4, 5, 5, 4, 6]);
            assert_eq!(physical(&mut gpu, &mesh, 1), [1, 2, 3, 3, 2, 2, 3, 2, 4, 4, 2, 5, 4, 5, 6]);
            assert_eq!(physical(&mut gpu, &mesh, 2), [4, 5, 6]);
            let current = snapshot(&mut gpu, &mesh);
            update_indices(&mut gpu.encoder(), &mut mesh, 4, GpuIndexData::U8(&[2])).unwrap();
            let _third = snapshot(&mut gpu, &mesh);
            assert_eq!(update_indices(&mut gpu.encoder(), &mut mesh, 4, GpuIndexData::U8(&[255])), Err(RENDER_E_BUSY));
            assert_eq!(physical(&mut gpu, &mesh, 0).len(), 18);
            drop(current);
            update_indices(&mut gpu.encoder(), &mut mesh, 4, GpuIndexData::U8(&[255])).unwrap();
            assert_eq!(physical(&mut gpu, &mesh, 0), [0, 1, 2, 2, 1, 3, 4, 5, 6]);
        } else {
            assert_eq!(physical(&mut gpu, &mesh, 0), [0, 0, 0, 0, 0, 0, 0, 0, 2, 2, 0, 0, 2, 0, 0, 0, 0, 0]);
            assert_eq!(physical(&mut gpu, &mesh, 2), [0, 0, 0]);
        }
        assert_eq!(old.bytes.as_slice(), old_bytes);
    }
}

/// Implicit vertex numbers must survive lowering. Bound total expansion
/// across overlapping ranges before any native storage is reserved.
#[test]
fn direct_loops_use_original_numbers_and_sum_overlapping_ranges() {
    let (mut gpu, _owner, r) = setup(true);
    let make = |gpu: &mut Fixture, restart, ranges: &[GpuDrawRange]| {
        create_geometry(
            &mut gpu.encoder(),
            r.as_com_ref(),
            GpuGeometryDesc {
                streams: &[],
                primitive: GpuPrimitiveState {
                    topology: GpuPrimitiveTopology::LineLoop,
                    restart,
                },
                indices: None,
                ranges,
            },
        )
    };
    assert_eq!(make(&mut gpu, true, TRIANGLE).err(), Some(NC_E_INVALID_ARG));
    let baseline = gpu.live_bytes(r.as_com_ref()).unwrap();
    assert_eq!(
        make(&mut gpu, false, &[GpuDrawRange { first: 1, count: 4_194_305 }; 2]).err(),
        Some(NC_E_OUT_OF_RANGE)
    );
    assert_eq!(gpu.live_bytes(r.as_com_ref()).unwrap(), baseline);
    let mut mesh = make(&mut gpu, false, &[GpuDrawRange { first: 17, count: 2 }, GpuDrawRange { first: 0, count: 1 }]).unwrap();
    assert_eq!(physical(&mut gpu, &mesh, 0), [17, 18, 18, 17]);
    assert!(physical(&mut gpu, &mesh, 1).is_empty());
    assert!(matches!(gpu.geometry_info(mesh.as_com_ref()).into_result().unwrap().indices, ComOption::None));
    assert_eq!(
        gpu.update_indices_u32(mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, &[0])),
        ComResult::Err(RENDER_E_STATE)
    );
}
