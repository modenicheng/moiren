//! Share cancellation without sharing any apartment-bound audio interface.
mod gate;
use crate::win32_raii::OwnedHandle;
pub use gate::{Activation, ActivationGate, GateError};
use std::sync::Arc;
use windows::Win32::System::Threading::SetEvent;

#[derive(Clone)]
pub struct StopSignal {
    pub(crate) event: Arc<OwnedHandle>,
}
impl StopSignal {
    /// Prepare cancellation before starting an asynchronous activation. This
    /// allows another control thread to cancel even before startup returns.
    pub fn new() -> windows::core::Result<Self> {
        Ok(Self {
            event: Arc::new(OwnedHandle::manual_reset_event()?),
        })
    }
    /// A persistent manual-reset kernel event; linked owners all observe it.
    /// Signaling requires neither COM nor waiting for a worker's final Release.
    pub fn request_stop(&self) -> windows::core::Result<()> {
        unsafe { SetEvent(self.event.0) }
    }
}
