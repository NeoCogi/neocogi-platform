//! Idle wgpu buffers reserve storage without submitting private copies.
use super::*;
use crate::render::geometry::{create_geometry, GpuGeometryDesc, GpuIndexData, GpuIndexDesc};
use neocogi_com_sdk::{ComOption, NcOutputWriter, NC_E_OUT_OF_MEMORY, NC_E_OUT_OF_RANGE};

fn local(fixture: &mut Fixture) -> &mut crate::gpu::endpoint::NativeDevice {
    fixture.probe.local(fixture.window.device.as_com_mut()).unwrap()
}

#[derive(Default)]
struct Calls {
    sizes: Cell<usize>,
    reads: Cell<usize>,
    fail: Cell<bool>,
    /// Release the preceding owner when its successor is already pending.
    release: Cell<Option<ComBox<IGpuBufferAbi>>>,
}

#[com_object(persist = false, interfaces(IGpuDataSource))]
struct Source {
    calls: Rc<Calls>,
}
impl IGpuDataSource for Source {
    fn byte_count(&self) -> ComResult<u64, NcStatus> {
        self.calls.sizes.set(self.calls.sizes.get() + 1);
        ComResult::Ok(5)
    }
    fn read(&self, mut output: NcOutputWriter<'_, u8>) -> ComResult<(), NcStatus> {
        self.calls.reads.set(self.calls.reads.get() + 1);
        drop(self.calls.release.take());
        if self.calls.fail.get() {
            return ComResult::Err(NC_E_OUT_OF_RANGE);
        }
        output.extend_from_slice(&[1; 5]).into()
    }
}

fn immutable(fixture: &mut Fixture, source: &ComArc<IGpuDataSourceAbi>, len: u64) -> Result<ComBox<IGpuBufferAbi>, NcStatus> {
    fixture
        .window
        .device
        .create_buffer(
            GpuBufferDesc {
                byte_len: len,
                usage: GpuBufferUsage::VERTEX,
                memory: GpuMemory::Device,
            },
            ComOption::Some(source.as_com_ref()),
        )
        .into_result()
}

#[test]
#[ignore = "requires a native wgpu window"]
fn immutable_creation_needs_no_draw_or_maintenance() {
    let _session = native_session();
    let mut fixture = window();
    let calls = Rc::new(Calls::default());
    let source = ComArc::new(Source { calls: calls.clone() });
    let create = |fixture: &mut Fixture| (0..128).map(|_| immutable(fixture, &source, 5).unwrap()).collect::<Vec<_>>();
    #[cfg(feature = "test-support")]
    let live = {
        let (live, submissions) = crate::gpu::testing::count_submissions(|| create(&mut fixture));
        assert_eq!(submissions, 0);
        live
    };
    #[cfg(not(feature = "test-support"))]
    let live = create(&mut fixture);
    assert_eq!((calls.sizes.get(), calls.reads.get()), (256, 128));
    assert_eq!(local(&mut fixture).buffer_registrations(), live.len());
    drop(live);
    assert_eq!(local(&mut fixture).buffer_registrations(), 0);
}

/// Unpublished buffers cannot conceal a final release during a source read.
#[test]
#[ignore = "requires a native wgpu window"]
fn pending_creation_cannot_hide_release_from_the_source_read() {
    let _session = native_session();
    for (fail_read, reject) in [(false, false), (false, true), (true, false)] {
        let mut fixture = window();
        let calls = Rc::new(Calls::default());
        let source = ComArc::new(Source { calls: calls.clone() });
        let first = immutable(&mut fixture, &source, 5).unwrap();
        calls.release.set(Some(first));
        calls.fail.set(fail_read);
        if reject {
            local(&mut fixture).fail_creation_registration(false);
        }
        let next = immutable(&mut fixture, &source, 5);
        let registered = local(&mut fixture).buffer_registrations();
        if fail_read {
            // The old shell and unpublished candidate have both expired.
            assert_eq!(next.err(), Some(NC_E_OUT_OF_RANGE));
            assert_eq!(registered, 0);
        } else if reject {
            assert_eq!(next.err(), Some(NC_E_OUT_OF_MEMORY));
            assert_eq!(registered, 0);
        } else {
            assert_eq!(registered, 1);
            drop(next.unwrap());
            assert_eq!(local(&mut fixture).buffer_registrations(), 0);
        }
        assert_eq!(calls.reads.get(), 2);
        fixture.window.device.maintain().unwrap();
        assert_eq!(local(&mut fixture).buffer_registrations(), 0);
    }
}

