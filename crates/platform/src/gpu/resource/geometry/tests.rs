//! Generated calls prove range validation, authority and storage rollback.
use super::*;
use crate::gpu::testing::{Backend, Core, TestDevice};
use crate::render::geometry::{create_geometry, GpuGeometryDesc, GpuVertexStream, GpuIndexDesc, GpuIndexData};
use neocogi_com_sdk::{ComOption, NcCopyFromBufferOffset};

type Fixture = TestDevice<Backend>;
const TRIANGLE: &[GpuDrawRange] = &[GpuDrawRange { first: 0, count: 3 }];

/// Independent renderer with the standard device limits.
fn setup() -> Fixture {
    Fixture::new(Core::new()).unwrap()
}

/// Take the exact byte snapshot a draw would retain, including the physical busy rule.
fn snapshot(gpu: &mut Fixture, handle: &ComBox<IGpuGeometryAbi>) -> Rc<BufferVersion<Backend>> {
    gpu.resources()
        .get(handle.as_com_ref())
        .unwrap()
        .borrow()
        .capture(0, 1)
        .unwrap()
        .1
        .unwrap()
        .buffer
}
/// Create an initialized page independent of its public allocation.
fn records(gpu: &mut Fixture, usage: GpuBufferUsage, byte_len: u64) -> ComBox<IGpuBufferAbi> {
    crate::gpu::testing::upload(gpu, usage, &vec![0; byte_len as usize]).unwrap()
}

/// Remaining capacity is the minimum across independent sparse streams.
/// A base at the end of either source cannot supply even its first record.
#[test]
fn distinct_streams_use_the_tightest_remaining_record_count() {
    let mut gpu = setup();
    let a = records(&mut gpu, GpuBufferUsage::VERTEX, 1260);
    let b = records(&mut gpu, GpuBufferUsage::VERTEX, 64);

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
                editable: false,
            }),
            ranges: TRIANGLE,
        };
        assert_eq!(create_geometry(&mut gpu.encoder(), desc).err(), error);
        // Isolate base validation from any index or range that needs a record.
        let empty = [GpuDrawRange { first: 0, count: 0 }];
        let vertices = GpuGeometryDesc {
            primitive: Default::default(),
            streams: &streams,
            indices: None,
            ranges: &empty,
        };
        let invalid_base = first == 5 || second == 8;
        assert_eq!(create_geometry(&mut gpu.encoder(), vertices).err(), invalid_base.then_some(NC_E_OUT_OF_RANGE));
    }
}

/// Direct ranges stop at the smallest remaining stream or, for vertex-ID
/// rendering, at the portable signed draw limit. The end is exclusive.
#[test]
fn direct_ranges_accept_the_exact_end_and_reject_one_past_it() {
    let mut gpu = setup();
    let a = records(&mut gpu, GpuBufferUsage::VERTEX, 32);
    let b = records(&mut gpu, GpuBufferUsage::VERTEX, 40);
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
            assert_eq!(create_geometry(&mut gpu.encoder(), desc).err(), error);
        }
    }
}

