//! Bounded output shared by the text emitters.
use crate::render::compiler::CompileError;
use std::fmt::Write;
/// Bounded output owns the first failure; formatting never silently truncates successful code.
pub(super) struct Output {
    /// Complete initialized output prefix; never exported after failure.
    pub(super) text: String,
    /// Maximum code bytes after subtracting the selected entry name.
    pub(super) limit: usize,
    /// First quota/allocation error is retained across formatting calls.
    pub(super) error: Option<CompileError>,
}
impl Write for Output {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        if self.error.is_some() {
            return Err(std::fmt::Error);
        }
        let Some(size) = self.text.len().checked_add(s.len()).filter(|n| *n <= self.limit) else {
            self.error = Some(CompileError::Limit);
            return Err(std::fmt::Error);
        };
        if size > self.text.capacity() {
            let capacity = size.max(self.text.capacity().saturating_mul(2)).min(self.limit);
            if self.text.try_reserve_exact(capacity - self.text.len()).is_err() {
                self.error = Some(CompileError::Allocation);
                return Err(std::fmt::Error);
            }
        }
        self.text.push_str(s);
        Ok(())
    }
}
