//! Real Vulkan image, submission, and window-lifetime regression tests.
use super::*;

/// SDL video lifetime is process-global even though each renderer is thread-local.
pub(crate) static NATIVE_SESSION: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Observes real WSI dispatches and controls reported outcomes on the owner thread.
#[derive(Default)]
pub(crate) struct WindowProbe {
    /// Number of successful native surface-capability queries.
    pub(crate) capability_queries: usize,
    /// Report a suspended drawable for just this observation, then restore its actual extent.
    pub(crate) suspend_at: Option<usize>,
    /// Records format selected for each native swapchain creation attempt.
    pub(crate) formats: Vec<vk::Format>,
    /// Counts native acquire calls, including failures before a valid token.
    pub(crate) acquires: usize,
    /// Rejects before the next acquire dispatch to model a call that granted no token.
    pub(crate) reject_acquire: bool,
    /// Excludes the original format from the next real advertised list.
    pub(crate) exclude_format: Option<vk::Format>,
    /// Expose the render-only subset of a real surface on the next rebuild.
    pub(crate) render_only: bool,
    /// Simulate a physical device without the matching RGBA intermediate.
    pub(crate) no_intermediate: bool,
    /// Prefer an actual sRGB surface when testing byte-preserving capture.
    pub(crate) prefer_srgb: bool,
    /// Reports rejection after a real successful present has queued its wait.
    pub(crate) reject_present: bool,
    /// Reports a terminal presentation error after a real accepted submission.
    pub(crate) fail_present: bool,
    /// The next attempt to cross this graphics boundary fails without queue issue.
    slot_fault: Option<SlotStep>,
    /// Exercise unwind isolation immediately after native begin succeeds.
    panic_recording: bool,
    /// Faults in slot order, after observing the real fence states.
    observations: std::collections::VecDeque<vk::Result>,
    /// Real graphics dispatches, including attempts with uncertain results.
    graphics_submits: usize,
    /// Reports an uncertain submit error after a real accepted submission.
    pub(crate) fail_submit: bool,
    /// Arms one retirement poll error after the next real accepted presentation call.
    pub(crate) fail_retirement: bool,
    /// A present call queued work, so the next fence observation may be replaced.
    pub(crate) retirement_pending: bool,
    /// Number of completed substitutions at the actual fence observation boundary.
    pub(crate) retirement_errors: usize,
    /// Keeps native owners in the ledger until the selected slot is explicitly waited.
    pub(crate) defer_retirement: bool,
    /// Fails the first observation of a previously submitted, waited slot before acquiring.
    fail_before_acquire: bool,
    /// The real waited fence, cleared before dispatch or on a failed final observation.
    waited_slot: Option<vk::Fence>,
}

/// Clears test observations even after panic or an early assertion failure.
pub(crate) struct WindowScope;

impl WindowScope {
    /// Begins capture for the current SDL owner thread.
    pub(crate) fn start() -> Self {
        WINDOW_PROBE.with_borrow_mut(|slot| {
            assert!(slot.is_none());
            *slot = Some(WindowProbe::default());
        });
        Self
    }
}

impl Drop for WindowScope {
    fn drop(&mut self) {
        WINDOW_PROBE.with_borrow_mut(|slot| *slot = None);
    }
}

thread_local! {
    /// Set only by the SDL window COM fixture on its own owner thread.
    pub(crate) static WINDOW_PROBE: std::cell::RefCell<Option<WindowProbe>> = const { std::cell::RefCell::new(None) };
}

/// Select only from actual WSI support, excluding the old format once.
pub(super) fn surface_formats(mut formats: Vec<vk::SurfaceFormatKHR>) -> Vec<vk::SurfaceFormatKHR> {
    WINDOW_PROBE.with_borrow_mut(|slot| {
        if slot.as_ref().is_some_and(|probe| probe.prefer_srgb) {
            let srgb = |f: &vk::SurfaceFormatKHR| matches!(f.format, vk::Format::B8G8R8A8_SRGB | vk::Format::R8G8B8A8_SRGB);
            if formats.iter().any(srgb) {
                formats.retain(srgb);
            }
        }
        if let Some(old) = slot.as_mut().and_then(|probe| probe.exclude_format.take()) {
            formats.retain(|format| format.format != old && format.format != vk::Format::UNDEFINED);
            assert!(!formats.is_empty(), "fixture requires two advertised color formats");
        }
    });
    formats
}

/// Records completion of the real slot wait, before ledger collection.
pub(super) fn record_waited_slot(fence: vk::Fence) {
    WINDOW_PROBE.with_borrow_mut(|slot| {
        if let Some(probe) = slot {
            probe.waited_slot = Some(fence);
        }
    });
}

/// Models a rejection that returns no image and never signals the acquire semaphore.
pub(super) fn reject_acquire() -> bool {
    WINDOW_PROBE.with_borrow_mut(|slot| {
        slot.as_mut().is_some_and(|probe| {
            let reject = std::mem::take(&mut probe.reject_acquire);
            if reject {
                probe.waited_slot = None;
            }
            reject
        })
    })
}

/// Counts acquisition at the dispatch boundary.
pub(super) fn record_acquire() {
    WINDOW_PROBE.with_borrow_mut(|slot| {
        if let Some(probe) = slot {
            probe.waited_slot = None;
            probe.acquires += 1;
        }
    });
}

/// Every selected boundary precedes graphics queue dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SlotStep {
    /// The command buffer has not entered recording.
    Begin,
    /// Recording began but did not finish.
    Record,
    /// Commands were recorded but the buffer is not executable.
    End,
    /// The slot fence enters its reset step.
    Reset,
}

/// Fail exactly once, preserving unrelated steps and the real Vulkan device.
pub(super) fn slot_step(step: SlotStep) -> Result<()> {
    WINDOW_PROBE.with_borrow_mut(|slot| {
        if step == SlotStep::Record && slot.as_mut().is_some_and(|probe| std::mem::take(&mut probe.panic_recording)) {
            panic!("injected panic during graphics recording");
        }
        if let Some(probe) = slot
            && probe.slot_fault == Some(step)
        {
            probe.slot_fault = None;
            return Err(format!("injected graphics slot {step:?}"));
        }
        Ok(())
    })
}

/// Preserves actual native work while exercising failure propagation from queue submission.
pub(super) fn submit_result(actual: std::result::Result<(), vk::Result>) -> std::result::Result<(), vk::Result> {
    WINDOW_PROBE.with_borrow_mut(|slot| {
        let Some(probe) = slot else { return actual };
        probe.graphics_submits += 1;
        if actual.is_ok() && std::mem::take(&mut probe.fail_submit) {
            probe.retirement_pending = std::mem::take(&mut probe.fail_retirement);
            Err(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY)
        } else {
            actual
        }
    })
}