/// A gap cannot hide an invalid vertex. Later updates validate only the supplied elements.
#[test]
fn sparse_shared_streams_bound_all_indices_and_dynamic_writes_are_atomic() {
    let mut gpu = setup();
    let v = records(&mut gpu, GpuBufferUsage::VERTEX, 32);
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
            editable: true,
        }),
        ranges: &ranges,
    };

    assert!(matches!(create_geometry(&mut gpu.encoder(), desc(&[0, 1, 4, 3])), Err(NC_E_OUT_OF_RANGE)));

    let mut a = create_geometry(&mut gpu.encoder(), desc(&[0, 1, 2, 3])).unwrap();
    let b = create_geometry(&mut gpu.encoder(), desc(&[0, 1, 2, 3])).unwrap();
    drop(v);
    let before = snapshot(&mut gpu, &a);
    assert_eq!(before.key.revision, 0);
    gpu.append_indices_u16(a.as_com_mut(), NcCopyFromBufferOffset::new(0, &[2, 1, 2, 3]))
        .into_result()
        .unwrap();
    let second = snapshot(&mut gpu, &a);
    assert_eq!(second.key.storage, before.key.storage);
    assert_eq!(second.key.revision, 1);
    assert_eq!(second.input().unwrap().as_ref(), &[2, 0, 1, 0, 2, 0, 3, 0]);
    assert_eq!(before.input().unwrap().as_ref(), &[0, 0, 1, 0, 2, 0, 3, 0]);
    assert_eq!(
        gpu.append_indices_u16(a.as_com_mut(), NcCopyFromBufferOffset::new(4, &[])),
        ComResult::Err(NC_E_INVALID_ARG)
    );
    gpu.append_indices_u16(a.as_com_mut(), NcCopyFromBufferOffset::new(0, &[1, 1, 2, 3]))
        .into_result()
        .unwrap();
    let third = snapshot(&mut gpu, &a);
    gpu.append_indices_u16(a.as_com_mut(), NcCopyFromBufferOffset::new(0, &[2, 1, 2, 3])).into_result().unwrap();
    drop(before);
    gpu.append_indices_u16(a.as_com_mut(), NcCopyFromBufferOffset::new(0, &[0, 1, 2, 3]))
        .into_result()
        .unwrap();
    assert_eq!(snapshot(&mut gpu, &a).key.revision, 4);
    drop((second, third));
    for (first, data, status) in [
        (0, &[3u16, 2, 4, 1][..], NC_E_OUT_OF_RANGE),
        (0, &[2, 1, 2, u16::MAX], NC_E_OUT_OF_RANGE),
        (u64::MAX, &[1], NC_E_INVALID_ARG),
        (5, &[], NC_E_INVALID_ARG),
    ] {
        assert_eq!(
            gpu.append_indices_u16(a.as_com_mut(), NcCopyFromBufferOffset::new(first, data)),
            ComResult::Err(status)
        );
    }
    assert_eq!(
        gpu.append_indices_u32(a.as_com_mut(), NcCopyFromBufferOffset::new(0, &[0, 1, 2, 3])),
        ComResult::Err(NC_E_INVALID_ARG)
    );
    assert_eq!(snapshot(&mut gpu, &a).bytes.len(), 8);
    assert_eq!(snapshot(&mut gpu, &a).key.revision, 4);
    assert_eq!(snapshot(&mut gpu, &a).input().unwrap().as_ref(), &[0, 0, 1, 0, 2, 0, 3, 0]);
    gpu.append_indices_u16(a.as_com_mut(), NcCopyFromBufferOffset::new(0, &[0, 3, 0, 3]))
        .into_result()
        .unwrap();
    assert_eq!(snapshot(&mut gpu, &a).input().unwrap().as_ref(), &[0, 0, 3, 0, 0, 0, 3, 0]);
    assert_eq!(snapshot(&mut gpu, &b).input().unwrap().as_ref(), &[0, 0, 1, 0, 2, 0, 3, 0]);
    drop((a, b));
}

/// Full replacements preserve previous draws even across many live versions.
#[test]
fn complete_sets_roll_over_under_pressure_and_preserve_old_ranges() {
    let mut gpu = setup();
    let mut mesh = create_geometry(
        &mut gpu.encoder(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[0, 1, 2]),
                editable: true,
            }),
            ranges: TRIANGLE,
        },
    )
    .unwrap();

    let a = snapshot(&mut gpu, &mesh);
    let append = |gpu: &mut Fixture, mesh: &mut ComBox<IGpuGeometryAbi>, data: &[u16]| {
        gpu.append_indices_u16(mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, data)).into_result()
    };
    assert_eq!(append(&mut gpu, &mut mesh, &[4]), Err(NC_E_INVALID_ARG));
    append(&mut gpu, &mut mesh, &[2, 1, 0]).unwrap();
    let (range, binding) = gpu.resources().get(mesh.as_com_ref()).unwrap().borrow().capture(0, 1).unwrap();
    assert!(matches!(range, DrawRange::Indices { first: 0, count: 3, .. }));
    assert!(!Rc::ptr_eq(&binding.unwrap().buffer, &a));
    let mut retained = vec![a];
    for i in 2..18 {
        retained.push(snapshot(&mut gpu, &mesh));
        append(&mut gpu, &mut mesh, &[i, i + 1, i + 2]).unwrap();
        assert_eq!(physical(&mut gpu, &mesh, 0), [u32::from(i), u32::from(i + 1), u32::from(i + 2)]);
    }
    assert_eq!(&retained[0].input().unwrap().as_ref()[..6], &[0, 0, 1, 0, 2, 0]);
    assert_eq!(&retained[1].input().unwrap().as_ref()[..6], &[2, 0, 1, 0, 0, 0]);
}

