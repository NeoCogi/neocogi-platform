//! Stream validation owns no public handles and cannot leak snapshots.
use super::*;
use crate::gpu::testing::{Backend, TestDevice};
use neocogi_com_sdk::NC_E_OUT_OF_RANGE;

use std::cell::Cell;
type Fixture = TestDevice<Backend>;

fn fixture() -> Fixture {
    Fixture::new(crate::gpu::testing::Core::new()).unwrap()
}
#[com_object(persist = false, interfaces(IRenderStream))]
/// A stream can release the first surface while lending the final block.
struct Stream {
    /// Exclusive owners stay alive only until this source is released.
    blocks: Vec<ComBox<IRenderViewBlockAbi>>,
    /// Independent invocation trace detects callbacks before count validation.
    calls: Rc<Cell<u32>>,
    /// The last callback consumes this surface owner exactly once.
    release: Cell<Option<ComArc<IRenderSurfaceAbi>>>,
}
impl IRenderStream for Stream {
    fn view(&self, invocation: u64, index: u32) -> ComResult<ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        ComResult::from_fn(|| {
            assert_eq!(invocation, 1);
            self.calls.set(self.calls.get() + 1);
            if index as usize + 1 == self.blocks.len() {
                drop(self.release.take());
            }
            self.blocks.get(index as usize).map(ComBox::as_com_ref).ok_or(NC_E_INVALID_ARG)
        })
    }
}
#[com_object(persist = false, interfaces(IRenderViewBlock), ownership=exclusive)]
/// Matching public interface metadata cannot manufacture canonical renderer provenance.
struct Forged;
impl IRenderViewBlock for Forged {}

/// Capture a real bounded contribution through generated recording calls.
fn block(device: &mut Fixture, resources: &ComArc<IRenderSurfaceAbi>, target: Rect) -> ComBox<IRenderViewBlockAbi> {
    let mut frame = device.begin_frame().into_result().unwrap();
    let local = Rect {
        x: 0,
        y: 0,
        width: target.width,
        height: target.height,
    };
    let mut view = device
        .begin_view(frame.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local, target })
        .into_result()
        .unwrap();
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let block = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    block
}
/// Publish owned blocks with independently observed foreign callback counts.
fn source(blocks: Vec<ComBox<IRenderViewBlockAbi>>, release: Option<ComArc<IRenderSurfaceAbi>>) -> (ComArc<IRenderStreamAbi>, Rc<Cell<u32>>) {
    let calls = Rc::new(Cell::new(0));
    let stream = ComArc::new(Stream {
        blocks,
        calls: calls.clone(),
        release: Cell::new(release),
    });
    (stream, calls)
}
/// A ten-pixel output admits an empty clear frame as well as contained contributions.
fn info(block_count: u32) -> RenderInfo {
    RenderInfo {
        size: Size { width: 10, height: 10 },
        clear: 0xff000000,
        invocation: 1,
        block_count,
    }
}
const ROOT: Rect = Rect { x: 0, y: 0, width: 10, height: 10 };

/// Ordered owners survive public release. Dropping an unissued frame or
/// rejecting a later occurrence returns its entire outstanding reservation.
#[test]
fn direct_replay_preserves_three_owners_and_exact_image_identity() {
    use crate::gpu::direct::Replay;
    let mut device = fixture();
    let core = device.core();
    let size = info(0).size;
    let make = |device: &mut Fixture| device.create_surface(RenderSurfaceDesc::Image(size)).into_result().unwrap();
    let a = make(&mut device);
    let b = make(&mut device);
    let mut replay = Replay::default();
    let mut held = Vec::new();
    for _ in 0..3 {
        let owner = block(&mut device, &a, ROOT);
        let snapshot = device.block_snapshot(owner.as_com_ref()).unwrap();
        replay.push(&core, size, Some(snapshot.target()), &snapshot).unwrap();
        held.push(Rc::downgrade(&snapshot));
    }
    let snapshot = held[1].upgrade().unwrap();
    replay.push(&core, size, Some(snapshot.target()), &snapshot).unwrap();
    let lowered = replay.lower(|block, _| Ok(std::ptr::from_ref(block))).unwrap();
    let expected = [0, 1, 2, 1].map(|i| held[i].as_ptr());
    assert_eq!(lowered.items, expected);
    drop(lowered);
    drop(snapshot);
    let _ = device.recording_usage().unwrap();
    assert!(held.iter().all(|owner| owner.strong_count() > 0));
    let owner = block(&mut device, &b, ROOT);
    let other = device.block_snapshot(owner.as_com_ref()).unwrap();
    let target = held[0].upgrade().unwrap().target().clone();
    let first = replay.push(&core, size, Some(&target), &other).unwrap_err();
    assert_eq!(first.status(), RENDER_E_OWNER);
    assert_eq!(replay.push(&core, size, Some(other.target()), &other), Err(first.clone()));
    assert_eq!(replay.lower::<()>(|_, _| unreachable!()).err(), Some(first));
    assert!(held.iter().all(|owner| owner.upgrade().is_none()));
    assert_eq!(Replay::default().push(&core, size, None, &other).unwrap_err().status(), RENDER_E_OWNER);
    assert_eq!(
        Replay::default()
            .push(&fixture().core(), size, Some(other.target()), &other)
            .unwrap_err()
            .status(),
        RENDER_E_OWNER
    );
    let small = Size { width: 9, ..size };
    assert_eq!(
        Replay::default().push(&core, small, Some(other.target()), &other).unwrap_err().status(),
        NC_E_INVALID_ARG
    );
    let mut abandoned = Replay::default();
    abandoned.push(&core, size, Some(other.target()), &other).unwrap();
    drop((other, owner, abandoned));
    assert_eq!(device.recording_usage().unwrap(), (0, 0));
}

