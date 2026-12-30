//! Allocate a distinct native name for every queried user draw. Each name
//! belongs to the issuing context until the result has become available.
use super::Core;
use glow::HasContext;
use std::rc::Rc;

/// Transient names owned jointly by the pending result and prepared commands.
pub(crate) struct QueryPool {
    /// Select the original context for polling and release as well as recording.
    core: Rc<Core>,
    /// Pass order, with no entries for clears or empty scopes.
    names: Vec<glow::Query>,
    /// Private capture objects and primitive counters for this same pass.
    pub(super) feedback: super::feedback::Buffers,
    /// One native allocation charge per submitted block occurrence.
    _storage: Vec<crate::gpu::budget::ByteCharge>,
}
impl QueryPool {
    /// A failed allocation deletes all preceding names before returning.
    pub(crate) fn new(
        core: Rc<Core>,
        count: u32,
        storage: Vec<crate::gpu::budget::ByteCharge>,
        batch: crate::gpu::feedback::Batch,
    ) -> Result<Rc<Self>, String> {
        core.current()?;
        let feedback = super::feedback::Buffers::new(core.clone(), batch)?;
        let mut pool = Self {
            core,
            names: Vec::new(),
            feedback,
            _storage: storage,
        };
        pool.names.try_reserve_exact(count as usize).map_err(|e| e.to_string())?;
        for _ in 0..count {
            // SAFETY: this context is current and the new name is immediately owned.
            pool.names.push(unsafe { pool.core.dispatch().create_query()? });
        }
        pool.core.check_error("allocate occlusion queries")?;
        Ok(Rc::new(pool))
    }

    /// A draw error still ends the query before returning to the frame.
    /// A failed begin must never end an existing external query.
    pub(super) fn draw(&self, index: u32, draw: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        let gl = self.core.dispatch();
        // A stale error must not make a successful begin look unsuccessful
        // and leave this context with an active query.
        self.core.check_error("prepare occlusion query")?;
        // SAFETY: the validated draw belongs to this active render context,
        // each index has one use and no other renderer query is active.
        unsafe { gl.begin_query(glow::ANY_SAMPLES_PASSED, self.names[index as usize]) };
        self.core.check_error("begin occlusion query")?;
        let result = draw();
        let cleanup = self.core.ensure_live().and_then(|()| {
            // SAFETY: begin succeeded and the draw cannot switch contexts.
            unsafe { gl.end_query(glow::ANY_SAMPLES_PASSED) };
            self.core.check_error("end occlusion query")
        });
        result.and(cleanup)
    }
}

impl crate::gpu::query::Reader for QueryPool {
    fn bytes_per_slot() -> usize {
        size_of::<glow::Query>()
    }
    fn read_feedback(&self, outputs: &mut [crate::gpu::feedback::Output]) -> Result<bool, String> {
        self.feedback.read(outputs)
    }
    fn read(&self, words: &mut [u64]) -> Result<bool, String> {
        self.core.current()?;
        let gl = self.core.dispatch();
        for (&name, value) in self.names.iter().zip(words) {
            // SAFETY: all queries ended before this submission's fence.
            // Never request a result that the browser has yet to expose.
            unsafe {
                if gl.get_query_parameter_u32(name, glow::QUERY_RESULT_AVAILABLE) == 0 {
                    self.core.check_error("check occlusion availability")?;
                    return Ok(false);
                }
                *value = u64::from(gl.get_query_parameter_u32(name, glow::QUERY_RESULT));
            }
        }
        self.core.check_error("read occlusion queries")?;
        Ok(true)
    }
}
impl Drop for QueryPool {
    fn drop(&mut self) {
        if self.core.for_drop() {
            for &name in &self.names {
                if self.core.ensure_live().is_err() {
                    break;
                }
                // SAFETY: this generation owns the query. GL retains issued work.
                unsafe { self.core.dispatch().delete_query(name) };
            }
        }
    }
}
