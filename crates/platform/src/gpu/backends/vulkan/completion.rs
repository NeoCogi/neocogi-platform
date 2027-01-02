//! Host completion proofs are independent of recycled frame fences.
use crate::gpu::{
    native::{Fence, IssueState},
    readback::PixelRead,
};
use super::{
    Core, Image,
    renderer::{Executor, readback::Readback},
};
use ash::vk;
use std::{
    cell::Cell,
    rc::{Rc, Weak},
};

/// Only the slot owner resets a graphics fence. A standalone submit
/// owns both synchronization primitives until complete or final shutdown.
enum Proof {
    Slot {
        core: Rc<Core>,
        fence: vk::Fence,
        generation: Weak<()>,
        pixels: Option<Rc<Readback>>,
    },
    Independent(Rc<Independent>, Weak<Pending>),
}

/// The receipt can observe the exact queue use repeatedly.
pub(crate) struct CompletionFence {
    proof: Proof,
    complete: bool,
}

/// The executor and the independent receipt may each discover completion.
/// Only this list is shared. A receipt has no path to queue submission.
/// Entries are installed before queue access. No borrow spans submission,
/// the caller's wait, pixel delivery or an application callback.
pub(super) type Pending = std::cell::RefCell<Vec<Rc<Independent>>>;

/// Held by the executor before queue access. Receipt failure or public
/// abandonment cannot destroy a submitted command, source or semaphore.
pub(super) struct Independent {
    core: Rc<Core>,
    fence: vk::Fence,
    dependency: vk::Semaphore,
    pixels: Option<Rc<Readback>>,
    source: Option<Rc<Image>>,
    /// A standalone GPU copy keeps both allocations even after an uncertain submit.
    copy: Option<super::renderer::copy::DeviceCopy>,
    /// Set after the driver and its error observer both accepted the submit.
    issued: Cell<bool>,
}

impl Independent {
    /// The vector is in queue submission order. A successful later marker
    /// waits at ALL_COMMANDS behind preceding work on this same queue. In
    /// particular, this is how a fallback marker retires a failed private
    /// read alongside its staging allocation. Never poll an uncertain fence or
    /// let an *earlier* completion authorize reuse of a later allocation.
    pub(super) fn collect(pending: &Pending, observed: Option<&Rc<Self>>) {
        let mut proofs = pending.borrow_mut();
        // Prune after a successful caller wait. Only maintenance polls abandoned native fences.
        let mut covered = false;
        for index in (0..proofs.len()).rev() {
            let proof = &proofs[index];
            let remove = if proof.issued.get() {
                let done = match observed {
                    Some(current) => Rc::ptr_eq(current, proof),
                    None => Self::abandoned_and_done(proof),
                };
                covered |= done;
                done
            } else {
                covered
            };
            if remove {
                proofs.remove(index);
            }
        }
    }

    /// Live receipts use their own proof. Abandonment can only release a
    /// known submission after completion on its own never-reset fence.
    fn abandoned_and_done(proof: &Rc<Self>) -> bool {
        if Rc::strong_count(proof) != 1 || proof.core.check().is_err() {
            return false;
        }
        // SAFETY: This executor owns this independent, never-reset fence.
        match unsafe { proof.core.device.get_fence_status(proof.fence) } {
            Ok(done) => done,
            Err(error) => {
                proof.core.failure("observe abandoned Vulkan marker", error);
                false
            }
        }
    }
}
impl Drop for Independent {
    fn drop(&mut self) {
        // SAFETY: Never submitted, proven complete or released after device
        // idle/loss. Vulkan permits a null semaphore on partial creation.
        unsafe {
            self.core.device.destroy_semaphore(self.dependency, None);
            self.core.device.destroy_fence(self.fence, None);
        }
    }
}

impl CompletionFence {
    /// Observe one specific use of the context slot. An empty weak owner
    /// also represents a completed synchronous offscreen pass.
    pub(super) fn slot(core: Rc<Core>, fence: vk::Fence, generation: Weak<()>, pixels: Option<Rc<Readback>>) -> Self {
        Self {
            proof: Proof::Slot { core, fence, generation, pixels },
            complete: false,
        }
    }
    /// Both batches are accepted together. No other code can reset their handles.
    pub(super) fn insert(executor: &mut Executor, state: &mut IssueState) -> Result<Self, String> {
        ReservedFence::new(executor)?.issue(executor, None, state, Ok)
    }
    /// Signal after the copy. Retain even a failed standalone source independently.
    pub(super) fn read_pixels(executor: &mut Executor, image: &Rc<Image>, read: PixelRead, state: &mut IssueState) -> Result<Self, String> {
        let mut reservation = ReservedFence::new(executor)?;
        let pixels = Readback::record(&executor.core, image, read)?;
        Rc::get_mut(&mut reservation.0).expect("private unissued proof").source = Some(image.clone());
        reservation.issue(executor, Some(Rc::new(pixels)), state, Ok)
    }

    fn core(&self) -> &Core {
        match &self.proof {
            Proof::Slot { core, .. } => core,
            Proof::Independent(owner, _) => &owner.core,
        }
    }
}