/// Both index widths allow updates on their own device.
#[test]
fn construction_limits_and_updates_apply_to_both_widths() {
    let mut gpu = setup();
    let mut foreign = setup();
    for (data, error) in [
        (&[0u32, 1, 1 << 24][..], NC_E_OUT_OF_RANGE),
        (&[0, 1, u32::MAX], NC_E_OUT_OF_RANGE),
        (&[], NC_E_INVALID_ARG),
    ] {
        assert!(
            matches!(create_geometry(&mut gpu.encoder(), GpuGeometryDesc{primitive:Default::default(),streams:&[],indices:Some(GpuIndexDesc{data:GpuIndexData::U32(data),editable: false}),ranges:TRIANGLE}),Err(e) if e==error)
        );
    }
    for ranges in [&[][..], &[GpuDrawRange { first: u32::MAX, count: 1 }], &[GpuDrawRange { first: 1, count: 3 }]] {
        assert!(
            create_geometry(
                &mut gpu.encoder(),
                GpuGeometryDesc {
                    primitive: Default::default(),
                    streams: &[],
                    indices: Some(GpuIndexDesc {
                        data: GpuIndexData::U16(&[0, 1, 2]),
                        editable: true
                    }),
                    ranges
                }
            )
            .is_err()
        );
    }

    let mut mesh = create_geometry(
        &mut gpu.encoder(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[0, 1, 2]),
                editable: true,
            }),
            ranges: TRIANGLE,
        },
    )
    .unwrap();
    let mut wide = create_geometry(
        &mut gpu.encoder(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U32(&[0, 1, 2]),
                editable: true,
            }),
            ranges: TRIANGLE,
        },
    )
    .unwrap();
    assert_eq!(
        gpu.append_indices_u16(mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, &[1, 2, 3])),
        ComResult::Ok(())
    );
    assert_eq!(
        gpu.append_indices_u32(wide.as_com_mut(), NcCopyFromBufferOffset::new(0, &[1, 2, 3])),
        ComResult::Ok(())
    );
    let empty = || NcCopyFromBufferOffset::new(0, &[] as &[u16]);
    assert_eq!(gpu.append_indices_u16(mesh.as_com_mut(), empty()), ComResult::Err(NC_E_INVALID_ARG));
    assert_eq!(foreign.append_indices_u16(mesh.as_com_mut(), empty()), ComResult::Err(RENDER_E_OWNER));
}

/// An invalid initial offset is checked inside the encoder. The stale
/// recording must be released even though storage will never be selected.
#[test]
fn invalid_creation_offsets_still_discard_an_abandoned_frame() {
    use ComOption::None as Empty;
    let mut gpu = setup();
    let r = gpu.framebuffer().unwrap();

    let rect = Rect { x: 0, y: 0, width: 4, height: 4 };
    for (wide, range_offset, index_offset) in [(false, 1, 0), (true, 1, 0), (false, 0, 1), (true, 0, 1)] {
        let mut frame = gpu.begin_frame().into_result().unwrap();
        let mut view = gpu
            .begin_view(frame.as_com_mut(), r.as_com_ref(), RenderViewRoot { local: rect, target: rect })
            .into_result()
            .unwrap();
        gpu.clear_color(view.as_com_mut(), 0).into_result().unwrap();
        drop(frame);

        let ranges = NcCopyFromBufferOffset::new(range_offset, TRIANGLE);
        let update = false;
        let result = if wide {
            let indices = NcCopyFromBufferOffset::new(index_offset, &[0, 1, 2]);
            gpu.create_indexed_geometry_u32(
                Default::default(),
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                [GpuVertexStreamInfo::EMPTY; MAX_VERTEX_STREAMS],
                ranges,
                update,
                indices,
            )
        } else {
            let indices = NcCopyFromBufferOffset::new(index_offset, &[0, 1, 2]);
            gpu.create_indexed_geometry_u16(
                Default::default(),
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                [GpuVertexStreamInfo::EMPTY; MAX_VERTEX_STREAMS],
                ranges,
                update,
                indices,
            )
        };
        assert!(matches!(result, ComResult::Err(NC_E_INVALID_ARG)));
    }
}

