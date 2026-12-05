//! Control-side catalog contract for native adapters.
use super::DeviceCatalog;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{stage}: {reason}")]
pub struct BackendError {
    pub stage: &'static str,
    pub reason: String,
}
impl BackendError {
    pub fn new(stage: &'static str, reason: impl ToString) -> Self {
        Self {
            stage,
            reason: reason.to_string(),
        }
    }
}

/// Device enumeration and automatic refresh hints for the managed catalog.
pub trait CatalogBackend: Send + Sync + 'static {
    fn catalog(&self) -> Result<DeviceCatalog, BackendError>;

    /// Nonblocking, coalesced notification consumed on the service thread.
    fn take_change(&self) -> bool {
        false
    }

    /// Reconcile sources that do not have endpoint notifications.
    fn refresh_interval(&self) -> Option<std::time::Duration> {
        None
    }
}