/// Vulkan queues the wait on actual out-of-date errors. Substituting rejection
/// only after real accepted presentation preserves this semaphore obligation.
pub(super) fn present_result(actual: std::result::Result<bool, vk::Result>) -> std::result::Result<bool, vk::Result> {
    WINDOW_PROBE.with_borrow_mut(|slot| match slot.as_mut() {
        Some(probe) if actual.is_ok() => {
            probe.retirement_pending = std::mem::take(&mut probe.fail_retirement);
            if std::mem::take(&mut probe.fail_present) {
                Err(vk::Result::ERROR_SURFACE_LOST_KHR)
            } else if std::mem::take(&mut probe.reject_present) {
                Err(vk::Result::ERROR_OUT_OF_DATE_KHR)
            } else {
                actual
            }
        }
        _ => actual,
    })
}

/// Reports one transient host allocation failure after observing a real submitted fence.
pub(super) fn fence_result(fence: vk::Fence, actual: std::result::Result<bool, vk::Result>) -> std::result::Result<bool, vk::Result> {
    WINDOW_PROBE.with_borrow_mut(|slot| {
        let Some(probe) = slot else { return actual };
        let signaled = actual?;
        if let Some(error) = probe.observations.pop_front() {
            return Err(error);
        }
        let waited = probe.waited_slot == Some(fence);
        if waited && std::mem::take(&mut probe.fail_before_acquire) {
            assert!(signaled, "the selected slot has completed its real wait");
            probe.waited_slot = None;
            probe.retirement_errors += 1;
            Err(vk::Result::ERROR_OUT_OF_HOST_MEMORY)
        } else if std::mem::take(&mut probe.retirement_pending) {
            probe.retirement_errors += 1;
            Err(vk::Result::ERROR_OUT_OF_HOST_MEMORY)
        } else {
            Ok(signaled && (!probe.defer_retirement || waited))
        }
    })
}

/// A known unsubmitted attempt has no queue owner. An offscreen slot
/// can retry immediately. After acquisition the renderer must instead
/// retire the signalled window semaphore without using it again.
#[test]
#[ignore = "requires an SDL native display and Vulkan surface"]
fn pre_submit_slot_faults_release_outputs_and_quarantine_acquired_windows() {
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    let size = Size { width: 2, height: 2 };
    let info = |red| FrameInfo::try_new(Dimensioni::new(2, 2), color(red, 41, 73, 255)).unwrap();
    for step in [SlotStep::Begin, SlotStep::Record, SlotStep::End, SlotStep::Reset] {
        let _scope = WindowScope::start();
        let window = video.window("Vulkan slot faults", 64, 64).vulkan().hidden().build().unwrap();
        let mut renderer = VulkanRenderer::new(&window, 64, 64).unwrap();
        let arm = || WINDOW_PROBE.with_borrow_mut(|slot| slot.as_mut().unwrap().slot_fault = Some(step));
        let check = |error: FrameError, acquires, submits| {
            assert_eq!(error.status(), crate::gpu::abi::RENDER_E_BACKEND);
            assert!(error.to_string().contains(&format!("injected graphics slot {step:?}")), "{error}");
            WINDOW_PROBE.with_borrow(|slot| {
                let probe = slot.as_ref().unwrap();
                assert_eq!(probe.slot_fault, None);
                assert_eq!((probe.acquires, probe.graphics_submits), (acquires, submits));
            });
        };
        // Exercise each slot without a wait, readback or maintenance call
        // between failure and retry. No dropped output can survive failure.
        let mut images = Vec::new();
        for trial in 0..2 {
            let output = renderer.create_render_texture(size).unwrap();
            let image = Rc::downgrade(&output.state.image);
            arm();
            let error = renderer.texture_frame(info(221), output).unwrap().finish().err().unwrap();
            check(error, 0, images.len());
            assert!(image.upgrade().is_none());
            assert_eq!(renderer.context.presentation, PresentationState::Ready);
            assert_eq!(renderer.context.current_frame, trial);
            let red = 17 + trial as u8;
            let retry = renderer.create_render_texture(size).unwrap();
            let image = renderer.texture_frame(info(red), retry).unwrap().finish().unwrap().unwrap();
            images.push((image, red));
        }
        let submitted = images.len();
        for (image, red) in images {
            assert_eq!(pixels(&renderer, &image), [red, 41, 73, 255].repeat(4));
        }

        let extent = renderer.drawable_size().unwrap();
        let frame = FrameInfo::try_new(Dimensioni::new(extent.width, extent.height), color(0, 0, 0, 255)).unwrap();
        arm();
        let error = renderer.frame(frame).unwrap().finish().err().unwrap();
        check(error, 1, submitted);
        assert_eq!(renderer.context.presentation, PresentationState::Unavailable);
        assert!(renderer.frame(frame).is_err());
        assert!(renderer.create_render_texture(size).is_err());
        WINDOW_PROBE.with_borrow(|slot| {
            let probe = slot.as_ref().unwrap();
            assert_eq!((probe.acquires, probe.graphics_submits), (1, submitted));
        });
    }
}

