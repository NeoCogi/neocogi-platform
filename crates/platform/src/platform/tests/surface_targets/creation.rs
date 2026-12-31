//! Native private initialization proof through the ordinary COM constructor.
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
fn creation_count_pressure_progresses_before_source_access_without_draws() {
    let _session = native_session();
    let mut fixture = window();
    let account = local(&mut fixture).creation_account();
    let calls = Rc::new(Calls::default());
    let source = ComArc::new(Source { calls: calls.clone() });
    local(&mut fixture).creation_probe().hold_until_wait = true;
    let mut live = Vec::new();
    for _ in 0..64 {
        live.push(immutable(&mut fixture, &source, 5).unwrap());
    }
    assert_eq!(local(&mut fixture).creation_probe().waits, 0);
    local(&mut fixture).creation_probe().fail_wait = true;
    assert_eq!(immutable(&mut fixture, &source, 5).err(), Some(RENDER_E_BACKEND));
    assert_eq!((calls.sizes.get(), calls.reads.get()), (128, 64));
    assert_eq!(local(&mut fixture).creation_probe().submissions, 64);
    local(&mut fixture).creation_probe().fail_wait = false;
    for _ in 0..8 {
        live.push(immutable(&mut fixture, &source, 5).unwrap());
    }
    assert_eq!((calls.sizes.get(), calls.reads.get()), (144, 72));
    assert_eq!(local(&mut fixture).creation_probe().submissions, 72);
    assert!(local(&mut fixture).creation_probe().waits >= 2);
    assert_eq!(account.linear_bytes(), 72 * 21);
    drop((live, fixture));
    assert_eq!((account.live_bytes(), account.linear_bytes()), (0, 0));
}

#[test]
#[ignore = "requires a native wgpu window"]
fn creation_byte_pressure_observes_both_limits_and_never_repeats_a_read() {
    let _session = native_session();
    for (live_bytes, linear_backing_bytes) in [(5, 4096), (4096, 21)] {
        let mut fixture = window_with_budget(RenderBudget {
            live_bytes,
            linear_backing_bytes,
            transfer_bytes: 0,
            feedback_bytes: 0,
            ..Default::default()
        });
        let account = local(&mut fixture).creation_account();
        let calls = Rc::new(Calls::default());
        let source = ComArc::new(Source { calls: calls.clone() });
        local(&mut fixture).creation_probe().hold_until_wait = true;
        let owner = immutable(&mut fixture, &source, 5).unwrap();
        assert_eq!(immutable(&mut fixture, &source, 5).err(), Some(NC_E_OUT_OF_RANGE));
        assert_eq!(local(&mut fixture).creation_probe().waits, 0);
        drop(owner);
        assert_eq!(immutable(&mut fixture, &source, 9).err(), Some(NC_E_OUT_OF_RANGE));
        assert_eq!((calls.sizes.get(), calls.reads.get()), (2, 1));
        assert_eq!((account.live_bytes(), account.linear_bytes()), (5, 21));
        for _ in 1..70 {
            drop(immutable(&mut fixture, &source, 5).unwrap());
            assert_eq!(account.linear_bytes(), 21);
        }
        calls.fail.set(true);
        assert_eq!(immutable(&mut fixture, &source, 5).err(), Some(NC_E_OUT_OF_RANGE));
        assert_eq!((calls.sizes.get(), calls.reads.get()), (141, 71));
        assert_eq!(local(&mut fixture).creation_probe().submissions, 70);
        assert_eq!(local(&mut fixture).creation_probe().waits, 70);
        assert_eq!((account.live_bytes(), account.linear_bytes()), (0, 0));
    }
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
        local(&mut fixture).creation_probe().fail_before_submit = reject;
        let next = immutable(&mut fixture, &source, 5);
        let registered = local(&mut fixture).buffer_registrations();
        if fail_read {
            // The old shell and unpublished candidate have both expired.
            assert_eq!(next.err(), Some(NC_E_OUT_OF_RANGE));
            assert_eq!(registered, 0);
        } else if reject {
            assert_eq!(next.err(), Some(RENDER_E_BACKEND));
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

#[test]
#[ignore = "requires a native wgpu window"]
fn creation_rejection_and_uncertain_submission_have_distinct_lifetimes() {
    let _session = native_session();
    let mut fixture = window();
    let account = local(&mut fixture).creation_account();
    let calls = Rc::new(Calls::default());
    let source = ComArc::new(Source { calls: calls.clone() });
    local(&mut fixture).fail_creation_registration(false);
    assert_eq!(immutable(&mut fixture, &source, 5).err(), Some(NC_E_OUT_OF_MEMORY));
    assert_eq!((calls.sizes.get(), calls.reads.get()), (0, 0));
    local(&mut fixture).creation_probe().fail_before_submit = true;
    assert_eq!(immutable(&mut fixture, &source, 5).err(), Some(RENDER_E_BACKEND));
    assert_eq!(local(&mut fixture).creation_probe().submissions, 0);
    assert_eq!(account.linear_bytes(), 21);
    fixture.window.device.maintain().unwrap();
    assert_eq!(account.linear_bytes(), 0);
    local(&mut fixture).creation_probe().fail_before_submit = false;
    local(&mut fixture).creation_probe().fail_after_submit = true;
    assert_eq!(immutable(&mut fixture, &source, 5).err(), Some(RENDER_E_BACKEND));
    assert_eq!(account.linear_bytes(), 21);
    assert!(fixture.window.device.maintain().is_err());
    assert_eq!(immutable(&mut fixture, &source, 5).err(), Some(RENDER_E_BACKEND));
    assert_eq!((calls.sizes.get(), calls.reads.get()), (4, 2));
    assert_eq!(local(&mut fixture).creation_probe().submissions, 1);
    assert_eq!(account.linear_bytes(), 21);
    drop(fixture);
    assert_eq!(account.linear_bytes(), 0);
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
fn creation_submits_only_for_actual_immutable_indices() {
    use GpuPrimitiveTopology as T;
    let _session = native_session();
    let mut fixture = window();
    let triangles = usize::from(local(&mut fixture).first_provoking());
    local(&mut fixture).fail_creation_registration(true);
    assert_eq!(geometry(&mut fixture, T::Points, Some(0), 3).err(), Some(NC_E_OUT_OF_MEMORY));
    drop(geometry(&mut fixture, T::Points, Some(1), 3).unwrap());
    drop(geometry(&mut fixture, T::Points, None, 3).unwrap());
    assert_eq!(local(&mut fixture).creation_probe().submissions, 0);
    drop(geometry(&mut fixture, T::Points, Some(0), 3).unwrap());
    drop(geometry(&mut fixture, T::LineLoop, None, 3).unwrap());
    drop(geometry(&mut fixture, T::LineLoop, None, 0).unwrap());
    drop(geometry(&mut fixture, T::Triangles, None, 3).unwrap());
    assert_eq!(local(&mut fixture).creation_probe().submissions, 3 + triangles);
    drop(fixture);

    // Three u16 indices occupy one aligned eight-byte slot.
    let mut fixture = window_with_budget(RenderBudget {
        linear_backing_bytes: 24,
        ..Default::default()
    });
    local(&mut fixture).creation_probe().hold_until_wait = true;
    for _ in 0..68 {
        drop(geometry(&mut fixture, T::Points, Some(0), 3).unwrap());
    }
    assert_eq!(local(&mut fixture).creation_probe().submissions, 68);
    assert_eq!(local(&mut fixture).creation_probe().waits, 67);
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
