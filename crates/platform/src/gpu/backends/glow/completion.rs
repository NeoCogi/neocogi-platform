//! Fence ownership stays tied to the originating context generation.
use super::Core;
use crate::gpu::native::Fence;
use glow::HasContext;
use std::rc::Rc;

/// An independent GL sync object covering all earlier commands on this context.
pub(crate) struct CompletionFence {
    /// Retains the exact dispatch table and context.
    core: Rc<Core>,
    /// Never exposed to clients or shared with frame retirement.
    sync: glow::Fence,
}
impl CompletionFence {
    /// Flush even if the application will issue no more draws before polling.
    pub(crate) fn insert(core: Rc<Core>) -> Result<Self, String> {
        core.current()?;
        // SAFETY: commands target the selected, live owner. A successful sync
        // immediately has a destructor even if flush reports an error.
        unsafe {
            let sync = core.dispatch().fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0)?;
            let fence = Self { core, sync };
            fence.core.dispatch().flush();
            fence.core.check_error("insert completion fence")?;
            Ok(fence)
        }
    }
}
impl Fence for CompletionFence {
    fn wait(&mut self, mut timeout_ns: u64) -> Result<bool, String> {
        self.core.current()?;
        loop {
            // glow exposes a signed 32-bit timeout. Split large waits, never truncate or wrap.
            let chunk = timeout_ns.min(i32::MAX as u64) as i32;
            // SAFETY: the selected context owns this live sync. WebGL reaches here only with zero.
            let status = unsafe { self.core.dispatch().client_wait_sync(self.sync, 0, chunk) };
            self.core.check_error("wait for completion fence")?;
            match status {
                glow::ALREADY_SIGNALED | glow::CONDITION_SATISFIED => return Ok(true),
                glow::TIMEOUT_EXPIRED if timeout_ns > chunk as u64 => timeout_ns -= chunk as u64,
                glow::TIMEOUT_EXPIRED => return Ok(false),
                _ => return Err("GL completion wait failed".into()),
            }
        }
    }
    fn wait_gpu(&self) -> Result<(), String> {
        self.core.current()?;
        // SAFETY: same live context and the only timeout permitted for a server wait.
        unsafe { self.core.dispatch().wait_sync(self.sync, 0, glow::TIMEOUT_IGNORED) };
        self.core.check_error("server wait for completion fence")
    }
}
impl Drop for CompletionFence {
    fn drop(&mut self) {
        if self.core.for_drop() {
            // SAFETY: the owning context is current. GL retains outstanding server references.
            unsafe { self.core.dispatch().delete_sync(self.sync) };
        }
    }
}