/// Call the raw generated methods to cover checks which a Rust helper normally supplies.
#[test]
fn constructor_checks_offsets_roles_authority_and_failed_registration() {
    use ComOption::{None as Empty, Some as Stream};
    let mut gpu = setup();
    let v = records(&mut gpu, GpuBufferUsage::VERTEX, 12);
    let u = records(&mut gpu, GpuBufferUsage::UNIFORM, 12);

    let mut attempt = |buffer, offset: u64, ranges, indices, update| {
        let mut streams = [GpuVertexStreamInfo::EMPTY; MAX_VERTEX_STREAMS];
        streams[0] = GpuVertexStreamInfo { offset: 0, stride: 4, element_count: 3 };
        streams[1].offset = offset;
        gpu.create_indexed_geometry_u16(
            Default::default(),
            Stream(buffer),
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
    let update = false;
    let mut other = setup();
    let foreign = records(&mut other, GpuBufferUsage::VERTEX, 12);
    assert_eq!(attempt(foreign.as_com_ref(), 0, 0, 0, update), Some(RENDER_E_OWNER));
    assert_eq!(attempt(u.as_com_ref(), 0, 0, 0, update), Some(RENDER_E_PERMISSION));
    for (first, range_offset, data_offset, mode) in [(0, 1, 0, update), (0, 0, 1, update), (1, 0, 0, update)] {
        assert_eq!(attempt(v.as_com_ref(), first, range_offset, data_offset, mode), Some(NC_E_INVALID_ARG));
    }
    let streams = [None; MAX_VERTEX_STREAMS + 1];
    assert!(matches!(
        create_geometry(
            &mut gpu.encoder(),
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
            GpuGeometryDesc {
                primitive: Default::default(),
                streams: &[stream],
                indices: Some(GpuIndexDesc {
                    data: GpuIndexData::U32(&[0, 1, 2]),
                    editable: true
                }),
                ranges: TRIANGLE
            }
        ),
        Err(NC_E_OUT_OF_MEMORY)
    ));
}

/// A single application can own more than 1024 independent indexed meshes.
#[test]
fn simultaneous_geometries_are_limited_by_actual_allocations() {
    let mut device = Fixture::new(Core::new()).unwrap();
    let desc = || GpuGeometryDesc {
        primitive: Default::default(),
        streams: &[],
        indices: Some(GpuIndexDesc {
            data: GpuIndexData::U16(&[0, 1, 2]),
            editable: true,
        }),
        ranges: TRIANGLE,
    };

    let meshes: Vec<_> = (0..1025).map(|_| create_geometry(&mut device.encoder(), desc()).unwrap()).collect();
    assert_eq!(device.resources().occupied::<IGpuGeometryAbi>(), meshes.len());
    drop(meshes);
    assert_eq!(device.resources().occupied::<IGpuGeometryAbi>(), 0);
}

/// CPU-only handles can be retained by a misbehaving client. None should
/// retain a native core or become usable on the next device.
#[test]
fn empty_owners_cannot_retain_or_migrate_a_core() {
    let mut first = setup();
    let core = Rc::downgrade(&first.core());
    let geometry = create_geometry(
        &mut first.encoder(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: None,
            ranges: TRIANGLE,
        },
    )
    .unwrap();
    let batch = first.create_batch().into_result().unwrap();
    let attachment = first
        .targets()
        .create_attachment(GpuAttachmentDesc::color(Size { width: 4, height: 4 }))
        .into_result()
        .unwrap();
    let mut next = setup();
    for (device, expected) in [(&mut first, None), (&mut next, Some(RENDER_E_OWNER))] {
        let resources = device.resources();
        assert_eq!(resources.get(geometry.as_com_ref()).err(), expected);
        assert_eq!(resources.get(batch.as_com_ref()).err(), expected);
        assert_eq!(resources.get(attachment.as_com_ref()).err(), expected);
    }
    drop(first);
    assert!(core.upgrade().is_none());
    let resources = next.resources();
    assert_eq!(resources.get(geometry.as_com_ref()).err(), Some(RENDER_E_OWNER));
    assert_eq!(resources.get(batch.as_com_ref()).err(), Some(RENDER_E_OWNER));
    assert_eq!(resources.get(attachment.as_com_ref()).err(), Some(RENDER_E_OWNER));
}

/// A foreign geometry marker has no local backing storage.
#[test]
fn geometry_rejects_foreign_implementations() {
    #[com_object(persist = false, interfaces(IGpuGeometry), ownership = exclusive)]
    struct ForeignGeometry;
    impl IGpuGeometry for ForeignGeometry {}
    let mut device = setup();
    let mut fake: ComBox<IGpuGeometryAbi> = ComBox::new(ForeignGeometry);
    assert_eq!(
        device.append_indices_u16(fake.as_com_mut(), NcCopyFromBufferOffset::new(0, &[])),
        ComResult::Err(RENDER_E_OWNER)
    );
    let mut direct = create_geometry(
        &mut device.encoder(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: None,
            ranges: TRIANGLE,
        },
    )
    .unwrap();
    assert_eq!(
        device.append_indices_u32(direct.as_com_mut(), NcCopyFromBufferOffset::new(0, &[])),
        ComResult::Err(RENDER_E_STATE)
    );
}

/// Both construction and mutation use the source width even when a backend
/// requires wider elements. Metadata never exposes the upload slot.
#[test]
fn byte_indices_and_sparse_metadata_use_source_units() {
    use crate::render::geometry::append_indices;
    let mut gpu = setup();
    let v = records(&mut gpu, GpuBufferUsage::VERTEX, 1028);
    let mut streams = [None; MAX_VERTEX_STREAMS];
    streams[7] = Some(GpuVertexStream {
        buffer: v.as_com_ref(),
        offset: 4,
        stride: 4,
        element_count: 256,
    });
    let mut mesh = create_geometry(
        &mut gpu.encoder(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &streams,
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U8(&[255, 1, 2, 3]),
                editable: true,
            }),
            ranges: &[GpuDrawRange { first: 1, count: 3 }, GpuDrawRange { first: 0, count: 2 }],
        },
    )
    .unwrap();
    drop(v);
    let meta = gpu.geometry_info(mesh.as_com_ref()).into_result().unwrap();
    assert_eq!(meta.stream_mask, 1 << 7);
    assert_eq!(meta.primitive.topology, GpuPrimitiveTopology::Triangles);
    assert!(!meta.primitive.restart);
    assert_eq!(meta.range_count, 2);
    assert!(matches!(meta.vertex_capacity, ComOption::Some(256)));
    let ComOption::Some(info) = meta.indices else { panic!() };
    assert_eq!(info.format, GpuIndexFormat::U8);
    assert!(info.editable);
    assert_eq!(info.element_count, 4);
    let span = gpu.geometry_stream(mesh.as_com_ref(), 7).into_result().unwrap();
    assert_eq!((span.offset, span.stride, span.element_count), (4, 4, 256));
    assert_eq!(gpu.geometry_stream(mesh.as_com_ref(), 6).into_result().err(), Some(NC_E_INVALID_ARG));
    assert_eq!(gpu.geometry_stream(mesh.as_com_ref(), 8).into_result().err(), Some(NC_E_OUT_OF_RANGE));
    let range = gpu.geometry_range(mesh.as_com_ref(), 1).into_result().unwrap();
    assert_eq!((range.first, range.count), (0, 2));
    assert_eq!(gpu.geometry_range(mesh.as_com_ref(), 2).into_result().err(), Some(NC_E_OUT_OF_RANGE));
    let previous = snapshot(&mut gpu, &mesh);
    assert_eq!(append_indices(&mut gpu.encoder(), &mut mesh, GpuIndexData::U16(&[7])), Err(NC_E_INVALID_ARG));
    assert_eq!(append_indices(&mut gpu.encoder(), &mut mesh, GpuIndexData::U8(&[7])), Err(NC_E_INVALID_ARG));
    assert_eq!(append_indices(&mut gpu.encoder(), &mut mesh, GpuIndexData::U8(&[])), Err(NC_E_INVALID_ARG));
    assert!(Rc::ptr_eq(&previous, &snapshot(&mut gpu, &mesh)));
    append_indices(&mut gpu.encoder(), &mut mesh, GpuIndexData::U8(&[255, 1, 255, 3])).unwrap();
    assert_eq!(snapshot(&mut gpu, &mesh).input().unwrap().as_ref(), &[255, 0, 1, 0, 255, 0, 3, 0]);
    assert_eq!(previous.input().unwrap().as_ref(), &[255, 0, 1, 0, 2, 0, 3, 0]);
    let mut foreign = setup();
    assert_eq!(foreign.geometry_info(mesh.as_com_ref()).into_result().err(), Some(RENDER_E_OWNER));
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
    let (range, binding) = gpu.resources().get(mesh.as_com_ref()).unwrap().borrow().capture(ordinal, 1).unwrap();
    let DrawRange::Indices { first, count, .. } = range else {
        panic!("expected indexed list")
    };
    let binding = binding.unwrap();
    let width = binding.format.width();
    binding.buffer.with_prefix(|prefix| {
        prefix
            .chunks_exact(width)
            .skip(first as usize)
            .take(count as usize)
            .map(|chunk| {
                let mut buf = [0; 4];
                buf[..width].copy_from_slice(chunk);
                u32::from_le_bytes(buf)
            })
            .collect()
    })
}