/// A sealed command handle is usable for replay until the device goes away.
/// A retained public block cannot retain its private snapshot or native context.
#[test]
fn retained_block_is_inert_after_device_teardown() {
    let mut device = fixture();
    let core = Rc::downgrade(&device.core());
    let resources = device.framebuffer().unwrap();
    let owner = block(&mut device, &resources, ROOT);
    let snapshot = Rc::downgrade(&device.resources().block_snapshot(owner.as_com_ref()).unwrap());
    assert!(snapshot.upgrade().is_some());
    drop(device);
    assert!(snapshot.upgrade().is_none());
    assert!(core.upgrade().is_none());
    assert_eq!(fixture().resources().block_snapshot(owner.as_com_ref()).err(), Some(RENDER_E_OWNER));
}

/// A recording-only client must be able to reuse exactly one contribution's bytes.
#[test]
fn recording_reclaims_dead_blocks_at_exact_quota_without_maintenance() {
    let mut device = fixture();
    let r = device.framebuffer().unwrap();
    let first = block(&mut device, &r, ROOT);
    let exact = device.recording_usage().unwrap().0;
    assert!(exact > 0);
    drop(first);
    let mut device = Fixture::with_budget(
        crate::gpu::testing::Core::new(),
        RenderBudget {
            pending_bytes: exact,
            ..Default::default()
        },
    )
    .unwrap();
    let r = device.framebuffer().unwrap();
    for _ in 0..64 {
        drop(block(&mut device, &r, ROOT));
    }
    assert_eq!(device.recording_usage().unwrap(), (0, 0));
}

/// Two recorder bases exactly fill the budget. Dropping one after the
/// second view starts must free room for the next clear without maintenance.
#[test]
fn releasing_a_block_mid_view_refunds_command_bytes() {
    let mut device = fixture();
    let r = device.framebuffer().unwrap();
    let sample = block(&mut device, &r, ROOT);
    let base = device.recording_usage().unwrap().0;
    drop(sample);
    let mut device = Fixture::with_budget(
        crate::gpu::testing::Core::new(),
        RenderBudget {
            pending_bytes: base * 2,
            ..Default::default()
        },
    )
    .unwrap();
    let r = device.framebuffer().unwrap();
    let first = block(&mut device, &r, ROOT);
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device
        .begin_view(frame.as_com_mut(), r.as_com_ref(), RenderViewRoot { local: ROOT, target: ROOT })
        .into_result()
        .unwrap();
    drop(first);
    device.clear_color(view.as_com_mut(), 0xff112233).into_result().unwrap();
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let sealed = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    drop((view, sealed));
    assert_eq!(device.recording_usage().unwrap(), (0, 0));
}

/// Empty, malformed and oversized frames are checked before any stream entry.
#[test]
fn envelope_limits_precede_stream_callbacks() {
    let mut device = fixture();
    let (stream, calls) = source(vec![], None);
    for bad in [
        RenderInfo { invocation: 0, ..info(0) },
        RenderInfo {
            size: Size { width: 0, height: 10 },
            ..info(0)
        },
        info(MAX_RENDER_BLOCKS + 1),
    ] {
        assert_eq!(device.render_window(bad, stream.as_com_ref()).unwrap_err().status, NC_E_INVALID_ARG);
    }
    assert_eq!(calls.get(), 0);
    let account = device.account().unwrap();
    let mut batch = Submission::new(&account, None, 0).unwrap();
    batch.read(info(0), stream.as_com_ref(), device.resources()).unwrap();
    assert!(
        batch
            .validate(&device.core(), SubmissionTarget::Framebuffer, &device.account().unwrap())
            .unwrap()
            .blocks
            .items
            .is_empty()
    );
}

/// A caller can observe the same old size again after a transient resize.
/// Both entry points must classify the rejection at submission and retire once.
#[test]
fn stale_window_retires_once_before_reading_the_stream() {
    let mut device = fixture();
    let (stream, calls) = source(vec![], None);
    let actual = device.synchronize_size().into_result().unwrap();
    let stale = info(1);
    assert_ne!(actual, stale.size);
    let before = device.retirements();
    let error = device.render_window(stale, stream.as_com_ref()).unwrap_err();
    assert_eq!(error.status, RENDER_E_WINDOW_RETRY);
    assert_eq!(device.retirements(), before + 1);

    let pass = GpuPassInfo::window(stale.size, 1, 1, [0.; 4]);
    let rejected = device.submit_window_result(pass, stream.as_com_ref(), Some(ROOT).into()).into_result().unwrap();
    assert_eq!(rejected.status().into_result().unwrap(), RENDER_E_WINDOW_RETRY.code());
    assert_eq!(device.retirements(), before + 2);
    assert_eq!(device.completion().poll(rejected.as_com_ref()).into_result(), Err(RENDER_E_OWNER));

    // Malformed capture bounds take precedence even when the drawable differs.
    let bad = Rect { x: -1, ..ROOT };
    let invalid = device.submit_window_result(pass, stream.as_com_ref(), Some(bad).into()).into_result().unwrap();
    assert_eq!(invalid.status().into_result().unwrap(), NC_E_INVALID_ARG.code());
    assert_eq!(device.retirements(), before + 2);
    assert_eq!(calls.get(), 0);

    // A matching extent exposes the missing block. It remains a caller error.
    let error = device.render_window(RenderInfo { size: actual, ..stale }, stream.as_com_ref()).unwrap_err();
    assert_eq!(error.status, NC_E_INVALID_ARG);
    assert_eq!(calls.get(), 1);
    assert_eq!(rejected.status().into_result().unwrap(), RENDER_E_WINDOW_RETRY.code());
}

