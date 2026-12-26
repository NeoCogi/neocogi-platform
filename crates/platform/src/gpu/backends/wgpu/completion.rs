//! Queue indices identify individual submissions even when later frames are in flight.
use super::Core;
use crate::gpu::native::Fence;
use std::{rc::Rc, time::Duration};

/// A point on the device's single ordered queue.
pub(crate) struct CompletionFence {
    /// Device that issued the submission index.
    core: Rc<Core>,
    /// Empty submission following all earlier commands and buffered queue writes.
    index: wgpu::SubmissionIndex,
}
impl CompletionFence {
    /// A failed submit can also consume pending uploads. Invalidate the physical owner.
    pub(crate) fn insert(core: Rc<Core>) -> Result<Self, String> {
        let index = core.scoped(|| Ok(core.queue.submit([]))).inspect_err(|_| core.fail_submission())?;
        Ok(Self { core, index })
    }
}
impl Fence for CompletionFence {
    fn wait(&mut self, timeout_ns: u64) -> Result<bool, String> {
        self.core.check()?;
        let result = self.core.device.poll(wgpu::PollType::Wait {
            submission_index: Some(self.index.clone()),
            timeout: Some(Duration::from_nanos(timeout_ns)),
        });
        // Poll dispatches callbacks, including asynchronous device loss.
        self.core.check()?;
        match result {
            Ok(status) => Ok(status.wait_finished()),
            Err(wgpu::PollError::Timeout) => Ok(false),
            Err(error) => Err(error.to_string()),
        }
    }
    fn wait_gpu(&self) -> Result<(), String> {
        // wgpu orders resource use and transitions on this single queue.
        self.core.check()
    }
}
