//! A fresh occlusion pool per pass needs only Vulkan 1.1 commands.
//! Boolean visibility has no dependency on precise sample counts.
use super::Core;
use ash::vk;
use std::rc::Rc;

/// Prepared command owners retain this pool until native retirement, including
/// command submission failures whose completion cannot yet be proven.
pub(crate) struct QueryPool {
    /// Device that allocated the pool.
    core: Rc<Core>,
    /// Slots are assigned once and never recycled.
    pub(super) raw: vk::QueryPool,
    /// Number of active draw segments in this pass.
    count: u32,
    /// Per-execution vertex capture streams and optional counters.
    pub(super) feedback: super::generic::feedback::Buffers,
    /// One native allocation charge per contributing resource group occurrence.
    _storage: Vec<crate::gpu::budget::ByteCharge>,
}
impl QueryPool {
    /// Create the whole set before acquiring any swapchain image.
    pub(crate) fn new(
        core: Rc<Core>,
        count: u32,
        storage: Vec<crate::gpu::budget::ByteCharge>,
        batch: crate::gpu::feedback::Batch,
    ) -> Result<Rc<Self>, String> {
        core.check()?;
        let feedback = super::generic::feedback::Buffers::new(core.clone(), batch)?;
        if count == 0 {
            return Ok(Rc::new(Self {
                core,
                raw: vk::QueryPool::null(),
                count,
                feedback,
                _storage: storage,
            }));
        }
        let info = vk::QueryPoolCreateInfo::default().query_type(vk::QueryType::OCCLUSION).query_count(count);
        // SAFETY: a live logical device, a positive count and no custom allocator.
        let raw = unsafe { core.device.create_query_pool(&info, None) }.map_err(|e| core.failure("create occlusion queries", e))?;
        Ok(Rc::new(Self {
            core,
            raw,
            count,
            feedback,
            _storage: storage,
        }))
    }
    /// SAFETY: command must be recording outside a pass on this graphics device.
    /// The only reset precedes every use, including the first acquired frame.
    pub(super) unsafe fn reset(&self, command: vk::CommandBuffer) {
        // SAFETY: forwarded recording precondition and the exact allocation range.
        unsafe {
            if self.count != 0 {
                self.core.device.cmd_reset_query_pool(command, self.raw, 0, self.count);
            }
            self.feedback.reset(command);
        }
    }
}
impl crate::gpu::query::Reader for QueryPool {
    fn bytes_per_slot() -> usize {
        0
    }
    fn read_feedback(&self, outputs: &mut [crate::gpu::feedback::Output]) -> Result<bool, String> {
        self.feedback.read(outputs)
    }
    fn read(&self, words: &mut [u64]) -> Result<bool, String> {
        self.core.check()?;
        if words.is_empty() {
            return Ok(true);
        }
        // SAFETY: every slot ended in this submitted pass, the queue fence
        // signalled, and the output has one aligned 64-bit word per slot.
        match unsafe { self.core.device.get_query_pool_results(self.raw, 0, words, vk::QueryResultFlags::TYPE_64) } {
            Ok(()) => Ok(true),
            Err(vk::Result::NOT_READY) => Ok(false),
            Err(e) => Err(self.core.failure("read occlusion results", e)),
        }
    }
}
impl Drop for QueryPool {
    fn drop(&mut self) {
        // SAFETY: the submitted commands retain the pool through retirement.
        unsafe { self.core.device.destroy_query_pool(self.raw, None) };
    }
}