/// A positive request can become suspended. A malformed request cannot be retried.
#[test]
fn window_suspension_differs_from_invalid_dimensions() {
    let live = info(0).size;
    for size in [Size { width: 0, ..live }, Size { height: 0, ..live }] {
        assert_eq!(check_window_extent(live, size, "suspended").unwrap_err().status, RENDER_E_WINDOW_RETRY);
        assert_eq!(check_window_extent(size, live, "invalid").unwrap_err().status, NC_E_INVALID_ARG);
    }
    assert_eq!(
        check_window_extent(live, Size { width: -1, ..live }, "invalid").unwrap_err().status,
        NC_E_INVALID_ARG
    );
    check_window_extent(live, live, "match").unwrap();
}

/// Returning an error must release every snapshot even in aborting builds.
#[test]
fn ordered_snapshots_clear_after_a_driver_error() {
    check_snapshot_cleanup(false);
}

/// Only unwinding runs destructors between a panic and its catcher.
#[cfg(panic = "unwind")]
#[test]
fn ordered_snapshots_clear_after_a_driver_unwind() {
    check_snapshot_cleanup(true);
}

/// A source can die during native execution. Its command quota then belongs
/// to the scratch list until the call returns or unwinds.
fn check_snapshot_cleanup(unwind: bool) {
    let mut device = fixture();
    let owner = device.framebuffer().unwrap();
    let r = owner.clone();
    let other = Rect { width: 4, ..ROOT };
    let (stream, calls) = source(vec![block(&mut device, &r, ROOT), block(&mut device, &r, other)], None);
    let storage = Inspection::default();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let account = device.account().unwrap();
        let mut submission = Submission::new(&account, Some(&storage), 2).unwrap();
        submission.read(info(2), stream.as_com_ref(), device.resources()).unwrap();
        let batch = submission
            .validate(&device.core(), SubmissionTarget::Framebuffer, &device.account().unwrap())
            .unwrap();
        drop(stream);
        assert_eq!(batch.blocks.items.iter().map(|b| b.root().target).collect::<Vec<_>>(), [ROOT, other]);
        assert!(device.recording_usage().unwrap().0 > 0);
        if unwind {
            panic!("injected driver failure");
        }
        Err::<(), _>(RENDER_E_BACKEND)
    }));
    if unwind {
        assert_eq!(result.unwrap_err().downcast_ref::<&str>(), Some(&"injected driver failure"));
    } else {
        assert_eq!(result.unwrap(), Err(RENDER_E_BACKEND));
    }
    assert_eq!(calls.get(), 2);
    let storage = device.account().unwrap().take_inspection(&storage);
    assert!(storage.is_empty() && storage.capacity() >= 2);
    assert_eq!(device.recording_usage().unwrap(), (0, 0));
}

/// A malformed second item may never retain the valid prefix.
#[test]
fn short_forged_foreign_and_outside_blocks_clear_the_prefix() {
    let mut device = fixture();
    let mut other = fixture();
    let owner = device.framebuffer().unwrap();
    let foreign = other.framebuffer().unwrap();
    let r = owner.clone();
    let f = foreign.clone();
    for case in 0..4 {
        // Construct one candidate at a time so a later test case cannot
        // hold pending command quota while this case is being checked.
        let (bad, expected) = match case {
            0 => (None, NC_E_INVALID_ARG),
            1 => (Some(ComBox::new(Forged)), RENDER_E_OWNER),
            2 => (Some(block(&mut other, &f, ROOT)), RENDER_E_OWNER),
            _ => (Some(block(&mut device, &r, Rect { x: 1, ..ROOT })), NC_E_INVALID_ARG),
        };
        let mut blocks = vec![block(&mut device, &r, ROOT)];
        blocks.extend(bad);
        let (stream, calls) = source(blocks, None);
        assert_eq!(
            Submission::new(&device.account().unwrap(), None, 2)
                .unwrap()
                .read(info(2), stream.as_com_ref(), device.resources())
                .unwrap_err()
                .status,
            expected
        );
        assert_eq!(calls.get(), 2);
        drop(stream);
        assert_eq!(device.recording_usage().unwrap(), (0, 0));
    }
}

/// Releasing a surface from a later callback cannot change the target check.
#[test]
fn wrong_target_is_rejected_in_either_order_independent_of_surface_lifetime() {
    for reverse in [true, false] {
        for release in [false, true] {
            let mut device = fixture();
            let image = device.create_surface(RenderSurfaceDesc::Image(info(1).size)).into_result().unwrap();
            let wrong = image.clone();
            let owner = device.framebuffer().unwrap();
            let r = owner.clone();
            let account = device.account().unwrap();
            let mut blocks = vec![block(&mut device, &wrong, ROOT), block(&mut device, &r, ROOT)];
            drop(r);
            if reverse {
                blocks.reverse()
            }
            let (stream, calls) = source(blocks, if release { Some(owner) } else { None });
            {
                let mut submission = Submission::new(&account, None, 2).unwrap();
                submission.read(info(2), stream.as_com_ref(), device.resources()).unwrap();
                let error = submission
                    .validate(&device.core(), SubmissionTarget::Framebuffer, &device.account().unwrap())
                    .err()
                    .unwrap();
                assert_eq!(error.status, RENDER_E_OWNER);
            }
            drop(stream);
            // Final release returns the rejected stream's CPU charges immediately.
            assert_eq!(calls.get(), 2);
            assert_eq!(account.pending_bytes(), 0);
        }
    }
}

