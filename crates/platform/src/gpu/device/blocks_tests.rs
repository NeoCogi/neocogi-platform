//! Stream validation owns no public handles and cannot leak snapshots.
use super::*;
use crate::gpu::testing::{Backend, TestDevice};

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
    use crate::gpu::replay::Replay;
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
    let lowered = replay.lower(|block| Ok(std::ptr::from_ref(block))).unwrap();
    let expected = [0, 1, 2, 1].map(|i| held[i].as_ptr());
    assert_eq!(lowered, expected);
    drop(lowered);
    drop(snapshot);

    assert!(held.iter().all(|owner| owner.strong_count() > 0));
    let owner = block(&mut device, &b, ROOT);
    let other = device.block_snapshot(owner.as_com_ref()).unwrap();
    let target = held[0].upgrade().unwrap().target().clone();
    let first = replay.push(&core, size, Some(&target), &other).unwrap_err();
    assert_eq!(first.status(), RENDER_E_OWNER);
    assert_eq!(replay.push(&core, size, Some(other.target()), &other), Err(first.clone()));
    assert_eq!(replay.lower::<()>(|_| unreachable!()).err(), Some(first));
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
}

/// Escaped blocks keep immutable snapshots without authorizing replay
/// on an independently opened device using the same backend.
#[test]
fn retained_block_owns_its_snapshot_but_cannot_authorize_replay() {
    let mut device = fixture();
    let core = Rc::downgrade(&device.core());
    let resources = device.framebuffer().unwrap();
    let owner = block(&mut device, &resources, ROOT);
    let snapshot = Rc::downgrade(&device.resources().block_snapshot(owner.as_com_ref()).unwrap());
    assert!(snapshot.upgrade().is_some());
    drop((device, resources));
    assert!(snapshot.upgrade().is_some());
    let mut next = fixture();
    assert_eq!(next.resources().block_snapshot(owner.as_com_ref()).err(), Some(RENDER_E_OWNER));
    drop(next);
    assert!(core.upgrade().is_some());
    drop(owner);
    assert!(snapshot.upgrade().is_none());
    assert!(core.upgrade().is_none());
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
    ] {
        let drawable = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
        assert_eq!(device.render_window(drawable.as_com_ref(), bad, RenderBlocks::Stream(stream.as_com_ref())).unwrap_err().status, NC_E_INVALID_ARG);
    }
    assert_eq!(calls.get(), 0);

    assert!(snapshot_blocks(device.resources(), info(0), RenderBlocks::Stream(stream.as_com_ref())).unwrap().is_empty());
}

/// Exercise generated calls for direct inputs, including a failed addition
/// with an armed allocation fault and a borrowed owner dropped after success.
#[test]
fn direct_counts_precede_reservation_and_only_the_batch_retains_the_snapshot() {
    use crate::gpu::testing::FAIL_AFTER;
    let mut device = fixture();
    let target = explicit_color(&mut device);
    let owner = block(&mut device, &target, ROOT);
    let snapshot = Rc::downgrade(&device.resources().block_snapshot(owner.as_com_ref()).unwrap());
    let mut batch = device.create_batch().into_result().unwrap();
    let pass = |count| GpuPassInfo::color(info(0).size, 1, count, [0.; 4]);
    for (count, input) in [
        (1, RenderBlocks::Empty),
        (0, RenderBlocks::One(owner.as_com_ref())),
        (u32::MAX, RenderBlocks::One(owner.as_com_ref())),
    ] {
        FAIL_AFTER.set(Some(0));
        let result = device.add_pass(batch.as_com_mut(), target.as_com_ref(), pass(count), input).into_result();
        assert_eq!(FAIL_AFTER.take(), Some(0));
        assert_eq!(result, Err(NC_E_INVALID_ARG));
    }
    assert_eq!(device.add_pass(batch.as_com_mut(), target.as_com_ref(), pass(0), RenderBlocks::Empty).into_result(), Ok(0));
    let input = RenderBlocks::One(owner.as_com_ref());
    assert_eq!(device.add_pass(batch.as_com_mut(), target.as_com_ref(), pass(1), input).into_result(), Ok(1));
    drop(owner);
    assert!(snapshot.upgrade().is_some());
    drop(batch);
    assert!(snapshot.upgrade().is_none());
}