/// The ordinal selects a range. Its first element is independent of the
/// physical width, and assembly can assign a different physical first.
#[test]
fn index_ranges_select_elements_in_the_whole_allocation() {
    let mut gpu = setup();
    let ranges = [GpuDrawRange { first: 3, count: 2 }];
    for (data, width) in [
        (GpuIndexData::U8(&[0, 0, 0, 7, 8]), 2),
        (GpuIndexData::U16(&[0, 0, 0, 7, 8]), if cfg!(target_arch = "wasm32") { 4 } else { 2 }),
        (GpuIndexData::U32(&[0, 0, 0, 7, 8]), 4),
    ] {
        let mesh = create_geometry(
            &mut gpu.encoder(),
            GpuGeometryDesc {
                streams: &[],
                primitive: GpuPrimitiveState {
                    topology: GpuPrimitiveTopology::Points,
                    restart: false,
                },
                indices: Some(GpuIndexDesc { data, editable: false }),
                ranges: &ranges,
            },
        )
        .unwrap();
        let (range, index) = gpu.resources().get(mesh.as_com_ref()).unwrap().borrow().capture(0, 1).unwrap();
        let DrawRange::Indices { first, count, .. } = range else {
            panic!("indexed points")
        };
        let index = index.unwrap();
        assert_eq!((first, count), (3, 2));
        assert_eq!(first as usize * index.format.width(), 3 * width);
        assert_eq!(index.buffer.bytes.len(), (5 * width).next_multiple_of(4));
        assert_eq!(physical(&mut gpu, &mesh, 0), [7, 8]);
    }

    // Two line strips expand into successive line lists. The second authored
    // range starts at zero but its physical indices follow four earlier ones.
    let ranges = [GpuDrawRange { first: 3, count: 3 }, GpuDrawRange { first: 0, count: 3 }];
    let mesh = create_geometry(
        &mut gpu.encoder(),
        GpuGeometryDesc {
            streams: &[],
            primitive: GpuPrimitiveState {
                topology: GpuPrimitiveTopology::LineStrip,
                restart: false,
            },
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U8(&[0, 1, 2, 3, 4, 5]),
                editable: false,
            }),
            ranges: &ranges,
        },
    )
    .unwrap();
    for (ordinal, expected) in [(0, 0), (1, 4)] {
        let (range, _) = gpu.resources().get(mesh.as_com_ref()).unwrap().borrow().capture(ordinal, 1).unwrap();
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
    let mut gpu = setup();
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
                    GpuGeometryDesc {
                        streams: &[],
                        primitive: GpuPrimitiveState { topology, restart },
                        indices: Some(GpuIndexDesc { data, editable: false }),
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
    use crate::render::geometry::append_indices;
    let mut gpu = setup();
    let v = records(&mut gpu, GpuBufferUsage::VERTEX, 28);
    let ranges = [
        GpuDrawRange { first: 0, count: 8 },
        GpuDrawRange { first: 1, count: 7 },
        GpuDrawRange { first: 5, count: 3 },
        GpuDrawRange { first: 3, count: 2 },
    ];
    {
        let mut mesh = create_geometry(
            &mut gpu.encoder(),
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
                    editable: true,
                }),
                ranges: &ranges,
            },
        )
        .unwrap();
        assert_eq!(physical(&mut gpu, &mesh, 0), [0, 1, 2, 2, 1, 3, 4, 5, 6]);
        assert_eq!(physical(&mut gpu, &mesh, 1), [1, 2, 3, 4, 5, 6]);
        let old = snapshot(&mut gpu, &mesh);
        let old_bytes = old.input().unwrap().as_ref().to_vec();
        assert_eq!(
            append_indices(&mut gpu.encoder(), &mut mesh, GpuIndexData::U8(&[0, 1, 2, 3, 7, 4, 5, 6])),
            Err(NC_E_OUT_OF_RANGE)
        );
        assert!(Rc::ptr_eq(&snapshot(&mut gpu, &mesh), &old));
        append_indices(&mut gpu.encoder(), &mut mesh, GpuIndexData::U8(&[0, 1, 2, 3, 2, 4, 5, 6])).unwrap();
        assert!(physical(&mut gpu, &mesh, 3).is_empty());
        assert_eq!(physical(&mut gpu, &mesh, 0), [0, 1, 2, 2, 1, 3, 2, 3, 2, 2, 3, 4, 2, 4, 5, 5, 4, 6]);
        assert_eq!(physical(&mut gpu, &mesh, 1), [1, 2, 3, 3, 2, 2, 3, 2, 4, 4, 2, 5, 4, 5, 6]);
        assert_eq!(physical(&mut gpu, &mesh, 2), [4, 5, 6]);
        let current = snapshot(&mut gpu, &mesh);
        append_indices(&mut gpu.encoder(), &mut mesh, GpuIndexData::U8(&[0, 1, 2, 3, 2, 4, 5, 6])).unwrap();
        let _third = snapshot(&mut gpu, &mesh);
        assert_eq!(physical(&mut gpu, &mesh, 0).len(), 18);
        append_indices(&mut gpu.encoder(), &mut mesh, GpuIndexData::U8(&[0, 1, 2, 3, 255, 4, 5, 6])).unwrap();
        assert_eq!(physical(&mut gpu, &mesh, 0), [0, 1, 2, 2, 1, 3, 4, 5, 6]);
        drop(current);
        assert_eq!(old.input().unwrap().as_ref(), old_bytes);
    }
}