/// Frame counters are local to recording. Replaying the same sealed block on
/// a submission consumes its full share of both limits on every occurrence.
#[test]
fn replay_counts_draws_and_elements_including_regional_clears() {
    for (frame_draws, frame_elements, accepted) in [(2, 6, true), (1, 6, false), (2, 5, false)] {
        let mut device = Fixture::with_budget(
            crate::gpu::testing::Core::new(),
            RenderBudget {
                frame_draws,
                frame_elements,
                ..Default::default()
            },
        )
        .unwrap();
        let surface = device.framebuffer().unwrap();
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut clear = device
            .begin_view(frame.as_com_mut(), surface.as_com_ref(), RenderViewRoot { local: ROOT, target: ROOT })
            .into_result()
            .unwrap();
        device.clear_depth(clear.as_com_mut(), 1.).into_result().unwrap();
        device.end_view(clear.as_com_mut()).into_result().unwrap();
        let view = device.take_block(frame.as_com_mut()).into_result().unwrap();
        device.end_frame(frame.as_com_mut()).into_result().unwrap();
        let snapshot = device.block_snapshot(view.as_com_ref()).unwrap();
        let blocks = [snapshot.clone(), snapshot];
        for count in [1, 2] {
            let result = ValidatedBlocks::new(&blocks[..count], &device.core(), SubmissionTarget::Framebuffer, &device.account().unwrap());
            assert_eq!(
                result.err().map(|error| error.status),
                (count == 2 && !accepted).then_some(neocogi_com_sdk::NC_E_OUT_OF_RANGE)
            );
        }
    }
}

/// Exact destinations and device registrations survive a later frame abort independently.
/// Equal layouts and even a shared native core cannot authenticate a different owner.
#[test]
fn transferred_empty_and_clear_blocks_replay_only_on_their_original_image() {
    let mut device = fixture();
    let mut other = Fixture::new(device.core()).unwrap();
    let image = device.create_surface(RenderSurfaceDesc::Image(info(1).size)).into_result().unwrap();
    let second = device.create_surface(RenderSurfaceDesc::Image(info(1).size)).into_result().unwrap();
    let selected = device.resources().get(image.as_com_ref()).unwrap().read().target.clone();
    let wrong = device.resources().get(second.as_com_ref()).unwrap().read().target.clone();
    assert!(selected.pipeline_target().unwrap() == wrong.pipeline_target().unwrap());
    let owner = image.clone();
    let resources = owner.clone();
    for clear in [false, true] {
        let mut frame = device.begin_frame().into_result().unwrap();
        let root = RenderViewRoot { local: ROOT, target: ROOT };
        let mut view = device.begin_view(frame.as_com_mut(), resources.as_com_ref(), root).into_result().unwrap();
        if clear {
            device.clear_color(view.as_com_mut(), 0xff00ff00).into_result().unwrap();
        }
        device.end_view(view.as_com_mut()).into_result().unwrap();
        let block = device.take_block(frame.as_com_mut()).into_result().unwrap();
        device.abort_frame(frame.as_com_mut()).into_result().unwrap();
        assert_eq!(other.block_snapshot(block.as_com_ref()).err(), Some(RENDER_E_OWNER));
        let captured = [device.block_snapshot(block.as_com_ref()).unwrap()];
        assert_eq!(captured[0].commands.len(), usize::from(clear));
        for _ in 0..2 {
            ValidatedBlocks::new(&captured, &device.core(), SubmissionTarget::Exact(&selected), &device.account().unwrap()).unwrap();
        }
        assert_eq!(
            ValidatedBlocks::new(&captured, &device.core(), SubmissionTarget::Exact(&wrong), &device.account().unwrap())
                .err()
                .unwrap()
                .status,
            RENDER_E_OWNER
        );
    }
}

/// A foreign stream cannot turn its own error into authority to replay.
#[com_object(persist = false, interfaces(IRenderStream))]
struct ForeignRetry;
impl IRenderStream for ForeignRetry {
    fn view(&self, _: u64, _: u32) -> ComResult<ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        ComResult::Err(RENDER_E_WINDOW_RETRY)
    }
}
/// Stale extents precede reads, failed additions leave the ordinal free,
/// and another device cannot consume the builder.
#[test]
fn batch_authenticates_before_callbacks_and_consumes_only_registered_attempts() {
    // A maximal pointer array alone consumes the entire default 64-bit quota.
    // Also allow for the separately charged candidate entry during the callback.
    let mut device = Fixture::with_budget(
        crate::gpu::testing::Core::new(),
        RenderBudget {
            pending_bytes: 16 << 20,
            ..Default::default()
        },
    )
    .unwrap();
    let mut other = fixture();
    let actual = device.synchronize_size().into_result().unwrap();
    let mut batch = device.create_batch().into_result().unwrap();
    let (empty, calls) = source(vec![], None);
    let foreign = other.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
    assert_eq!(foreign.accepted().into_result(), Ok(false));
    assert_eq!(foreign.status().into_result(), Ok(RENDER_E_OWNER.code()));
    let stale = GpuPassInfo::window(info(1).size, 1, 1, [0.; 4]);
    assert_eq!(
        device
            .add_window_pass(batch.as_com_mut(), stale, empty.as_com_ref(), ComOption::None)
            .into_result(),
        Err(RENDER_E_WINDOW_RETRY)
    );
    assert_eq!(calls.get(), 0);
    // A large failed stream must not transfer its spare allocation
    // to an empty successful pass or inflate its retained charge.
    let large = GpuPassInfo::window(actual, 1, MAX_RENDER_BLOCKS, [0.; 4]);
    assert_eq!(
        device
            .add_window_pass(batch.as_com_mut(), large, empty.as_com_ref(), ComOption::None)
            .into_result(),
        Err(NC_E_INVALID_ARG)
    );
    assert_eq!(calls.get(), 1);
    assert_eq!(device.recording_usage().unwrap().0, 0);
    let fake = ComArc::<IRenderStreamAbi>::new(ForeignRetry);
    let mut pass = GpuPassInfo::window(actual, 1, 1, [0.; 4]);
    assert_eq!(
        device
            .add_window_pass(batch.as_com_mut(), pass, fake.as_com_ref(), ComOption::None)
            .into_result(),
        Err(RENDER_E_STATE)
    );
    pass.block_count = 0;
    assert_eq!(
        device
            .add_window_pass(batch.as_com_mut(), pass, empty.as_com_ref(), ComOption::None)
            .into_result(),
        Ok(0)
    );
    let denied = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
    assert_eq!(denied.accepted().into_result(), Ok(false));
    assert_eq!(
        device
            .add_window_pass(batch.as_com_mut(), pass, empty.as_com_ref(), ComOption::None)
            .into_result(),
        Err(RENDER_E_STATE)
    );
}

