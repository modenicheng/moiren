//! Process-tree capture selection. Identity is resolved before owner startup and
//! checked again by the owner; a recycled PID never silently changes the source.
use crate::SessionDuration;
use crate::capture::CaptureError;
use serde::Serialize;

#[cfg(windows)]
pub(crate) mod activation;
mod buffer;
#[cfg(windows)]
mod identity;
#[cfg(windows)]
pub(crate) mod meter;
#[cfg(windows)]
mod stream;
#[cfg(windows)]
pub use identity::inspect_process;
#[cfg(windows)]
pub(crate) use identity::{ancestor_ids, inspect_selected, process_parent_ids};
#[cfg(all(windows, feature = "probe-tools"))]
pub(crate) use stream::{capture_format, process_loopback_stream_flags};
#[cfg(windows)]
pub use stream::{
    prepare_process_capture_with_gate, start_process_capture, start_process_capture_with_stop,
};

#[cfg(windows)]
pub(crate) fn capture_is_unavailable(error: CaptureError) -> bool {
    use windows::{
        Win32::{
            Foundation::{E_ACCESSDENIED, ERROR_INVALID_PARAMETER},
            Media::Audio::{
                AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_E_DEVICE_INVALIDATED,
                AUDCLNT_E_SERVICE_NOT_RUNNING,
            },
        },
        core::HRESULT,
    };
    match error {
        CaptureError::TargetExited
        | CaptureError::ProcessIdentityChanged
        | CaptureError::ActivationTimeout
        | CaptureError::HandshakeTimeout => true,
        CaptureError::Api { stage, hresult } => {
            matches!(
                hresult,
                h if h == AUDCLNT_E_DEVICE_INVALIDATED.0
                    || h == AUDCLNT_E_SERVICE_NOT_RUNNING.0
                    || h == AUDCLNT_E_DEVICE_IN_USE.0
            ) || (matches!(
                stage,
                "OpenProcess(loopback selection)" | "OpenProcess(loopback owner)"
            ) && (hresult == E_ACCESSDENIED.0
                || hresult == HRESULT::from_win32(ERROR_INVALID_PARAMETER.0).0))
        }
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProcessIdentity {
    pub pid: u32,
    pub creation_time_100ns: u64,
    /// Basename only; reports do not persist a user's full application path.
    pub executable_name: String,
}
impl ProcessIdentity {
    pub fn same_process(&self, other: &Self) -> bool {
        self.pid == other.pid && self.creation_time_100ns == other.creation_time_100ns
    }
}
#[derive(Debug, Clone)]
pub struct ProcessLoopbackOptions {
    pub latency_telemetry: crate::latency::TelemetryMode,
    pub target: ProcessIdentity,
    pub duration: SessionDuration,
    /// Requested native buffer duration in 48 kHz frames. `None` uses the
    /// native default. The request does not set a WASAPI scheduling period.
    pub buffer_duration_frames: Option<u32>,
}
impl ProcessLoopbackOptions {
    pub fn validate(&self) -> Result<(), CaptureError> {
        if self.target.pid == 0 || self.target.creation_time_100ns == 0 {
            return Err(CaptureError::InvalidProcess);
        }
        if self.target.pid == std::process::id() {
            return Err(CaptureError::FeedbackTarget);
        }
        if buffer::duration_100ns(self.buffer_duration_frames).is_none() {
            return Err(CaptureError::InvalidBufferDuration);
        }
        crate::capture::validate_duration(self.duration)
    }
}
