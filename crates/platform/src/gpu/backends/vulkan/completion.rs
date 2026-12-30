//! A host fence and a queue dependency independent of recycled frame fences.
use crate::gpu::native::IssueState;
use super::{Core, Image, generic::readback::Readback};
use crate::gpu::readback::PixelRead;
use crate::gpu::native::Fence;
use ash::vk;
use std::rc::Rc;

/// The same submit both signals and consumes a private binary semaphore.
/// This orders later work even on implementations that overlap queue batches.
pub(crate) struct CompletionFence {
    /// Exact logical device and graphics queue.
    core: Rc<Core>,
    /// Last batch completion, observable any number of times.
    fence: vk::Fence,
    /// A slot belongs to the context. The executor drops its generation
    /// only after observing completion and before the next reset. An empty
    /// weak pointer also represents already-waited offscreen work.
    generation: Option<std::rc::Weak<()>>,
    /// Single signal and wait, both covered by the fence.
    dependency: vk::Semaphore,
    /// Destruction needs an idle fallback only for outstanding work.
    may_be_in_use: bool,
    /// Optional copy command and staging retained through the same proof.
    pixels: Option<Rc<Readback>>,
}
impl CompletionFence {
    /// Observe this specific use of a context slot, never a later reuse.
    pub(super) fn slot(core: Rc<Core>, fence: vk::Fence, generation: std::rc::Weak<()>, pixels: Option<Rc<Readback>>) -> Self {
        Self {
            core,
            fence,
            generation: Some(generation),
            pixels,
            dependency: vk::Semaphore::null(),
            may_be_in_use: true,
        }
    }
    /// Both batches are accepted together. No other code can reset or reuse these handles.
    pub(crate) fn insert(core: Rc<Core>, state: &mut IssueState) -> Result<Self, String> {
        Self::submit(core, None, state, Ok)
    }
    /// Signal the same completion primitive after the pixel copy.
    pub(crate) fn read_pixels(core: Rc<Core>, image: &Image, read: PixelRead, state: &mut IssueState) -> Result<Self, String> {
        let pixels = Readback::record(&core, image, read)?;
        Self::submit(core, Some(pixels), state, Ok)
    }
    /// Tests can inject an observation error after the real Vulkan call.
    pub(super) fn submit(
        core: Rc<Core>,
        pixels: Option<Readback>,
        state: &mut IssueState,
        observe: impl FnOnce(()) -> Result<(), vk::Result>,
    ) -> Result<Self, String> {
        ReservedFence::new(core)?.issue(pixels.map(Rc::new), state, observe)
    }
}

/// Own both synchronization objects before acquisition. Only an issued
/// fence implements the device completion interface.
pub(super) struct ReservedFence(CompletionFence);
impl ReservedFence {
    /// Reserve every fallible synchronization allocation before recording.
    pub(super) fn new(core: Rc<Core>) -> Result<Self, String> {
        core.check()?;
        // SAFETY: the device is live and no custom allocator is used. The guard
        // owns every successfully created handle, including on partial failure.
        unsafe {
            let fence = core
                .device
                .create_fence(&vk::FenceCreateInfo::default(), None)
                .map_err(|e| core.failure("create completion fence", e))?;
            let mut proof = CompletionFence {
                core,
                fence,
                dependency: vk::Semaphore::null(),
                may_be_in_use: false,
                generation: None,
                pixels: None,
            };
            let core = &proof.core;
            proof.dependency = core
                .device
                .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)
                .map_err(|e| core.failure("create completion semaphore", e))?;
            Ok(Self(proof))
        }
    }

    /// The window copy is already in the frame's graphics submission.
    /// An offscreen read supplies a separate private command buffer here.
    pub(super) fn issue(
        self,
        pixels: Option<Rc<Readback>>,
        state: &mut IssueState,
        observe: impl FnOnce(()) -> Result<(), vk::Result>,
    ) -> Result<CompletionFence, String> {
        let mut proof = self.0;
        proof.pixels = pixels;
        let core = &proof.core;
        core.check()?;
        // SAFETY: the core owns this queue and both reserved handles.
        // Only the standalone read supplies a pending command buffer.
        unsafe {
            let semaphore = [proof.dependency];
            let stages = [vk::PipelineStageFlags::ALL_COMMANDS];
            let command = proof.pixels.as_ref().and_then(|p| p.command());
            let batches = [
                vk::SubmitInfo::default().command_buffers(command.as_slice()).signal_semaphores(&semaphore),
                vk::SubmitInfo::default().wait_semaphores(&semaphore).wait_dst_stage_mask(&stages),
            ];
            // Exclusive device access serializes host queue submissions. The
            // semaphore is signalled exactly once before its unique wait.
            // An error can leave queue ownership uncertain. Arm the idle
            // fallback before calling Vulkan, including on rejected receipts.
            state.begin();
            proof.may_be_in_use = true;
            #[cfg(feature = "test-support")]
            crate::gpu::testing::submitting();
            core.device
                .queue_submit(core.queue, &batches, proof.fence)
                .and_then(observe)
                .map_err(|e| core.failure("submit completion fence", e))?;
            Ok(proof)
        }
    }
}
impl Fence for CompletionFence {
    fn resolve_pixels(&mut self, bytes: &mut [u8]) -> Result<(), String> {
        if self.may_be_in_use {
            return Err("Vulkan pixel staging still in use".into());
        }
        self.pixels.as_ref().ok_or("missing Vulkan pixel copy")?.resolve(bytes)
    }
    fn wait(&mut self, timeout_ns: u64) -> Result<bool, String> {
        self.core.check()?;
        if self.generation.as_ref().is_some_and(|owner| owner.strong_count() == 0) {
            self.may_be_in_use = false;
            return Ok(true);
        }
        // SAFETY: no concurrent reset, destruction or reuse of this submitted fence.
        match unsafe { self.core.device.wait_for_fences(&[self.fence], true, timeout_ns) } {
            Ok(()) => {
                self.may_be_in_use = false;
                Ok(true)
            }
            Err(vk::Result::TIMEOUT) => Ok(false),
            Err(e) => Err(self.core.failure("wait for completion fence", e)),
        }
    }
    fn wait_gpu(&self) -> Result<(), String> {
        // The ALL_COMMANDS wait is already queued ahead of subsequent graphics work.
        self.core.check()
    }
}
impl Drop for CompletionFence {
    fn drop(&mut self) {
        if self.generation.is_some() {
            return;
        }
        if self.may_be_in_use {
            self.core.wait_idle();
        }
        // SAFETY: never submitted, completed, or quiesced on shutdown. Vulkan
        // permits a null semaphore after a failed create.
        unsafe {
            self.core.device.destroy_semaphore(self.dependency, None);
            self.core.device.destroy_fence(self.fence, None);
        }
    }
}