type BatchEntry = crate::gpu::resource::batch::Entry<Backend>;

/// Exercise the public attachment and target constructors on the CPU device.
fn explicit_color(device: &mut Fixture) -> ComArc<IRenderSurfaceAbi> {
    let attachment = device
        .targets()
        .create_attachment(GpuAttachmentDesc::color(info(0).size))
        .into_result()
        .unwrap();
    let target = crate::render::source::TargetDesc::color(attachment).source().unwrap();
    device.targets().create_target(target.as_com_ref()).into_result().unwrap()
}

/// A failed preflight, failed stream and failed replacement must each leave
/// the old list and its charge unchanged. Collection must precede the next add.
#[test]
fn batch_growth_is_atomic_and_cancelled_capacity_is_reusable_without_maintenance() {
    let entry = size_of::<BatchEntry>() as u64;
    let pointer = size_of::<Rc<Block<Backend>>>() as u64;
    for budget in [1, entry - 1, entry, 3 * entry + pointer] {
        let mut device = Fixture::with_budget(
            crate::gpu::testing::Core::new(),
            RenderBudget {
                pending_bytes: budget,
                ..Default::default()
            },
        )
        .unwrap();
        let account = device.account().unwrap();
        let mut first = device.create_batch().into_result().unwrap();
        let mut second = device.create_batch().into_result().unwrap();
        let invalid = device.framebuffer().unwrap();
        let valid = explicit_color(&mut device);
        let empty = GpuPassInfo::color(info(0).size, 1, 0, [0.; 4]);
        let (src, calls) = source(vec![], None);
        assert_eq!(
            device.add_pass(first.as_com_mut(), invalid.as_com_ref(), empty, src.as_com_ref()).into_result(),
            Err(RENDER_E_UNSUPPORTED)
        );
        assert_eq!(account.pending_bytes(), 0);
        let added = device.add_pass(first.as_com_mut(), valid.as_com_ref(), empty, src.as_com_ref()).into_result();
        if budget < entry {
            assert_eq!(added, Err(NC_E_OUT_OF_RANGE));
            assert_eq!(account.pending_bytes(), 0);
            continue;
        }
        assert_eq!(added, Ok(0));
        assert_eq!(account.pending_bytes(), entry);
        if budget == entry {
            drop(first);
            assert_eq!(
                device.add_pass(second.as_com_mut(), valid.as_com_ref(), empty, src.as_com_ref()).into_result(),
                Ok(0)
            );
            assert_eq!(account.pending_bytes(), entry);
        } else {
            let bad = GpuPassInfo { block_count: 1, ..empty };
            assert_eq!(
                device.add_pass(first.as_com_mut(), valid.as_com_ref(), bad, src.as_com_ref()).into_result(),
                Err(NC_E_INVALID_ARG)
            );
            assert_eq!(calls.get(), 1);
            assert_eq!(account.pending_bytes(), entry);
            assert_eq!(
                device.add_pass(first.as_com_mut(), valid.as_com_ref(), empty, src.as_com_ref()).into_result(),
                Ok(1)
            );
            assert_eq!(account.pending_bytes(), 2 * entry);
            assert_eq!(
                device.add_pass(first.as_com_mut(), valid.as_com_ref(), empty, src.as_com_ref()).into_result(),
                Err(NC_E_OUT_OF_RANGE)
            );
            assert_eq!(account.pending_bytes(), 2 * entry);
            drop(first);
        }
        drop(second);
        assert_eq!(device.recording_usage().unwrap().0, 0);
    }
}

#[com_object(persist = false, interfaces(IRenderStream))]
/// Relinquish one independent builder while lending a live block to another.
struct ReleaseBuilder {
    /// One-shot release across the callback boundary.
    previous: Rc<Cell<Option<ComBox<IRenderBatchAbi>>>>,
    /// The same immutable block must remain reusable for both occurrences.
    block: ComBox<IRenderViewBlockAbi>,
}
impl IRenderStream for ReleaseBuilder {
    fn view(&self, _: u64, _: u32) -> ComResult<ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        drop(self.previous.take());
        ComResult::Ok(self.block.as_com_ref())
    }
}