/// The public Rust frame returns the first post-submit failure and can submit the next frame.
#[test]
#[ignore = "requires an SDL native display and Vulkan surface"]
fn rust_frame_reports_first_fence_observation_and_keeps_primary_failure() {
    use neocogi_platform::render::abi::{Rect};

    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let _scope = WindowScope::start();
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    let window = video.window("Vulkan explicit retirement", 64, 64).vulkan().hidden().build().unwrap();
    let mut renderer = VulkanRenderer::new(&window, 64, 64).unwrap();
    let size = renderer.drawable_size().unwrap();
    let info = FrameInfo::try_new(Dimensioni::new(size.width, size.height), color(0, 0, 0, 255)).unwrap();
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::vulkan::Backend>::new(renderer.core()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    let bounds = Rect {
        x: 0,
        y: 0,
        width: size.width,
        height: size.height,
    };
    let block = sampled::block(&mut gpu, &resources, bounds, Size { width: 1, height: 1 }, &[255; 4]);
    let snapshot = gpu.block_snapshot(block.as_com_ref()).unwrap();
    let finish = |renderer: &mut VulkanRenderer| {
        let mut frame = renderer.frame(info).unwrap();
        frame.draw_block(&snapshot).unwrap();
        frame.finish()
    };
    WINDOW_PROBE.with_borrow_mut(|slot| slot.as_mut().unwrap().fail_retirement = true);
    let retirement = finish(&mut renderer).err().expect("first collection must fail");
    assert!(retirement.to_string().contains("observe graphics completion"));
    assert!(retirement.to_string().contains("ERROR_OUT_OF_HOST_MEMORY"));
    renderer.maintain().unwrap();
    finish(&mut renderer).unwrap();

    WINDOW_PROBE.with_borrow_mut(|slot| {
        let probe = slot.as_mut().unwrap();
        probe.fail_retirement = true;
        probe.fail_present = true;
    });
    let primary = finish(&mut renderer).err().expect("primary presentation error must win");
    assert!(primary.to_string().contains("queue_present"));
    assert!(primary.to_string().contains("ERROR_SURFACE_LOST_KHR"));
    WINDOW_PROBE.with_borrow(|slot| assert_eq!(slot.as_ref().unwrap().retirement_errors, 2));
}

/// Reuse waits and retires the previous snapshot before a slot's fence can identify new work.
#[test]
#[ignore = "requires an SDL native display and Vulkan surface"]
fn window_slots_retire_before_acquire_and_keep_uncertain_submit_owners() {
    use neocogi_platform::render::abi::{RENDER_E_BACKEND, RENDER_E_WINDOW_RETRY, Rect};

    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let _scope = WindowScope::start();
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    let window = video.window("Vulkan slot retirement", 64, 64).vulkan().hidden().build().unwrap();
    let mut renderer = VulkanRenderer::new(&window, 64, 64).unwrap();
    let size = renderer.drawable_size().unwrap();
    let info = FrameInfo::try_new(Dimensioni::new(size.width, size.height), color(0, 0, 0, 255)).unwrap();
    let stale = FrameInfo::try_new_float(Dimensioni::new(size.width - 1, size.height), info.clear()).unwrap();
    let stale = renderer.frame(stale).err().unwrap();
    assert_eq!(stale.status(), RENDER_E_WINDOW_RETRY);
    assert!(stale.to_string().contains("size changed during Vulkan frame preparation"));

    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::vulkan::Backend>::new(renderer.core()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    let bounds = Rect {
        x: 0,
        y: 0,
        width: size.width,
        height: size.height,
    };
    let block = sampled::block(&mut gpu, &resources, bounds, Size { width: 1, height: 1 }, &[137, 31, 67, 255]);
    let snapshot = gpu.block_snapshot(block.as_com_ref()).unwrap();
    let first = renderer.lower_native(&snapshot, false).unwrap();
    let second = renderer.lower_native(&snapshot, false).unwrap();
    let uncertain = renderer.lower_native(&snapshot, false).unwrap();
    drop((snapshot, block, resources, gpu));

    WINDOW_PROBE.with_borrow_mut(|slot| slot.as_mut().unwrap().defer_retirement = true);
    let submit = |renderer: &mut VulkanRenderer, commands: &PreparedBlock| {
        let mut frame = renderer.frame(info).unwrap();
        frame.execute_block(commands);
        frame.finish()
    };
    let first_slot = renderer.context.current_frame;
    submit(&mut renderer, &first).unwrap();
    assert_eq!(first.owners(), 2);
    // Rotate through other slots without completing the first through a nonblocking observation.
    for _ in 1..SLOTS {
        renderer.frame(info).unwrap().finish().unwrap();
    }
    assert_eq!(renderer.context.current_frame, first_slot);
    assert_eq!(first.owners(), 2);

    let acquires = WINDOW_PROBE.with_borrow_mut(|slot| {
        let probe = slot.as_mut().unwrap();
        probe.fail_before_acquire = true;
        probe.acquires
    });
    let failure = submit(&mut renderer, &second).err().unwrap();
    assert_eq!(failure.status(), RENDER_E_BACKEND);
    assert!(failure.to_string().contains("observe graphics completion: ERROR_OUT_OF_HOST_MEMORY"));
    assert_eq!(renderer.context.presentation, PresentationState::Ready);
    assert_eq!(renderer.context.current_frame, first_slot);
    assert_eq!(first.owners(), 2);
    assert_eq!(second.owners(), 1);
    WINDOW_PROBE.with_borrow(|slot| {
        let probe = slot.as_ref().unwrap();
        assert_eq!(probe.acquires, acquires);
        assert_eq!(probe.retirement_errors, 1);
    });

    submit(&mut renderer, &second).unwrap();
    assert_eq!(first.owners(), 1, "old owners must retire before the reused fence represents new work");
    assert_eq!(second.owners(), 2);
    WINDOW_PROBE.with_borrow_mut(|slot| {
        let probe = slot.as_mut().unwrap();
        assert_eq!(probe.acquires, acquires + 1);
        probe.defer_retirement = false;
        probe.reject_acquire = true;
    });

    let rejected = submit(&mut renderer, &uncertain).err().unwrap();
    assert_eq!(rejected.status(), RENDER_E_WINDOW_RETRY);
    assert_eq!(renderer.context.presentation, PresentationState::Ready);
    assert_eq!(uncertain.owners(), 1);
    submit(&mut renderer, &second).unwrap();

    WINDOW_PROBE.with_borrow_mut(|slot| {
        let probe = slot.as_mut().unwrap();
        probe.defer_retirement = true;
        probe.fail_submit = true;
        probe.fail_retirement = true;
    });
    let mut issued = renderer.insert_fence(&mut Default::default()).unwrap();
    let primary = submit(&mut renderer, &uncertain).err().unwrap();
    assert_eq!(primary.status(), RENDER_E_BACKEND);
    assert!(primary.to_string().contains("queue_submit") && primary.to_string().contains("ERROR_OUT_OF_DEVICE_MEMORY"));
    assert_eq!(renderer.context.presentation, PresentationState::Unavailable);
    assert_eq!(uncertain.owners(), 2, "uncertain work retains the exact prepared owner");
    {
        assert!(renderer.insert_fence(&mut Default::default()).is_err());
        assert!(crate::gpu::native::Fence::wait(&mut issued, 5_000_000_000).unwrap());
    }
    assert!(renderer.frame(info).is_err());
    WINDOW_PROBE.with_borrow_mut(|slot| {
        let probe = slot.as_mut().unwrap();
        assert_eq!(probe.acquires, acquires + 3);
        assert_eq!(probe.retirement_errors, 2);
        probe.defer_retirement = false;
    });
    renderer.context.core.wait_idle();
    renderer.maintain().unwrap();
    assert_eq!(uncertain.owners(), 1);
}

/// A one-shot query override and observation of the actual native dispatch boundary.
struct CompositionProbe {
    /// Consumed only after the real surface-capabilities query succeeds.
    requested: Option<vk::CompositeAlphaFlagsKHR>,
    /// Count actual vkCreateSwapchainKHR attempts, independently of selector results.
    creates: usize,
}

thread_local! {
    /// Initial construction has no published context on which to install fixture state.
    /// Scope it to the current test thread and restore it on all exits, including panic.
    static COMPOSITION: std::cell::RefCell<Option<CompositionProbe>> = const { std::cell::RefCell::new(None) };
}

/// Fixed WSI extents override SDL estimates. Variable extents clamp each axis
/// independently and preserve suspension when a native component is zero.
#[test]
fn surface_extent_uses_fixed_or_clamped_physical_size() {
    let caps = vk::SurfaceCapabilitiesKHR {
        current_extent: vk::Extent2D { width: 73, height: 91 },
        min_image_extent: vk::Extent2D { width: 5, height: 7 },
        max_image_extent: vk::Extent2D { width: 150, height: 120 },
        ..Default::default()
    };
    let size = |caps, width, height| {
        let extent = VulkanContext::choose_extent(caps, width, height);
        (extent.width, extent.height)
    };
    assert_eq!(size(&caps, 300, 2), (73, 91));
    let variable = vk::SurfaceCapabilitiesKHR {
        current_extent: vk::Extent2D { width: u32::MAX, height: u32::MAX },
        ..caps
    };
    assert_eq!(size(&variable, 300, 2), (150, 7));
    assert_eq!(size(&variable, 20, 0), (20, 0));
}

/// The low-level public Rust path can receive blocks from an obsolete
/// generation. It validates their signature before acquiring that next image.
#[test]
#[ignore = "requires an SDL native display and Vulkan surface with two advertised color formats"]
fn rust_window_rejects_stale_prepared_blocks_before_acquiring() {
    use neocogi_platform::render::abi::{RENDER_E_WINDOW_RETRY, Rect};
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let _scope = WindowScope::start();
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    let mut window = video.window("Vulkan direct frame generation", 64, 64).vulkan().hidden().build().unwrap();
    let mut renderer = VulkanRenderer::new(&window, 64, 64).unwrap();
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::vulkan::Backend>::new(renderer.core()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    let root = Rect { x: 0, y: 0, width: 64, height: 64 };
    let owner = sampled::block(&mut gpu, &resources, root, Size { width: 1, height: 1 }, &[255; 4]);
    let block = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    let stale = renderer.lower_native(&block, false).unwrap();
    let format = renderer.context.swapchain_format;
    window.set_size(80, 64).unwrap();
    WINDOW_PROBE.with_borrow_mut(|slot| slot.as_mut().unwrap().exclude_format = Some(format));
    let size = renderer.drawable_size().unwrap();
    assert_ne!(size.width, 64);
    let info = FrameInfo::try_new(Dimensioni::new(size.width, size.height), color(0, 0, 0, 255)).unwrap();
    let mut frame = renderer.frame(info).unwrap();
    frame.execute_block(&stale);
    let error = frame.finish().err().unwrap().to_string();
    assert!(error.contains("attachment signature"), "{error}");
    assert_eq!(renderer.context.presentation, PresentationState::Ready);
    assert_ne!(renderer.context.swapchain_format.as_raw(), format.as_raw());
    WINDOW_PROBE.with_borrow(|slot| assert_eq!(slot.as_ref().unwrap().acquires, 0));

    renderer.prepare_window(size).unwrap();
    let mut frame = renderer.frame(info).unwrap();
    frame.draw_block(&block).unwrap();
    drop(frame);
    WINDOW_PROBE.with_borrow(|slot| assert_eq!(slot.as_ref().unwrap().acquires, 0));
    let mut frame = renderer.frame(info).unwrap();
    frame.draw_block(&block).unwrap();
    assert!(frame.finish().unwrap().is_none());
    WINDOW_PROBE.with_borrow(|slot| assert_eq!(slot.as_ref().unwrap().acquires, 1));

    let mut frame = renderer.frame(info).unwrap();
    frame.draw_block(&block).unwrap();
    window.set_size(96, 64).unwrap();
    let error = frame.finish().err().expect("open Rust frame must reobserve a resize");
    assert_eq!(error.status(), RENDER_E_WINDOW_RETRY);
    assert!(error.to_string().contains("drawable changed before acquisition"));
    WINDOW_PROBE.with_borrow(|slot| assert_eq!(slot.as_ref().unwrap().acquires, 1));
}

/// Owns the bounded constructor/rebuild seam; never changes production renderer state.
struct CompositionScope;
impl CompositionScope {
    /// Starts exactly one native query observation under the SDL session lock.
    fn new(requested: vk::CompositeAlphaFlagsKHR) -> Self {
        COMPOSITION.with_borrow_mut(|slot| {
            assert!(slot.is_none(), "composition scopes cannot nest");
            *slot = Some(CompositionProbe { requested: Some(requested), creates: 0 });
        });
        Self
    }

    /// Prove both capability consumption and dispatch; an unrelated error cannot pass.
    fn assert_observed(&self, creates: usize) {
        COMPOSITION.with_borrow(|slot| {
            let probe = slot.as_ref().unwrap();
            assert!(probe.requested.is_none(), "real query did not consume the override");
            assert_eq!(probe.creates, creates);
        });
    }
}
impl Drop for CompositionScope {
    fn drop(&mut self) {
        COMPOSITION.with_borrow_mut(|slot| {
            slot.take();
        });
    }
}

/// Count successful native queries and apply the optional composition override.
pub(super) fn observe_capabilities(mut caps: vk::SurfaceCapabilitiesKHR) -> vk::SurfaceCapabilitiesKHR {
    WINDOW_PROBE.with_borrow_mut(|slot| {
        if let Some(probe) = slot {
            probe.capability_queries += 1;
            if probe.suspend_at == Some(probe.capability_queries) {
                probe.suspend_at = None;
                caps.current_extent = vk::Extent2D::default();
            }
        }
    });
    COMPOSITION.with_borrow_mut(|slot| {
        if let Some(requested) = slot.as_mut().and_then(|probe| probe.requested.take()) {
            // Negative controls bypass admission and dispatch OPAQUE. Require real
            // OPAQUE support first so those controls never submit invalid driver usage.
            assert!(
                caps.supported_composite_alpha.contains(vk::CompositeAlphaFlagsKHR::OPAQUE),
                "fixture requires a real OPAQUE-capable surface"
            );
            caps.supported_composite_alpha = requested;
        }
    });
    caps
}

/// Count exactly at the native call, rather than assuming selector acceptance dispatched.
pub(super) fn record_swapchain_create(format: vk::Format) {
    COMPOSITION.with_borrow_mut(|slot| {
        if let Some(probe) = slot {
            probe.creates += 1;
        }
    });
    WINDOW_PROBE.with_borrow_mut(|slot| {
        if let Some(probe) = slot {
            probe.formats.push(format);
        }
    });
}

/// Both supported and unsupported initial calls must reach the real query/dispatch boundary.
#[test]
#[ignore = "requires an SDL native display and Vulkan adapter"]
fn initial_window_composition_is_admitted_before_native_creation() {
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    let window = video.window("Vulkan initial composition", 64, 64).vulkan().hidden().build().unwrap();
    for supported in [
        vk::CompositeAlphaFlagsKHR::OPAQUE | vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
        vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
    ] {
        let scope = CompositionScope::new(supported);
        let candidate = VulkanRenderer::new(&window, 64, 64);
        if supported.contains(vk::CompositeAlphaFlagsKHR::OPAQUE) {
            let mut renderer = candidate.unwrap();
            scope.assert_observed(1);
            renderer
                .frame(FrameInfo::try_new(Dimensioni::new(64, 64), color(0, 0, 0, 255)).unwrap())
                .unwrap()
                .finish()
                .unwrap();
        } else {
            scope.assert_observed(0);
            assert_eq!(candidate.err().unwrap(), "Vulkan surface does not support opaque window composition");
        }
    }
}

/// Destructive rebuild rejection must latch unavailable and forbid another native frame.
#[test]
#[ignore = "requires an SDL native display and Vulkan adapter"]
fn rebuilt_window_composition_is_admitted_before_native_creation() {
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    let window = video.window("Vulkan rebuilt composition", 64, 64).vulkan().hidden().build().unwrap();
    for supported in [
        vk::CompositeAlphaFlagsKHR::OPAQUE | vk::CompositeAlphaFlagsKHR::INHERIT,
        vk::CompositeAlphaFlagsKHR::INHERIT,
    ] {
        let mut renderer = VulkanRenderer::new(&window, 64, 64).unwrap();
        let core = renderer.context.core.clone();
        let scope = CompositionScope::new(supported);
        let result = renderer.context.recreate_swapchain();
        if supported.contains(vk::CompositeAlphaFlagsKHR::OPAQUE) {
            result.unwrap();
            scope.assert_observed(1);
            assert_eq!(renderer.context.presentation, PresentationState::Ready);
            renderer
                .frame(FrameInfo::try_new(Dimensioni::new(64, 64), color(0, 0, 0, 255)).unwrap())
                .unwrap()
                .finish()
                .unwrap();
        } else {
            scope.assert_observed(0);
            assert_eq!(result, Err("Vulkan surface does not support opaque window composition".to_owned()));
            assert_eq!(renderer.context.presentation, PresentationState::Unavailable);
            assert_eq!(renderer.context.swapchain, vk::SwapchainKHR::null());
            assert!(renderer.ensure_usable().is_err());
            assert!(
                renderer
                    .frame(FrameInfo::try_new(Dimensioni::new(64, 64), color(0, 0, 0, 255)).unwrap())
                    .is_err()
            );
            scope.assert_observed(0);
        }
        drop(renderer);
        assert_eq!(core.live_allocations(), 0);
    }
}

/// Read actual native pixels through a completed transfer, preserving the source layout.
fn pixels(renderer: &VulkanRenderer, image: &Image) -> Vec<u8> {
    crate::gpu::backends::vulkan::generic::tests::readback(
        &renderer.generic,
        &image.native,
        <Backend as crate::gpu::native::NativeResources>::image_size(image),
    )
}

/// The final wait belongs to this execution owner. Late raw releases
/// destroy only their own native children and never invoke another wait.
#[test]
#[ignore = "requires an SDL native display and Vulkan adapter"]
fn late_image_output_and_marker_share_one_final_idle() {
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    let window = video.window("Vulkan owner release", 64, 64).vulkan().hidden().build().unwrap();
    let mut renderer = VulkanRenderer::new(&window, 64, 64).unwrap();
    let core = renderer.core();
    let size = Size { width: 2, height: 2 };
    let unused = renderer.create_render_texture(size).unwrap();
    let output = renderer.create_render_texture(size).unwrap();
    let info = FrameInfo::try_new(Dimensioni::new(2, 2), color(1, 2, 3, 255)).unwrap();
    let image = renderer.texture_frame(info, output).unwrap().finish().unwrap().unwrap();
    // A synchronous private read may immediately spend the refunded byte
    // budget after consuming pixels. No collection or next frame intervenes.
    use crate::gpu::native::Fence;
    let read = crate::gpu::readback::PixelRead::window(size, crate::gpu::abi::Rect { x: 0, y: 0, width: 2, height: 2 }).unwrap();
    for _ in 0..2 {
        let before = core.live_allocations();
        let mut proof = renderer.issue_read_pixels(&mut Default::default(), &image, read).unwrap();
        let witness = Rc::downgrade(&renderer.generic.proofs.borrow()[0]);
        assert_eq!(core.live_allocations(), before + 1);
        assert!(proof.wait(5_000_000_000).unwrap());
        let mut pixels = [0; 16];
        proof.resolve_pixels(&mut pixels).unwrap();
        assert_eq!(&pixels[..4], &[1, 2, 3, 255]);
        drop(proof);
        assert!(witness.upgrade().is_none());
        assert_eq!(core.live_allocations(), before);
    }
    let marker = renderer.insert_fence(&mut Default::default()).unwrap();
    renderer.shutdown();
    assert!(renderer.insert_fence(&mut Default::default()).is_err());
    drop((renderer, window));
    assert_eq!(core.final_waits.get(), 1);
    assert_eq!(core.live_allocations(), 2);
    drop((image, unused, marker));
    assert_eq!(core.final_waits.get(), 1);
    assert_eq!(core.live_allocations(), 0);
    assert_eq!(Rc::strong_count(&core), 1);
}

/// Real texture passes preserve source orientation and older outputs without touching window extent.
#[test]
#[ignore = "requires an SDL native display and Vulkan adapter"]
fn independent_texture_frames_preserve_pixels_and_native_surface_configuration() {
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    let mut window = video.window("Vulkan surface regression", 64, 64).vulkan().hidden().build().unwrap();
    let mut renderer = VulkanRenderer::new(&window, 64, 64).unwrap();
    for length in [0, 1, 3, 5] {
        assert!(
            matches!(renderer.create_texture(Size{width:1,height:1},Some(&vec![0;length])),Err(TextureError::Image{source:neocogi_platform::render::ImageValidationError::PixelLength{expected:4,actual}}) if actual==length)
        );
    }
    let source = [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255];
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::vulkan::Backend>::new(renderer.core()).unwrap();
    let size = crate::gpu::abi::Size { width: 2, height: 2 };
    let output = renderer.create_render_texture(Size { width: 2, height: 2 }).unwrap();
    let resources = output.recording(&mut gpu);
    let owner = sampled::block(&mut gpu, &resources, crate::gpu::abi::Rect { x: 0, y: 0, width: 2, height: 2 }, size, &source);
    let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    let info = FrameInfo::try_new(Dimensioni::new(2, 2), color(0, 0, 0, 255)).unwrap();
    let mut frame = renderer.texture_frame(info, output).unwrap();
    frame.draw_block(&snapshot).unwrap();
    let first = frame.finish().unwrap().unwrap();
    // A fresh output of exactly the same dimensions cannot accept this snapshot.
    let sibling = renderer.create_render_texture(Size { width: 2, height: 2 }).unwrap();
    let mut rejected = renderer.texture_frame(info, sibling).unwrap();
    let error = rejected.draw_block(&snapshot).unwrap_err();
    assert_eq!(error.status(), crate::gpu::abi::RENDER_E_OWNER);
    assert_eq!(rejected.finish().err(), Some(error));
    {
        // Replace only the upper-right texel. A full clear or an accidental
        // vertical flip would change at least two other values in this pattern.
        let patch = [99, 73, 41, 128];
        let spot = crate::gpu::abi::Rect { x: 1, y: 0, width: 1, height: 1 };
        let output = renderer
            .create_attachments(Size { width: 2, height: 2 }, crate::gpu::blit::load_rgba(first.clone()))
            .unwrap();
        let resources = output.recording(&mut gpu);
        let edit = sampled::block(&mut gpu, &resources, spot, Size { width: 1, height: 1 }, &patch);
        let draw = gpu.block_snapshot(edit.as_com_ref()).unwrap();
        let mut update = renderer.texture_frame(info, output).unwrap();
        update.draw_block(&draw).unwrap();
        let edited = update.finish().unwrap().unwrap();
        let mut expected = source;
        expected[4..8].copy_from_slice(&patch);
        assert_eq!(pixels(&renderer, &edited), expected);
    }
    assert_eq!(pixels(&renderer, &first), source);
    assert_eq!((renderer.context.extent.width, renderer.context.extent.height), (64, 64));
    let output = renderer.create_render_texture(Size { width: 3, height: 1 }).unwrap();
    let next = renderer
        .texture_frame(FrameInfo::try_new(Dimensioni::new(3, 1), color(17, 31, 63, 255)).unwrap(), output)
        .unwrap()
        .finish()
        .unwrap()
        .unwrap();
    assert_eq!(pixels(&renderer, &next), [17, 31, 63, 255].repeat(3));
    assert_eq!(pixels(&renderer, &first), source, "later passes must not mutate earlier snapshots");
    assert!(renderer.create_render_texture(Size { width: 131072, height: 1 }).is_err());
    assert_eq!(pixels(&renderer, &first), source);
    // Abandonment before submission has acquired no swapchain image and must remain recoverable.
    let abandoned = renderer.create_render_texture(Size { width: 3, height: 1 }).unwrap();
    drop(
        renderer
            .texture_frame(FrameInfo::try_new(Dimensioni::new(3, 1), color(0, 0, 0, 255)).unwrap(), abandoned)
            .unwrap(),
    );
    assert!(renderer.ensure_usable().is_ok());
    assert_eq!(pixels(&renderer, &first), source);
    // A normal window frame still uses its own extent, depth attachment, and atlas binding.
    renderer
        .frame(FrameInfo::try_new(Dimensioni::new(64, 64), color(0, 0, 0, 255)).unwrap())
        .unwrap()
        .finish()
        .unwrap();
    assert_eq!(pixels(&renderer, &first), source);
    // The same original WGSL/COM blocks provide an independent native derivative reference.
    for case in derivatives::cases() {
        let output = renderer.create_render_texture(Size { width: 8, height: 8 }).unwrap();
        let resources = output.recording(&mut gpu);
        let owner = derivatives::block(&mut gpu, &resources, &case.source);
        let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
        let info = FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 0, 0, 255)).unwrap();
        let mut frame = renderer.texture_frame(info, output).unwrap();
        frame.draw_block(&snapshot).unwrap();
        let image = frame.finish().unwrap().unwrap();
        let output = pixels(&renderer, &image);
        assert!((i32::from(output[(4 * 8 + 4) * 4]) - i32::from(case.red)).abs() <= 1, "{}", case.name);
    }
    // Optimized aggregate views retain exact bounds, snapshot and helper-return semantics.
    for case in crate::gpu::testing::optimization::cases() {
        let output = renderer.create_render_texture(Size { width: 8, height: 8 }).unwrap();
        let resources = output.recording(&mut gpu);
        let owner = crate::gpu::testing::optimization::block(&mut gpu, &resources, &case);
        let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
        let mut frame = renderer
            .texture_frame(FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 0, 0, 255)).unwrap(), output)
            .unwrap();
        frame.draw_block(&snapshot).unwrap();
        let image = frame.finish().unwrap().unwrap();
        crate::gpu::testing::optimization::assert_pixels(&case, &pixels(&renderer, &image));
    }
    // Exact texel reads use real COM artifacts; GL/Vulkan must preserve explicit zero guards.
    for mut case in sampled::load_cases(&mut gpu) {
        for draw in 0..case.draws() {
            let output = renderer.create_render_texture(Size { width: 8, height: 8 }).unwrap();
            let resources = output.recording(&mut gpu);
            let owner = sampled::load_block(&mut gpu, &resources, &mut case, draw).unwrap();
            let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
            let mut frame = renderer
                .texture_frame(FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 0, 0, 255)).unwrap(), output)
                .unwrap();
            frame.draw_block(&snapshot).unwrap();
            let image = frame.finish().unwrap().unwrap();
            let actual = pixels(&renderer, &image);
            let center = (4 * 8 + 4) * 4;
            case.assert_pixel(&actual[center..center + 4], false);
        }
    }
    // Defined None contents and later updates are observed through real vertex/index fetches.
    let outputs = [(); 3].map(|_| renderer.create_render_texture(Size { width: 8, height: 8 }).unwrap());
    let surfaces = outputs.each_ref().map(|output| output.recording(&mut gpu));
    let cases = sampled::storage_cases_on(&mut gpu, surfaces.each_ref());
    for ((owner, check_pixels), output) in cases.into_iter().zip(outputs) {
        let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
        let mut frame = renderer
            .texture_frame(FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 255, 0, 255)).unwrap(), output)
            .unwrap();
        frame.draw_block(&snapshot).unwrap();
        let image = frame.finish().unwrap().unwrap();
        check_pixels(&pixels(&renderer, &image));
    }
    {
        let output = renderer.create_render_texture(Size { width: 8, height: 8 }).unwrap();
        let resources = output.recording(&mut gpu);
        let owner = sampled::primitive_block(&mut gpu, &resources, true);
        let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
        let mut frame = renderer
            .texture_frame(FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 255, 0, 255)).unwrap(), output)
            .unwrap();
        frame.draw_block(&snapshot).unwrap();
        let image = frame.finish().unwrap().unwrap();
        sampled::assert_primitive_pixels(&pixels(&renderer, &image), true);
        let output = renderer.create_render_texture(Size { width: 8, height: 8 }).unwrap();
        let resources = output.recording(&mut gpu);
        if let Some(owner) = sampled::point_block(&mut gpu, &resources) {
            let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
            let mut frame = renderer
                .texture_frame(FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 0, 0, 255)).unwrap(), output)
                .unwrap();
            frame.draw_block(&snapshot).unwrap();
            let image = frame.finish().unwrap().unwrap();
            sampled::assert_point_pixels(&pixels(&renderer, &image), false);
        }
    }
    let output = renderer.create_render_texture(Size { width: 8, height: 8 }).unwrap();
    let resources = output.recording(&mut gpu);
    let empty = sampled::block_initial(
        &mut gpu,
        &resources,
        crate::gpu::abi::Rect { x: 0, y: 0, width: 8, height: 8 },
        Size { width: 2, height: 2 },
        None,
    );
    let snapshot = gpu.block_snapshot(empty.as_com_ref()).unwrap();
    let mut frame = renderer
        .texture_frame(FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 255, 0, 255)).unwrap(), output)
        .unwrap();
    frame.draw_block(&snapshot).unwrap();
    let image = frame.finish().unwrap().unwrap();
    assert_eq!(pixels(&renderer, &image), [0; 8 * 8 * 4]);
    // Real native window presentation must survive resize/recreation after private outputs.
    for (width, height) in [(96, 80), (64, 64)] {
        window.set_size(width, height).unwrap();
        renderer
            .frame(FrameInfo::try_new(Dimensioni::new(width as i32, height as i32), color(9, 11, 13, 255)).unwrap())
            .unwrap()
            .finish()
            .unwrap();
        assert_eq!(pixels(&renderer, &first), source, "presentation/resize mutated a retained output");
        assert_eq!((renderer.context.extent.width, renderer.context.extent.height), (width, height));
    }
}