fn geometry(fixture: &mut Fixture, topology: GpuPrimitiveTopology, sets: Option<u32>, count: u32) -> Result<ComBox<IGpuGeometryAbi>, NcStatus> {
    create_geometry(
        &mut fixture.window.device.query_mut::<IRenderEncoderAbi>().unwrap(),
        GpuGeometryDesc {
            primitive: GpuPrimitiveState { topology, ..Default::default() },
            streams: &[],
            indices: sets.map(|sets_per_page| GpuIndexDesc {
                data: GpuIndexData::U16(&[0, 1, 2]),
                sets_per_page,
            }),
            ranges: &[GpuDrawRange { first: 0, count }],
        },
    )
}

#[test]
#[ignore = "requires a native wgpu window"]
fn geometry_registration_failure_preserves_following_allocations() {
    use GpuPrimitiveTopology as T;
    let _session = native_session();
    let mut fixture = window();
    local(&mut fixture).fail_creation_registration(true);
    assert_eq!(geometry(&mut fixture, T::Points, Some(0), 3).err(), Some(NC_E_OUT_OF_MEMORY));
    drop(geometry(&mut fixture, T::Points, Some(1), 3).unwrap());
    drop(geometry(&mut fixture, T::Points, None, 3).unwrap());
    drop(geometry(&mut fixture, T::Points, Some(0), 3).unwrap());
    drop(geometry(&mut fixture, T::LineLoop, None, 3).unwrap());
    drop(geometry(&mut fixture, T::LineLoop, None, 0).unwrap());
    drop(geometry(&mut fixture, T::Triangles, None, 3).unwrap());
}

/// The high-level host image path uses the same padded staging ceiling as
/// shader textures even though it has no permanent linear buffer allocation.
#[cfg(feature = "test-support")]
#[test]
#[ignore = "requires a native wgpu window"]
fn ordinary_image_pitch_shares_the_pending_linear_budget() {
    use crate::render::source::Bytes;
    let _session = native_session();
    let size = Size { width: 1, height: 2 };
    for (size, limit, required) in [
        (Size { width: 1, height: 1 }, 255, 256),
        (Size { width: 1, height: 1 }, 256, 256),
        (size, 511, 512),
        (size, 512, 512),
    ] {
        let bytes = Bytes::source(vec![255; 4 * size.height as usize]);
        let mut fixture = window_with_budget(RenderBudget {
            linear_backing_bytes: limit,
            ..Default::default()
        });
        let account = local(&mut fixture).creation_account();
        let gpu = &mut fixture.window.device;
        let (empty, calls) = crate::gpu::testing::count_submissions(|| gpu.create_image(size, ComOption::None));
        drop(empty.unwrap());
        assert_eq!(calls, 0);
        let mut create = || crate::gpu::testing::count_submissions(|| gpu.create_image(size, ComOption::Some(bytes.as_com_ref())));
        let held = account.backing(0, 1).unwrap();
        let (failed, calls) = create();
        assert_eq!((failed.unwrap_err().status, calls), (NC_E_OUT_OF_RANGE, 0));
        drop(held);
        let (attempt, calls) = create();
        if limit == required {
            drop(attempt.unwrap());
            assert_eq!(calls, 1);
        } else {
            assert_eq!((attempt.unwrap_err().status, calls), (NC_E_OUT_OF_RANGE, 0));
        }
    }
}