/// A block can be replayed twice by one builder and once by another.
/// Physical storage stays shared while each occurrence consumes quota.
#[test]
fn duplicate_replay_has_an_exact_per_occurrence_cost() {
    let mut device = fixture();
    let target = explicit_color(&mut device);
    let src = ComArc::<IRenderStreamAbi>::new(ReleaseBuilder {
        previous: Rc::new(Cell::new(None)),
        block: block(&mut device, &target, ROOT),
    });
    let account = device.account().unwrap();
    let mut a = device.create_batch().into_result().unwrap();
    let mut b = device.create_batch().into_result().unwrap();
    let base = account.pending_bytes();
    let per_occurrence = base + size_of::<Rc<Block<Backend>>>() as u64;
    let overhead = size_of::<BatchEntry>() as u64;
    let pass = GpuPassInfo::color(info(0).size, 1, 2, [0.; 4]);
    let exact = base + 2 * overhead + 3 * per_occurrence;
    let pressure = account.pending((account.limits.pending_bytes - exact) as usize).unwrap();
    let short = account.pending(1).unwrap();
    assert_eq!(
        device.add_pass(a.as_com_mut(), target.as_com_ref(), pass, src.as_com_ref()).into_result(),
        Ok(0)
    );
    let before = account.pending_bytes();
    let pass = GpuPassInfo { block_count: 1, ..pass };
    assert_eq!(
        device.add_pass(b.as_com_mut(), target.as_com_ref(), pass, src.as_com_ref()).into_result(),
        Err(NC_E_OUT_OF_RANGE)
    );
    assert_eq!(account.pending_bytes(), before);
    drop(short);
    assert_eq!(
        device.add_pass(b.as_com_mut(), target.as_com_ref(), pass, src.as_com_ref()).into_result(),
        Ok(0)
    );
    assert_eq!(account.pending_bytes(), account.limits.pending_bytes);
    drop((pressure, a));
    assert_eq!(device.recording_usage().unwrap().0, base + overhead + per_occurrence);
    drop((src, b));
    assert_eq!(device.recording_usage().unwrap().0, 0);
}

/// A stream may free another builder during its callback.
#[test]
fn batch_reclaims_after_stream_before_counting_replay() {
    let mut device = fixture();
    let account = device.account().unwrap();
    let target = explicit_color(&mut device);
    let previous = Rc::new(Cell::new(None));
    let src = ComArc::<IRenderStreamAbi>::new(ReleaseBuilder {
        previous: previous.clone(),
        block: block(&mut device, &target, ROOT),
    });
    let pass = GpuPassInfo::color(info(0).size, 1, 1, [0.; 4]);
    let mut a = device.create_batch().into_result().unwrap();
    let mut b = device.create_batch().into_result().unwrap();
    let base = account.pending_bytes();
    assert_eq!(
        device.add_pass(a.as_com_mut(), target.as_com_ref(), pass, src.as_com_ref()).into_result(),
        Ok(0)
    );
    let before = account.pending_bytes();
    let physical = (size_of::<BatchEntry>() + size_of::<Rc<Block<Backend>>>()) as u64;
    assert_eq!(before, base * 2 + physical);
    let pressure = account.pending((account.limits.pending_bytes - before - physical) as usize).unwrap();
    // Pointer and candidate fit. The replay cost does not, so the add rolls back.
    assert_eq!(
        device.add_pass(b.as_com_mut(), target.as_com_ref(), pass, src.as_com_ref()).into_result(),
        Err(NC_E_OUT_OF_RANGE)
    );
    previous.set(Some(a));
    assert_eq!(
        device.add_pass(b.as_com_mut(), target.as_com_ref(), pass, src.as_com_ref()).into_result(),
        Ok(0)
    );
    drop(pressure);
    assert_eq!(account.pending_bytes(), before);
    drop((src, b));
    assert_eq!(device.recording_usage().unwrap().0, 0);
}

/// A single pass can only load committed data. An explicit batch may first
/// store the same plane and must recheck its tentative state at submission.
#[test]
fn undefined_single_load_precedes_stream_but_an_earlier_store_can_authorize_a_batch_load() {
    let mut device = fixture();
    let target = explicit_color(&mut device);
    let clear = GpuPassInfo::color(info(0).size, 1, 1, [0.; 4]);
    let mut load = clear;
    let ComOption::Some(color) = &mut load.colors[0] else { unreachable!() };
    color.load = GpuLoad::Load;
    let (src, calls) = source(vec![block(&mut device, &target, ROOT)], None);
    let result = device
        .targets()
        .submit_result(target.as_com_ref(), load, src.as_com_ref())
        .into_result()
        .unwrap();
    assert_eq!(result.accepted().into_result(), Ok(false));
    assert_eq!(result.status().into_result(), Ok(RENDER_E_STATE.code()));
    assert_eq!(calls.get(), 0);
    let mut batch = device.create_batch().into_result().unwrap();
    for (index, pass) in [clear, load].into_iter().enumerate() {
        assert_eq!(
            device.add_pass(batch.as_com_mut(), target.as_com_ref(), pass, src.as_com_ref()).into_result(),
            Ok(index as u32)
        );
    }
    assert_eq!(calls.get(), 2);
}

/// An abandoned builder can be the last owner of an entire replay. Neither
/// beginning a new view nor its first clear should need a maintenance call.
#[test]
fn abandoned_batches_return_capacity_before_a_begin_or_an_active_clear() {
    let mut device = fixture();
    let target = explicit_color(&mut device);
    let empty = GpuPassInfo::color(info(0).size, 1, 0, [0.; 4]);
    let account = device.account().unwrap();
    let sample = block(&mut device, &target, ROOT);
    let base = account.pending_bytes();
    drop(sample);
    for during_view in [false, true] {
        let mut batch = device.create_batch().into_result().unwrap();
        let (src, _) = source(vec![block(&mut device, &target, ROOT)], None);
        let pass = GpuPassInfo { block_count: 1, ..empty };
        device
            .add_pass(batch.as_com_mut(), target.as_com_ref(), pass, src.as_com_ref())
            .into_result()
            .unwrap();
        drop(src);
        let available = account.limits.pending_bytes - account.pending_bytes();
        let pressure = account.pending((available - if during_view { base } else { 0 }) as usize).unwrap();
        let mut owner = Some(batch);
        let mut frame = device.begin_frame().into_result().unwrap();
        if !during_view {
            drop(owner.take());
        }
        let mut view = device
            .begin_view(frame.as_com_mut(), target.as_com_ref(), RenderViewRoot { local: ROOT, target: ROOT })
            .into_result()
            .unwrap();
        drop(owner);
        device.clear_color(view.as_com_mut(), 0xff112233).into_result().unwrap();
        device.abort_frame(frame.as_com_mut()).into_result().unwrap();
        drop((view, pressure));
        assert_eq!(device.recording_usage().unwrap(), (0, 0));
    }
}