use crate::gpu::derivative_fixture as derivatives;

/// Real partial generations remain destructible, and no native entry reuses them.
/// Injection returns ordinary errors at production stages rather than provoking driver OOM.
#[test]
#[ignore = "requires an SDL native display and Vulkan adapter"]
fn swapchain_rebuild_restores_the_previous_phase_or_disables_native_work() {
    use crate::gpu::{abi::*, source::Bytes};
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    let window = video.window("Vulkan reconstruction lifecycle", 64, 64).vulkan().hidden().build().unwrap();
    assert!(VulkanRenderer::new(&window, 0, 64).is_err());
    assert!(VulkanRenderer::new(&window, 64, 0).is_err());
    let info = FrameInfo::try_new(Dimensioni::new(64, 64), color(0, 0, 0, 255)).unwrap();
    let mut points = vec![
        RebuildPoint::WaitIdle,
        RebuildPoint::Teardown,
        RebuildPoint::Swapchain,
        RebuildPoint::RenderPass,
        RebuildPoint::Commands,
    ];
    for index in 0..2 {
        points.extend([
            RebuildPoint::PresentSemaphore(index),
            RebuildPoint::View(index),
            RebuildPoint::Depth(index),
            RebuildPoint::Framebuffer(index),
        ]);
    }
    // Rebuild after an acquire error has no token: successful recovery returns the
    // established transient error, then allows a real acquisition/submission retry.
    {
        let mut renderer = VulkanRenderer::new(&window, 64, 64).unwrap();
        assert!(
            renderer
                .context
                .recover_acquisition()
                .err()
                .unwrap()
                .to_string()
                .contains("changed during frame acquisition")
        );
        assert_eq!(renderer.context.presentation, PresentationState::Ready);
        renderer.frame(info).unwrap().finish().unwrap();
        // Runtime minimization does not destroy an already complete generation.
        let caps = renderer.context.surface.capabilities().unwrap();
        let old_generation = renderer.context.swapchain;
        renderer.context.recreate_selected(caps, vk::Extent2D { width: 0, height: 0 }).unwrap();
        assert_eq!(renderer.context.swapchain, old_generation);
        renderer.frame(info).unwrap().finish().unwrap();
        // A real successful post-present reconstruction restores Acquired until finish.
        renderer.context.force_suboptimal = true;
        renderer.frame(info).unwrap().finish().unwrap();
        assert_eq!(renderer.context.presentation, PresentationState::Ready);
    }
    for point in points {
        // The display's ordinary swapchain has at least two images; the prefix
        // cases exercise the successful first owner as well as a later failure.
        for entry in 0..3 {
            let mut renderer = VulkanRenderer::new(&window, 64, 64).unwrap();
            let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::vulkan::Backend>::new(renderer.core()).unwrap();
            let resources = gpu.framebuffer().unwrap();
            let root = Rect { x: 0, y: 0, width: 64, height: 64 };
            let owner = sampled::block(&mut gpu, &resources, root, Size { width: 1, height: 1 }, &[255; 4]);
            let block = gpu.block_snapshot(owner.as_com_ref()).unwrap();
            let image = gpu
                .create_texture(
                    GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static),
                    neocogi_com_sdk::ComOption::Some(Bytes::source(vec![255; 4]).as_com_ref()),
                )
                .into_result()
                .unwrap();
            let snapshot = gpu.texture_snapshot(image.as_com_ref()).unwrap();
            assert!(renderer.context.swapchain_images.len() >= 2);
            let output = renderer.create_render_texture(Size { width: 2, height: 2 }).unwrap();
            renderer.context.rebuild_failure = Some(point);
            let error = match entry {
                0 => {
                    renderer.context.reconfigure = true;
                    renderer.frame(info).err().unwrap().to_string()
                }
                1 => renderer.context.recover_acquisition().err().unwrap().to_string(),
                _ => {
                    renderer.context.force_suboptimal = true;
                    renderer.frame(info).unwrap().finish().err().unwrap().to_string()
                }
            };
            assert!(error.contains("injected swapchain reconstruction"), "entry={entry} point={point:?}: {error}");
            assert_eq!(renderer.context.presentation, PresentationState::Unavailable);
            assert!(renderer.lower_native(&block, false).is_err());
            assert!(renderer.lower_native(&block, true).is_err());
            assert!(renderer.prepare_texture(snapshot.clone()).is_err());
            let before = renderer.context.core.live_allocations();
            // Same-size empty and caller retries must reject before acquisition,
            // pipeline work, output creation or indexing incomplete command arrays.
            assert!(renderer.frame(info).is_err());
            assert!(renderer.create_texture(Size { width: 1, height: 1 }, Some(&[255; 4])).is_err());
            assert!(renderer.create_render_texture(Size { width: 2, height: 2 }).is_err());
            assert_eq!(renderer.context.core.live_allocations(), before);
            let pixels = Rc::downgrade(&output.state.image);
            assert!(
                renderer
                    .texture_frame(FrameInfo::try_new(Dimensioni::new(2, 2), color(0, 0, 0, 255)).unwrap(), output)
                    .is_err()
            );
            // The image expires even on rejection. The native charge follows
            // the deferred deletion, independent of swapchain health.
            assert!(pixels.upgrade().is_none());
            assert_eq!(renderer.context.core.live_allocations(), before);
            renderer.drain_deletions().unwrap();
            assert_eq!(renderer.context.core.live_allocations(), before - 1);
            let core = renderer.context.core.clone();
            // Normal Drop waits idle and releases the real partial generation.
            drop((renderer, gpu, resources, owner, block, image, snapshot));
            assert_eq!(core.live_allocations(), 0, "partial generation leaked at {point:?}, entry={entry}");
        }
    }
}