/// Reserve synchronization before acquisition. Dropping this value has no
/// queue effect, and an unissued allocation never requires a device wait.
pub(super) struct ReservedFence(Rc<Independent>);
impl ReservedFence {
    /// Guard every successful handle, including on partial construction.
    pub(super) fn new(executor: &mut Executor) -> Result<Self, String> {
        if executor.unusable() {
            return Err("Vulkan executor is unavailable".into());
        }
        Independent::collect(&executor.proofs, None);
        executor.proofs.borrow_mut().try_reserve(1).map_err(|error| error.to_string())?;
        let core = &executor.core;
        core.check()?;
        // SAFETY: The device is live and no custom allocator is used.
        unsafe {
            let fence = core
                .device
                .create_fence(&vk::FenceCreateInfo::default(), None)
                .map_err(|e| core.failure("create completion fence", e))?;
            let mut proof = Independent {
                core: core.clone(),
                fence,
                dependency: vk::Semaphore::null(),
                pixels: None,
                source: None,
                copy: None,
                issued: Cell::new(false),
            };
            proof.dependency = core
                .device
                .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)
                .map_err(|e| core.failure("create completion semaphore", e))?;
            Ok(Self(Rc::new(proof)))
        }
    }

    /// Arm the command and both resources before the first possible queue call.
    pub(super) fn copy(mut self, executor: &mut Executor, copy: super::renderer::copy::DeviceCopy, state: &mut IssueState) -> Result<CompletionFence, String> {
        Rc::get_mut(&mut self.0).expect("private unissued proof").copy = Some(copy);
        self.issue(executor, None, state, Ok)
    }

    /// A standalone read supplies a command. A window copy was recorded
    /// in the graphics submission and requires only the following marker.
    pub(super) fn issue(
        mut self,
        executor: &mut Executor,
        pixels: Option<Rc<Readback>>,
        state: &mut IssueState,
        observe: impl FnOnce(()) -> Result<(), vk::Result>,
    ) -> Result<CompletionFence, String> {
        if executor.unusable() || !Rc::ptr_eq(&executor.core, &self.0.core) {
            return Err("incompatible Vulkan execution owner".into());
        }
        Rc::get_mut(&mut self.0).expect("private unissued proof").pixels = pixels;
        let proof = self.0;
        let core = &proof.core;
        let semaphore = [proof.dependency];
        let stages = [vk::PipelineStageFlags::ALL_COMMANDS];
        let command = proof.pixels.as_ref().and_then(|p| p.command()).or_else(|| proof.copy.as_ref().map(|copy| copy.command()));
        let batches = [
            vk::SubmitInfo::default().command_buffers(command.as_slice()).signal_semaphores(&semaphore),
            vk::SubmitInfo::default().wait_semaphores(&semaphore).wait_dst_stage_mask(&stages),
        ];
        {
            let mut proofs = executor.proofs.borrow_mut();
            if proofs.len() == proofs.capacity() {
                return Err("missing reserved Vulkan marker capacity".into());
            }
            proofs.push(proof.clone());
        }
        state.begin();
        #[cfg(feature = "test-support")]
        crate::gpu::testing::submitting();
        // SAFETY: Exclusive execution serializes queue access. The executor
        // owns the binary semaphore through its unique signal and wait.
        unsafe { core.device.queue_submit(executor.queue, &batches, proof.fence) }
            .and_then(observe)
            .map_err(|e| core.failure("submit completion fence", e))?;
        proof.issued.set(true);
        Ok(CompletionFence {
            proof: Proof::Independent(proof, Rc::downgrade(&executor.proofs)),
            complete: false,
        })
    }
}
impl Fence for CompletionFence {
    fn resolve_pixels(&mut self, bytes: &mut [u8]) -> Result<(), String> {
        if !self.complete {
            return Err("Vulkan pixel staging still in use".into());
        }
        let pixels = match &self.proof {
            Proof::Slot { pixels, .. } => pixels,
            Proof::Independent(proof, _) => &proof.pixels,
        };
        pixels.as_ref().ok_or("missing Vulkan pixel copy")?.resolve(bytes)
    }
    fn wait(&mut self, timeout_ns: u64) -> Result<bool, String> {
        self.core().check()?;
        if self.complete {
            return Ok(true);
        }
        let fence = match &self.proof {
            Proof::Slot { generation, .. } if generation.strong_count() == 0 => {
                self.complete = true;
                return Ok(true);
            }
            Proof::Slot { fence, .. } => *fence,
            Proof::Independent(proof, _) => proof.fence,
        };
        // SAFETY: The slot owner or independent proof keeps this fence live.
        match unsafe { self.core().device.wait_for_fences(&[fence], true, timeout_ns) } {
            Ok(()) => {
                self.complete = true;
                if let Proof::Independent(proof, pending) = &self.proof
                    && let Some(pending) = pending.upgrade()
                {
                    Independent::collect(&pending, Some(proof));
                }
                Ok(true)
            }
            Err(vk::Result::TIMEOUT) => Ok(false),
            Err(e) => Err(self.core().failure("wait for completion fence", e)),
        }
    }
    fn wait_gpu(&self) -> Result<(), String> {
        self.core().check()
    }
}