/// Use the real completion queue and builder payloads with two independently
/// delayed proofs. Neither the receipt nor the source must pin the work.
#[test]
fn duplicate_occurrence_charges_retire_with_each_submission() {
    struct Delayed(Rc<Cell<bool>>);
    impl crate::gpu::native::Fence for Delayed {
        fn wait(&mut self, _: u64) -> Result<bool, String> {
            Ok(self.0.get())
        }
        fn wait_gpu(&self) -> Result<(), String> {
            Ok(())
        }
    }
    let mut gpu = fixture();
    let target = explicit_color(&mut gpu);
    let src = ComArc::<IRenderStreamAbi>::new(ReleaseBuilder {
        previous: Rc::new(Cell::new(None)),
        block: block(&mut gpu, &target, ROOT),
    });
    let account = gpu.account().unwrap();
    let storage = account.pending_bytes();
    let occurrence = storage + size_of::<Rc<Block<Backend>>>() as u64;
    let entry = size_of::<BatchEntry>() as u64;
    let success = operation_result(Ok(()));
    let mut queue = completion::Queue::new();
    let done = [Rc::new(Cell::new(false)), Rc::new(Cell::new(false))];
    for (index, count) in [2, 1].into_iter().enumerate() {
        let mut builder = gpu.create_batch().into_result().unwrap();
        let pass = GpuPassInfo::color(info(0).size, 1, count, [0.; 4]);
        assert_eq!(
            gpu.add_pass(builder.as_com_mut(), target.as_com_ref(), pass, src.as_com_ref()).into_result(),
            Ok(0)
        );
        let entries = gpu.resources().get(builder.as_com_ref()).unwrap().edit().list.take().unwrap();
        let receipt = queue
            .issue(&success, || {
                let fence = Delayed(done[index].clone());
                Ok(transfer::SubmissionFence::batch(Some(fence), batch::ChargedList::empty(), entries))
            })
            .unwrap();
        assert_eq!(receipt.accepted().into_result(), Ok(true));
        drop((receipt, builder));
    }
    drop((src, target));
    queue.maintain();
    assert_eq!(gpu.recording_usage().unwrap(), (storage + 2 * entry + 3 * occurrence, 0));
    done[0].set(true);
    queue.maintain();
    assert_eq!(account.pending_bytes(), storage + entry + occurrence);
    done[1].set(true);
    queue.maintain();
    assert_eq!(account.pending_bytes(), 0);
}

/// A failed list reservation must precede stream delivery and leave every
/// published ordinal intact. Submit consumes the builder on either a failed
/// receipt reservation or a later failure to allocate output storage.
#[test]
fn allocation_faults_preserve_adds_but_consume_submitted_lists() {
    use crate::gpu::testing::FAIL_AFTER;
    let mut gpu = fixture();
    let surface = explicit_color(&mut gpu);
    let (stream, calls) = source(vec![block(&mut gpu, &surface, ROOT)], None);
    let pass = GpuPassInfo::color(info(1).size, 1, 1, [0.; 4]);
    let account = gpu.account().unwrap();
    let baseline = account.pending_bytes();

    FAIL_AFTER.set(Some(0));
    let error = Submission::<Backend>::new(&account, None, 1).err().unwrap();
    assert_eq!(error, NC_E_OUT_OF_MEMORY);
    assert!(FAIL_AFTER.take().is_none());
    assert_eq!(account.pending_bytes(), baseline);
    assert_eq!(calls.get(), 0);

    gpu.resources().fail_next_reservation::<IRenderBatchAbi>();
    assert_eq!(gpu.create_batch().into_result().err(), Some(NC_E_OUT_OF_MEMORY));
    for stage in 0..2 {
        let mut batch = gpu.create_batch().into_result().unwrap();
        assert_eq!(
            gpu.add_pass(batch.as_com_mut(), surface.as_com_ref(), pass, stream.as_com_ref()).into_result(),
            Ok(0)
        );
        let before = (account.pending_bytes(), calls.get());
        for fault in 0..2 {
            // The replacement list and its block pointer array are reserved
            // separately. Roll back either failure without re-reading input.
            FAIL_AFTER.set(Some(fault));
            assert_eq!(
                gpu.add_pass(batch.as_com_mut(), surface.as_com_ref(), pass, stream.as_com_ref()).into_result(),
                Err(NC_E_OUT_OF_MEMORY)
            );
            assert!(FAIL_AFTER.take().is_none());
            assert_eq!((account.pending_bytes(), calls.get()), before);
        }
        assert_eq!(
            gpu.add_pass(batch.as_com_mut(), surface.as_com_ref(), pass, stream.as_com_ref()).into_result(),
            Ok(1)
        );
        let delivered = calls.get();
        FAIL_AFTER.set(Some(stage));
        let submission = gpu.submit_batch_result(batch.as_com_mut()).into_result();
        assert!(FAIL_AFTER.take().is_none());
        if stage == 0 {
            assert_eq!(submission.err(), Some(NC_E_OUT_OF_MEMORY));
        } else {
            let rejected = submission.unwrap();
            assert_eq!(rejected.accepted().into_result(), Ok(false));
            assert_eq!(rejected.status().into_result(), Ok(NC_E_OUT_OF_MEMORY.code()));
        }
        assert_eq!(
            gpu.add_pass(batch.as_com_mut(), surface.as_com_ref(), pass, stream.as_com_ref()).into_result(),
            Err(RENDER_E_STATE)
        );
        assert_eq!((account.pending_bytes(), calls.get()), (baseline, delivered));
    }
    drop(stream);
    assert_eq!(gpu.recording_usage().unwrap(), (0, 0));
}