/// Surface order alone must not select a format the contract cannot name.
#[test]
fn explicit_presentation_skips_unrepresentable_formats() {
    let unknown = vk::SurfaceFormatKHR::default().format(vk::Format::B10G11R11_UFLOAT_PACK32);
    let known = vk::SurfaceFormatKHR::default().format(vk::Format::R16G16B16A16_SFLOAT);
    assert!(VulkanContext::choose_surface_format(&[unknown]).is_err());
    assert_eq!(
        VulkanContext::choose_surface_format(&[unknown, known]).unwrap().format.as_raw(),
        known.format.as_raw()
    );
}

/// One graphics ring covers every target. An abandoned receipt cannot
/// make a slot available, and a late receipt never waits on the next use.
#[test]
#[ignore = "requires a native Vulkan surface"]
fn offscreen_pressure_preserves_both_graphics_slots_before_window_admission() {
    use crate::gpu::native::Fence;
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|e| e.into_inner());
    let _scope = WindowScope::start();
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    let window = video.window("Shared graphics slots", 64, 64).vulkan().hidden().build().unwrap();
    let mut renderer = VulkanRenderer::new(&window, 64, 64).unwrap();
    let account = crate::gpu::budget::Account::new(Default::default()).unwrap();
    let size = Size { width: 2, height: 2 };
    let frame = |width, height| FrameInfo::try_new(Dimensioni::new(width, height), color(123, 45, 67, 255)).unwrap();
    let submit = |r: &mut VulkanRenderer, window, delivery| {
        let mut list = ChargedList::new(&account, 2).unwrap();
        let output = r.create_render_texture(size).unwrap();
        let image = Rc::downgrade(&output.state.image);
        list.items.push(Prepared::direct(frame(2, 2), Some(output), Vec::new()));
        if window {
            let extent = r.drawable_size().unwrap();
            r.prepare_window(extent).unwrap();
            list.items.push(Prepared::direct(frame(extent.width, extent.height), None, Vec::new()));
        }
        (image, r.render_batch(list, &[], None, delivery))
    };
    WINDOW_PROBE.with_borrow_mut(|p| p.as_mut().unwrap().defer_retirement = true);
    let (a, Issue::Submitted(mut old)) = submit(&mut renderer, false, Delivery::Receipt) else {
        panic!("first slot")
    };
    let (b, Issue::Submitted(dropped)) = submit(&mut renderer, false, Delivery::Receipt) else {
        panic!("second slot")
    };
    drop(dropped);
    for window in [false, true] {
        let (c, Issue::Rejected(error)) = submit(&mut renderer, window, Delivery::Receipt) else {
            panic!("slot admission")
        };
        assert_eq!(error.status, RENDER_E_BUSY);
        assert!(c.upgrade().is_none());
    }
    WINDOW_PROBE.with_borrow_mut(|p| p.as_mut().unwrap().fail_before_acquire = true);
    let (_, Issue::Rejected(error)) = submit(&mut renderer, true, Delivery::Synchronous) else {
        panic!("wait failure")
    };
    assert!(error.to_string().contains("observe graphics completion"));
    assert!(a.upgrade().is_some() && b.upgrade().is_some());
    WINDOW_PROBE.with_borrow(|p| {
        let p = p.as_ref().unwrap();
        assert_eq!((p.graphics_submits, p.acquires), (2, 0));
    });
    let (_, Issue::Submitted(_)) = submit(&mut renderer, true, Delivery::Synchronous) else {
        panic!("retry after observation")
    };
    assert!(a.upgrade().is_none() && b.upgrade().is_some());
    assert!(old.wait(0).unwrap());
    WINDOW_PROBE.with_borrow_mut(|p| p.as_mut().unwrap().defer_retirement = false);
    renderer.context.core.wait_idle();
    renderer.maintain().unwrap();
    assert!(b.upgrade().is_none());
    assert_eq!(account.pending_bytes(), 0);
    WINDOW_PROBE.with_borrow(|p| {
        let p = p.as_ref().unwrap();
        assert_eq!((p.graphics_submits, p.acquires), (3, 1));
    });
}