/// A direct block and a stream occurrence keep the same captured versions
/// and use the same bounds and local handle checks.
#[test]
fn direct_and_streamed_blocks_share_authentication_and_bounds() {
    let mut device = fixture();
    let surface = device.framebuffer().unwrap();
    let owner = block(&mut device, &surface, ROOT);
    let direct = snapshot_blocks(device.resources(), info(1), RenderBlocks::One(owner.as_com_ref())).unwrap();
    let small = RenderInfo { size: Size { width: 1, height: 1 }, ..info(1) };
    let rejected = snapshot_blocks(device.resources(), small, RenderBlocks::One(owner.as_com_ref()));
    assert_eq!(rejected.err().unwrap().status, NC_E_INVALID_ARG);
    let forged = ComBox::<IRenderViewBlockAbi>::new(Forged);
    let rejected = snapshot_blocks(device.resources(), info(1), RenderBlocks::One(forged.as_com_ref()));
    assert_eq!(rejected.err().unwrap().status, RENDER_E_OWNER);
    let (stream, calls) = source(vec![owner], None);
    let streamed = snapshot_blocks(device.resources(), info(1), RenderBlocks::Stream(stream.as_com_ref())).unwrap();
    assert_eq!(calls.get(), 1);
    assert!(Rc::ptr_eq(&direct[0], &streamed[0]));
}