/// Both synchronous entry points inspect an exact reference list. The
/// CPU fixture returns its deliberate driver error only after admission.
#[test]
fn synchronous_replay_reserves_each_occurrence_before_the_driver() {
    for image in [false, true] {
        let mut gpu = fixture();
        let surface = if image {
            gpu.create_surface(RenderSurfaceDesc::Image(info(2).size)).into_result().unwrap()
        } else {
            gpu.framebuffer().unwrap()
        };
        let src = ComArc::<IRenderStreamAbi>::new(ReleaseBuilder {
            previous: Rc::new(Cell::new(None)),
            block: block(&mut gpu, &surface, ROOT),
        });
        let account = gpu.account().unwrap();
        let base = account.pending_bytes();
        // Two inspection references and two references for deferred
        // lowering coexist until the driver accepts or rejects the list.
        let exact = base * 3 + 4 * size_of::<Rc<Block<Backend>>>() as u64;
        let pressure = account.pending((account.limits.pending_bytes - exact) as usize).unwrap();
        let submit = |gpu: &mut Fixture| {
            if image {
                gpu.render_image(surface.as_com_ref(), info(2), src.as_com_ref()).err().unwrap().status
            } else {
                let size = gpu.synchronize_size().into_result().unwrap();
                gpu.render_window(RenderInfo { size, ..info(2) }, src.as_com_ref()).err().unwrap().status
            }
        };
        let short = account.pending(1).unwrap();
        let before = account.pending_bytes();
        assert_eq!(submit(&mut gpu), NC_E_OUT_OF_RANGE);
        assert_eq!(account.pending_bytes(), before);
        drop(short);
        assert_eq!(submit(&mut gpu), RENDER_E_BACKEND);
        assert_eq!(account.pending_bytes(), before - 1);
        drop((pressure, src));
        assert_eq!(gpu.recording_usage().unwrap(), (0, 0));
    }
}

/// The same buffer survives success and failed admission, but any pending
/// allocation can reclaim its idle bytes before rejecting a smaller request.
#[test]
fn synchronous_scratch_reuses_exact_capacity_and_yields_to_recording() {
    use crate::gpu::endpoint::execute::Backend as Native;
    let account = Account::new(Default::default()).unwrap();
    let cache = &account.inspection;
    let inspect = |count| Submission::<Native>::new(&account, Some(cache), count).unwrap();
    let ptr = {
        let first = inspect(17);
        assert_eq!(account.pending_bytes(), 17 * size_of::<Rc<Block<Native>>>() as u64);
        first.blocks.items.as_ptr()
    };
    assert_eq!(account.pending_bytes(), 0);
    assert_eq!(account.idle_bytes(), 17 * size_of::<Rc<Block<Native>>>() as u64);
    assert_eq!(inspect(17).blocks.items.as_ptr(), ptr);
    let pressure = account.pending(account.limits.pending_bytes as usize - size_of::<Rc<Block<Native>>>()).unwrap();
    assert_eq!(account.idle_bytes(), 0);
    let final_one = inspect(1);
    assert_eq!(account.pending_bytes(), account.limits.pending_bytes);
    drop((final_one, pressure));
    assert_eq!(account.pending_bytes(), 0);
    assert_eq!(account.idle_bytes(), size_of::<Rc<Block<Native>>>() as u64);
}

/// Replaying the same block counts every logical query occurrence. The
/// CPU driver deliberately rejects native preparation, after admission.
#[test]
fn batch_result_limit_counts_all_replayed_queries() {
    let mut device = Fixture::with_budget(
        crate::gpu::testing::Core::new(),
        RenderBudget {
            query_count: 65_536,
            pending_bytes: 64 << 20,
            ..Default::default()
        },
    )
    .unwrap();
    let target = explicit_color(&mut device);
    let mut make_stream = |count| {
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device
            .begin_view(frame.as_com_mut(), target.as_com_ref(), RenderViewRoot { local: ROOT, target: ROOT })
            .into_result()
            .unwrap();
        for slot in 0..count {
            assert_eq!(
                device.begin_query(view.as_com_mut(), GpuQuery::AnySamplesPassedConservative).into_result(),
                Ok(slot)
            );
            device.end_query(view.as_com_mut(), slot).into_result().unwrap();
        }
        device.end_view(view.as_com_mut()).into_result().unwrap();
        let block = device.take_block(frame.as_com_mut()).into_result().unwrap();
        device.end_frame(frame.as_com_mut()).into_result().unwrap();
        ComArc::<IRenderStreamAbi>::new(ReleaseBuilder { previous: Rc::default(), block })
    };
    let full = make_stream(64);
    let one = make_stream(1);
    for extra in [false, true] {
        let mut batch = device.create_batch().into_result().unwrap();
        for _ in 0..2 {
            let pass = GpuPassInfo::color(info(0).size, 1, 512, [0.; 4]);
            device
                .add_pass(batch.as_com_mut(), target.as_com_ref(), pass, full.as_com_ref())
                .into_result()
                .unwrap();
        }
        if extra {
            let pass = GpuPassInfo::color(info(0).size, 1, 1, [0.; 4]);
            device
                .add_pass(batch.as_com_mut(), target.as_com_ref(), pass, one.as_com_ref())
                .into_result()
                .unwrap();
        }
        let receipt = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
        assert_eq!(
            receipt.status().into_result(),
            Ok(if extra { NC_E_OUT_OF_RANGE } else { RENDER_E_BACKEND }.code())
        );
    }
}
