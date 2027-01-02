//! Keep failed COM calls separate from completed setup rejections.
use crate::render::{
    abi::{IRenderOutcomeWrapper, RenderError, outcome_error},
    platform::PLATFORM_E_BACKEND,
};
use neocogi_com_sdk::NcStatus;

/// A completed rejection can be re-exported to a caller as an owned report.
/// A failed call has no report to inspect or take.
#[derive(Debug)]
pub(crate) enum OpenError {
    /// Communication, ownership or capability acquisition failed.
    Call(NcStatus),
    /// The selected host or device rejected this attachment.
    Rejected(RenderError),
}
impl From<NcStatus> for OpenError {
    fn from(status: NcStatus) -> Self {
        Self::Call(status)
    }
}
impl From<String> for OpenError {
    fn from(detail: String) -> Self {
        Self::Rejected(RenderError::new(PLATFORM_E_BACKEND, detail))
    }
}
impl From<&str> for OpenError {
    fn from(detail: &str) -> Self {
        detail.to_owned().into()
    }
}
impl From<OpenError> for RenderError {
    /// Rust callers receive the status in either case.
    fn from(error: OpenError) -> Self {
        match error {
            OpenError::Call(status) => status.into(),
            OpenError::Rejected(error) => error,
        }
    }
}
impl OpenError {
    /// Read status once. A message export failure cannot erase the original rejection.
    pub(crate) fn check(report: &IRenderOutcomeWrapper, operation: &str) -> Result<(), Self> {
        match outcome_error(report, operation)? {
            None => Ok(()),
            Some(error) => Err(Self::Rejected(error)),
        }
    }
    /// Propagate a failed call before allocating an operation result.
    pub(crate) fn report(self) -> Result<RenderError, NcStatus> {
        match self {
            Self::Call(status) => Err(status),
            Self::Rejected(error) => Ok(error),
        }
    }
}