/// Implicit vertex numbers must survive lowering. Bound total expansion
/// across overlapping ranges before any native storage is reserved.
#[test]
fn direct_loops_use_original_numbers_and_sum_overlapping_ranges() {
    let mut gpu = setup();
    let make = |gpu: &mut Fixture, restart, ranges: &[GpuDrawRange]| {
        create_geometry(
            &mut gpu.encoder(),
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

    assert_eq!(
        make(&mut gpu, false, &[GpuDrawRange { first: 1, count: 16_777_215 }; 17]).err(),
        Some(NC_E_OUT_OF_RANGE)
    );

    let mut mesh = make(&mut gpu, false, &[GpuDrawRange { first: 17, count: 2 }, GpuDrawRange { first: 0, count: 1 }]).unwrap();
    assert_eq!(physical(&mut gpu, &mesh, 0), [17, 18, 18, 17]);
    assert!(physical(&mut gpu, &mesh, 1).is_empty());
    assert!(matches!(gpu.geometry_info(mesh.as_com_ref()).into_result().unwrap().indices, ComOption::None));
    assert_eq!(
        gpu.append_indices_u32(mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, &[0])),
        ComResult::Err(RENDER_E_STATE)
    );
}

/// An unrecorded index snapshot is independent of geometry lifetime.
#[test]
fn index_snapshot_survives_mesh_release() {
    let mut gpu = setup();
    let mesh = create_geometry(
        &mut gpu.encoder(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[0, 1, 2]),
                editable: true,
            }),
            ranges: TRIANGLE,
        },
    )
    .unwrap();
    let version = snapshot(&mut gpu, &mesh);
    drop(mesh);
    assert_eq!(version.input().unwrap().as_ref(), &[0, 0, 1, 0, 2, 0, 0, 0]);
}