/// A caught unwind can leave the primary command buffer recording even
/// without a window acquisition. Neither kind of target can reuse it.
#[test]
#[ignore = "requires a native Vulkan surface"]
fn recording_unwind_disables_all_graphics() {
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|e| e.into_inner());
    let _scope = WindowScope::start();
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    let window = video.window("Recording unwind", 64, 64).vulkan().hidden().build().unwrap();
    for onscreen in [false, true] {
        let mut renderer = VulkanRenderer::new(&window, 64, 64).unwrap();
        let extent = renderer.drawable_size().unwrap();
        let info = FrameInfo::try_new(Dimensioni::new(extent.width, extent.height), color(0, 0, 0, 255)).unwrap();
        let first = renderer.create_render_texture(extent).unwrap();
        let second = renderer.create_render_texture(extent).unwrap();
        let frame = if onscreen {
            renderer.frame(info)
        } else {
            renderer.texture_frame(info, first)
        }
        .unwrap();
        WINDOW_PROBE.with_borrow_mut(|p| p.as_mut().unwrap().panic_recording = true);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = frame.finish();
        }));
        assert!(result.is_err());
        assert_eq!(renderer.context.presentation, PresentationState::Unavailable);
        assert!(renderer.frame(info).is_err());
        assert!(renderer.texture_frame(info, second).is_err());
        WINDOW_PROBE.with_borrow(|p| {
            let p = p.as_ref().unwrap();
            assert!(!p.panic_recording);
            assert_eq!((p.graphics_submits, p.acquires), (0, usize::from(onscreen)));
        });
    }
}