/// Pass capture pins each logical interval. Native validation is the first
/// point where all the captured passes need an immutable physical prefix.
#[test]
fn pass_capture_shares_an_open_upload_until_validation() {
    use crate::gpu::testing;
    let mut device = testing::device(ComArc::new(
        neocogi_platform::gpu::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = device.framebuffer().unwrap();
    let mut capture = || {
        let owner = testing::sampled::uniform_update_block(&mut device, &surface);
        let (stream, _) = source(vec![owner], None);
        let blocks = snapshot_blocks(device.resources(), info(1), RenderBlocks::Stream(stream.as_com_ref())).unwrap();
        ValidatedBlocks::admit(blocks, &device.resources().framebuffer, &[]).unwrap()
    };
    let mut first = capture();
    let mut second = capture();
    let first = first.take();
    let later = testing::upload(&mut device, GpuBufferUsage::UNIFORM, &[9; 16]).unwrap();
    let second = second.take();
    let a = &first.blocks[0].draws().next().unwrap().uniforms[0].data;
    let b = &second.blocks[0].draws().next().unwrap().uniforms[0].data;
    assert!(Rc::ptr_eq(&a.buffer, &b.buffer));
    assert_eq!((a.offset(), b.offset()), (0, 6 * 256));
    assert!(!Rc::ptr_eq(&a.buffer, &device.input_snapshot(later.as_com_ref()).unwrap()));
    for data in [a, b] {
        let start = data.offset() as usize;
        assert_eq!(&data.buffer.upload_bytes().unwrap()[start..start + 4], &1.0f32.to_ne_bytes());
    }
}

/// A caller can observe the same old size again after a transient resize.
/// Both entry points must classify the rejection at submission and retire once.
#[test]
fn stale_window_retires_once_before_reading_the_stream() {
    let mut device = fixture();
    let (stream, calls) = source(vec![], None);
    let drawable = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let actual = device.synchronize_size(drawable.as_com_ref()).into_result().unwrap();
    let stale = info(1);
    assert_ne!(actual, stale.size);
    let before = device.retirements();
    let error = device.render_window(drawable.as_com_ref(), stale, RenderBlocks::Stream(stream.as_com_ref())).unwrap_err();
    assert_eq!(error.status, RENDER_E_WINDOW_RETRY);
    assert_eq!(device.retirements(), before + 1);

    let pass = GpuPassInfo::window(stale.size, 1, 1, [0.; 4]);
    let rejected = device.submit_window_result(drawable.as_com_ref(), pass, RenderBlocks::Stream(stream.as_com_ref()), Some(ROOT).into()).into_result().unwrap();
    assert_eq!(rejected.status().into_result().unwrap(), RENDER_E_WINDOW_RETRY.code());
    assert_eq!(device.retirements(), before + 2);
    assert_eq!(device.completion().poll(rejected.as_com_ref()).into_result(), Err(RENDER_E_OWNER));

    // Malformed capture bounds take precedence even when the drawable differs.
    let bad = Rect { x: -1, ..ROOT };
    let invalid = device.submit_window_result(drawable.as_com_ref(), pass, RenderBlocks::Stream(stream.as_com_ref()), Some(bad).into()).into_result().unwrap();
    assert_eq!(invalid.status().into_result().unwrap(), NC_E_INVALID_ARG.code());
    assert_eq!(device.retirements(), before + 2);
    assert_eq!(calls.get(), 0);

    // A matching extent exposes the missing block. It remains a caller error.
    let error = device.render_window(drawable.as_com_ref(), RenderInfo { size: actual, ..stale }, RenderBlocks::Stream(stream.as_com_ref())).unwrap_err();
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

/// The source can die while the executor still owns prepared commands.
fn check_snapshot_cleanup(unwind: bool) {
    let mut device = fixture();
    let owner = device.framebuffer().unwrap();
    let r = owner.clone();
    let other = Rect { width: 4, ..ROOT };
    let (stream, calls) = source(vec![block(&mut device, &r, ROOT), block(&mut device, &r, other)], None);
    let mut observed = Vec::new();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let blocks = snapshot_blocks(device.resources(), info(2), RenderBlocks::Stream(stream.as_com_ref())).unwrap();
        let batch = ValidatedBlocks::admit(blocks, &device.resources().framebuffer, &[]).unwrap();
        drop(stream);
        assert_eq!(batch.blocks.iter().map(|b| b.root().target).collect::<Vec<_>>(), [ROOT, other]);
        observed.extend(batch.blocks.iter().map(Rc::downgrade));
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
    assert!(observed.iter().all(|block| block.upgrade().is_none()));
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
        // Construct one candidate at a time.
        let (bad, expected) = match case {
            0 => (None, NC_E_INVALID_ARG),
            1 => (Some(ComBox::new(Forged)), RENDER_E_OWNER),
            2 => (Some(block(&mut other, &f, ROOT)), RENDER_E_OWNER),
            _ => (Some(block(&mut device, &r, Rect { x: 1, ..ROOT })), NC_E_INVALID_ARG),
        };
        let mut blocks = vec![block(&mut device, &r, ROOT)];
        let prefix = Rc::downgrade(&device.resources().block_snapshot(blocks[0].as_com_ref()).unwrap());
        blocks.extend(bad);
        let (stream, calls) = source(blocks, None);
        assert_eq!(
            snapshot_blocks(device.resources(), info(2), RenderBlocks::Stream(stream.as_com_ref())).err().unwrap().status,
            expected
        );
        assert_eq!(calls.get(), 2);
        drop(stream);
        assert!(prefix.upgrade().is_none());
    }
}

/// Closing a window rejects pending unissued work, even for empty
/// clears. Accepted work, offscreen operations and the device remain live.
#[test]
fn close_expires_views_and_unissued_batches_without_destroying_device() {
    let mut device = fixture();
    let window = device.take_window().unwrap();
    let surface = window.surface.clone();
    let extent = window.state.extent.clone();
    assert_eq!(device.take_window().err(), Some(RENDER_E_STATE));
    assert_eq!(device.framebuffer().err(), Some(RENDER_E_STATE));
    let size = device.synchronize_size(surface.as_com_ref()).into_result().unwrap();
    let pass = GpuPassInfo::window(size, 1, 0, [0.; 4]);
    let (empty, _) = source(Vec::new(), None);
    let mut batch = device.create_batch().into_result().unwrap();
    device.add_window_pass(batch.as_com_mut(), surface.as_com_ref(), pass, RenderBlocks::Stream(empty.as_com_ref()), ComOption::None).into_result().unwrap();
    drop(window);
    let dropped = neocogi_com_sdk::NC_E_DROPPED;
    assert_eq!(device.synchronize_size(surface.as_com_ref()).into_result(), Err(dropped));
    assert_eq!(extent.size().into_result(), Err(dropped));
    let rejected = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
    assert_eq!(rejected.accepted().into_result(), Ok(false));
    assert_eq!(rejected.status().into_result(), Ok(dropped.code()));
    let image = device.create_surface(RenderSurfaceDesc::Image(size)).into_result().unwrap();
    assert_eq!(device.surface_size(image.as_com_ref()).into_result(), Ok(size));
    assert_eq!(device.synchronize_size(image.as_com_ref()).into_result(), Err(NC_E_INVALID_ARG));
}

/// A provider can release the destination window while lending a valid
/// sealed block. The operation must stop before native preparation.
#[test]
fn close_during_stream_read_invalidates_the_selected_drawable() {
    #[com_object(persist = false, interfaces(IRenderStream))]
    struct ClosingStream {
        /// Release during the only callback.
        window: Cell<Option<WindowBinding>>,
        /// The borrowed block independently retains its immutable target.
        block: ComBox<IRenderViewBlockAbi>,
    }
    impl IRenderStream for ClosingStream {
        fn view(&self, _: u64, _: u32) -> ComResult<ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
            drop(self.window.take());
            ComResult::Ok(self.block.as_com_ref())
        }
    }
    for receipt in [true, false] {
        let mut device = fixture();
        let window = device.take_window().unwrap();
        let surface = window.surface.clone();
        let size = device.synchronize_size(surface.as_com_ref()).into_result().unwrap();
        let stream = ComArc::<IRenderStreamAbi>::new(ClosingStream {
            window: Cell::new(Some(window)),
            block: block(&mut device, &surface, ROOT),
        });
        let dropped = neocogi_com_sdk::NC_E_DROPPED;
        if receipt {
            let pass = GpuPassInfo::window(size, 1, 1, [0.; 4]);
            let work = device.submit_window_result(surface.as_com_ref(), pass, RenderBlocks::Stream(stream.as_com_ref()), ComOption::None).into_result().unwrap();
            assert_eq!(work.accepted().into_result(), Ok(false));
            assert_eq!(work.status().into_result(), Ok(dropped.code()));
        } else {
            let error = device.render_window(surface.as_com_ref(), RenderInfo { size, ..info(1) }, RenderBlocks::Stream(stream.as_com_ref())).unwrap_err();
            assert_eq!(error.status, dropped);
        }
    }
}

/// A window pass must match the actual destination even when both
/// drawables use one device, have the same size and record no draws.
#[test]
fn window_blocks_require_the_exact_drawable_on_all_submission_paths() {
    let mut device = fixture();
    let drawable = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let size = device.synchronize_size(drawable.as_com_ref()).into_result().unwrap();
    let pass = GpuPassInfo::window(size, 1, 1, [0.; 4]);
    let mut batch = device.create_batch().into_result().unwrap();
    let other = SurfaceTarget::framebuffer(device.core(), &device.resources().framebuffer.drawable().unwrap());
    let wrong = device.resources().register_surface(other, None).unwrap();
    let (stream, _) = source(vec![block(&mut device, &wrong, ROOT)], Some(wrong));
    let error = device.render_window(drawable.as_com_ref(), RenderInfo { size, ..info(1) }, RenderBlocks::Stream(stream.as_com_ref())).unwrap_err();
    assert_eq!(error.status, RENDER_E_OWNER);
    let work = device.submit_window_result(drawable.as_com_ref(), pass, RenderBlocks::Stream(stream.as_com_ref()), ComOption::None).into_result().unwrap();
    assert_eq!(work.accepted().into_result(), Ok(false));
    assert_eq!(work.status().into_result(), Ok(RENDER_E_OWNER.code()));
    assert_eq!(
        device.add_window_pass(batch.as_com_mut(), drawable.as_com_ref(), pass, RenderBlocks::Stream(stream.as_com_ref()), ComOption::None).into_result(),
        Err(RENDER_E_OWNER)
    );

    // A second view of the same window is valid even after the original
    // public surface has gone. Rejection left the builder empty.
    let surface = device.framebuffer().unwrap();
    let (stream, _) = source(vec![block(&mut device, &surface, ROOT)], Some(surface));
    assert_eq!(
        device.add_window_pass(batch.as_com_mut(), drawable.as_com_ref(), pass, RenderBlocks::Stream(stream.as_com_ref()), ComOption::None).into_result(),
        Ok(0)
    );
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

            let mut blocks = vec![block(&mut device, &wrong, ROOT), block(&mut device, &r, ROOT)];
            drop(r);
            if reverse {
                blocks.reverse()
            }
            let (stream, calls) = source(blocks, if release { Some(owner) } else { None });
            {
                let blocks = snapshot_blocks(device.resources(), info(2), RenderBlocks::Stream(stream.as_com_ref())).unwrap();
                let error = ValidatedBlocks::admit(blocks, &device.resources().framebuffer, &[]).err().unwrap();
                assert_eq!(error.status, RENDER_E_OWNER);
            }
            drop(stream);
            // A rejected stream releases its references immediately.
            assert_eq!(calls.get(), 2);
        }
    }
}

