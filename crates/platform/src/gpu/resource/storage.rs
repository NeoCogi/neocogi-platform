//! Shared content identities for captured resources.
//! Logical registrations never pin a physical slot. Captures and driver work do.
use super::*;

/// Identifies the exact contents, including after reuse of the same native allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ContentKey {
    /// Allocated once for this logical storage on the issuing device.
    pub(crate) storage: u64,
    /// Incremented only when a complete edit becomes visible.
    pub(crate) revision: u64,
}

impl ContentKey {
    /// Advance a committed head without changing the storage identity.
    pub(super) fn next(self) -> Result<Self, NcStatus> {
        Ok(Self {
            revision: self.revision.checked_add(1).ok_or(NC_E_OUT_OF_RANGE)?,
            ..self
        })
    }
}