/// A later loss is terminal even if the first slot had a recoverable
/// observation error. All native owners remain pinned through shutdown.
#[test]
#[ignore = "requires a native Vulkan surface"]
fn earlier_observation_error_does_not_mask_device_loss() {
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|e| e.into_inner());
    let _scope = WindowScope::start();
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    let window = video.window("Two observation errors", 64, 64).vulkan().hidden().build().unwrap();
    let mut renderer = VulkanRenderer::new(&window, 64, 64).unwrap();
    let account = crate::gpu::budget::Account::new(Default::default()).unwrap();
    WINDOW_PROBE.with_borrow_mut(|p| p.as_mut().unwrap().defer_retirement = true);
    let mut images = Vec::new();
    let info = FrameInfo::try_new(Dimensioni::new(2, 2), color(0, 0, 0, 255)).unwrap();
    for _ in 0..SLOTS {
        let mut list = ChargedList::new(&account, 1).unwrap();
        let output = renderer.create_render_texture(Size { width: 2, height: 2 }).unwrap();
        images.push(Rc::downgrade(&output.state.image));
        list.items.push(Prepared::direct(info, Some(output), Vec::new()));
        assert!(matches!(renderer.render_batch(list, &[], None, Delivery::Receipt), Issue::Submitted(_)));
    }
    WINDOW_PROBE.with_borrow_mut(|p| {
        p.as_mut()
            .unwrap()
            .observations
            .extend([vk::Result::ERROR_OUT_OF_HOST_MEMORY, vk::Result::ERROR_DEVICE_LOST]);
    });
    let error = renderer.generic.collect().unwrap_err();
    assert!(error.contains("ERROR_OUT_OF_HOST_MEMORY"), "{error}");
    assert!(renderer.context.core.check().is_err());
    assert!(renderer.select_slot(Delivery::Receipt).is_err());
    assert!(images.iter().all(|i| i.upgrade().is_some()));
    renderer.shutdown();
    assert!(images.iter().all(|i| i.upgrade().is_none()));
    assert_eq!(account.pending_bytes(), 0);
}