/// Aborting the frame preserves the exact target of blocks already transferred.
/// Reject another core as well as lookalike targets on the same core.
#[test]
fn transferred_empty_and_clear_blocks_replay_only_on_their_original_image() {
    let mut device = fixture();
    let mut other = fixture();
    let image = device.create_surface(RenderSurfaceDesc::Image(info(1).size)).into_result().unwrap();
    let second = device.create_surface(RenderSurfaceDesc::Image(info(1).size)).into_result().unwrap();
    let selected = device.resources().get(image.as_com_ref()).unwrap().borrow().target.clone();
    let wrong = device.resources().get(second.as_com_ref()).unwrap().borrow().target.clone();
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
        // A raw snapshot bypasses COM but still has to match the local
        // destination, including when it references no other resources.
        let foreign = other.create_surface(RenderSurfaceDesc::Image(info(1).size)).into_result().unwrap();
        let foreign = other.resources().get(foreign.as_com_ref()).unwrap().borrow().target.clone();
        assert_eq!(ValidatedBlocks::new(&captured, &foreign).err().unwrap().status, RENDER_E_OWNER);
        assert_eq!(captured[0].commands.len(), usize::from(clear));
        for _ in 0..2 {
            ValidatedBlocks::new(&captured, &selected).unwrap();
        }
        assert_eq!(
            ValidatedBlocks::new(&captured, &wrong)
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
    let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
    let mut other = fixture();
    let drawable = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let actual = device.synchronize_size(drawable.as_com_ref()).into_result().unwrap();
    let mut batch = device.create_batch().into_result().unwrap();
    let (empty, calls) = source(vec![], None);
    let foreign = other.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
    assert_eq!(foreign.accepted().into_result(), Ok(false));
    assert_eq!(foreign.status().into_result(), Ok(RENDER_E_OWNER.code()));
    let stale = GpuPassInfo::window(info(1).size, 1, 1, [0.; 4]);
    assert_eq!(
        device
            .add_window_pass(batch.as_com_mut(), drawable.as_com_ref(), stale, RenderBlocks::Stream(empty.as_com_ref()), ComOption::None)
            .into_result(),
        Err(RENDER_E_WINDOW_RETRY)
    );
    assert_eq!(calls.get(), 0);
    // Exercise a large failed stream followed by a small valid stream.
    let large = GpuPassInfo::window(actual, 1, 1_048_577, [0.; 4]);
    assert_eq!(
        device
            .add_window_pass(batch.as_com_mut(), drawable.as_com_ref(), large, RenderBlocks::Stream(empty.as_com_ref()), ComOption::None)
            .into_result(),
        Err(NC_E_INVALID_ARG)
    );
    assert_eq!(calls.get(), 1);

    let fake = ComArc::<IRenderStreamAbi>::new(ForeignRetry);
    let mut pass = GpuPassInfo::window(actual, 1, 1, [0.; 4]);
    assert_eq!(
        device
            .add_window_pass(batch.as_com_mut(), drawable.as_com_ref(), pass, RenderBlocks::Stream(fake.as_com_ref()), ComOption::None)
            .into_result(),
        Err(RENDER_E_STATE)
    );
    pass.block_count = 0;
    assert_eq!(
        device
            .add_window_pass(batch.as_com_mut(), drawable.as_com_ref(), pass, RenderBlocks::Stream(empty.as_com_ref()), ComOption::None)
            .into_result(),
        Ok(0)
    );
    let denied = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
    assert_eq!(denied.accepted().into_result(), Ok(false));
    assert_eq!(
        device
            .add_window_pass(batch.as_com_mut(), drawable.as_com_ref(), pass, RenderBlocks::Stream(empty.as_com_ref()), ComOption::None)
            .into_result(),
        Err(RENDER_E_STATE)
    );
}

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
        .submit_result(target.as_com_ref(), load, RenderBlocks::Stream(src.as_com_ref()))
        .into_result()
        .unwrap();
    assert_eq!(result.accepted().into_result(), Ok(false));
    assert_eq!(result.status().into_result(), Ok(RENDER_E_STATE.code()));
    assert_eq!(calls.get(), 0);
    let mut batch = device.create_batch().into_result().unwrap();
    for (index, pass) in [clear, load].into_iter().enumerate() {
        assert_eq!(
            device.add_pass(batch.as_com_mut(), target.as_com_ref(), pass, RenderBlocks::Stream(src.as_com_ref())).into_result(),
            Ok(index as u32)
        );
    }
    assert_eq!(calls.get(), 2);
    // The CPU fixture rejects native preparation. Neither submission nor
    // dropping the consumed builder may ask for the accepted blocks again.
    drop(src);
    let outcome = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
    assert_eq!(outcome.status().into_result(), Ok(RENDER_E_BACKEND.code()));
    assert_eq!(calls.get(), 2);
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

    FAIL_AFTER.set(Some(0));
    let error = snapshot_blocks(gpu.resources(), info(1), RenderBlocks::Stream(stream.as_com_ref())).err().unwrap().status;
    assert_eq!(error, NC_E_OUT_OF_MEMORY);
    assert!(FAIL_AFTER.take().is_none());

    assert_eq!(calls.get(), 0);

    gpu.resources().fail_next_reservation::<IRenderBatchAbi>();
    assert_eq!(gpu.create_batch().into_result().err(), Some(NC_E_OUT_OF_MEMORY));
    for stage in 0..2 {
        let mut batch = gpu.create_batch().into_result().unwrap();
        assert_eq!(
            gpu.add_pass(batch.as_com_mut(), surface.as_com_ref(), pass, RenderBlocks::Stream(stream.as_com_ref())).into_result(),
            Ok(0)
        );

        // Only the snapshot array is reserved before calling the provider.
        {
            FAIL_AFTER.set(Some(0));
            assert_eq!(
                gpu.add_pass(batch.as_com_mut(), surface.as_com_ref(), pass, RenderBlocks::Stream(stream.as_com_ref())).into_result(),
                Err(NC_E_OUT_OF_MEMORY)
            );
            assert!(FAIL_AFTER.take().is_none());
        }
        assert_eq!(
            gpu.add_pass(batch.as_com_mut(), surface.as_com_ref(), pass, RenderBlocks::Stream(stream.as_com_ref())).into_result(),
            Ok(1)
        );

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
            gpu.add_pass(batch.as_com_mut(), surface.as_com_ref(), pass, RenderBlocks::Stream(stream.as_com_ref())).into_result(),
            Err(RENDER_E_STATE)
        );
    }
    drop(stream);
}

/// Replaying the same block counts every logical query occurrence. The
/// CPU driver deliberately rejects native preparation, after admission.
#[test]
fn empty_queries_do_not_limit_replay() {
    let mut device = Fixture::new(crate::gpu::testing::Core::new()).unwrap();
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
                .add_pass(batch.as_com_mut(), target.as_com_ref(), pass, RenderBlocks::Stream(full.as_com_ref()))
                .into_result()
                .unwrap();
        }
        if extra {
            let pass = GpuPassInfo::color(info(0).size, 1, 1, [0.; 4]);
            device
                .add_pass(batch.as_com_mut(), target.as_com_ref(), pass, RenderBlocks::Stream(one.as_com_ref()))
                .into_result()
                .unwrap();
        }
        let receipt = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
        assert_eq!(receipt.status().into_result(), Ok(RENDER_E_BACKEND.code()));
    }
}
