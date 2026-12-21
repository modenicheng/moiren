//! Typed failures of the session-mixer worker.
//!
//! `Display` preserves the exact text the worker previously logged and
//! published in the string error slots of `EndpointSessions`.

/// One failed session-mixer operation, typed by its semantic cause.
#[derive(Debug, thiserror::Error)]
pub enum SessionMixerError {
    /// A staged COM call failed.
    #[error("{operation}: {error}")]
    Com {
        operation: &'static str,
        error: windows::core::Error,
    },
    /// The supplied endpoint ID is empty or contains an embedded NUL.
    #[error("MMDevice endpoint ID is empty or contains NUL")]
    InvalidEndpointId,
    /// The endpoint is not a render endpoint.
    #[error("MMDevice endpoint is not a render endpoint")]
    NotRenderEndpoint,
    /// The endpoint is no longer active (removed, disabled or reconfigured).
    #[error("MMDevice endpoint is no longer active")]
    EndpointLost,
    /// The audio session reported a state outside the documented three.
    #[error("IAudioSessionControl::GetState: unrecognized state")]
    UnrecognizedSessionState,
    /// An active application session has no single owner process ID.
    #[error("Active audio session has no unique process")]
    SessionWithoutUniqueProcess,
    /// A virtual endpoint's session subscription is unavailable.
    #[error("Virtual endpoint session observation unavailable")]
    SessionObservationUnavailable,
    /// A write targeted a stale generation or an absent row membership.
    #[error("session mixer write: stale generation or row membership")]
    StaleWrite,
    /// The endpoint has no live session subscription to write through.
    #[error("session mixer write: no subscription")]
    SubscriptionLost,
    /// The targeted session identifier is no longer observed.
    #[error("session mixer write: session disappeared")]
    SessionDisappeared,
    /// The targeted session has expired.
    #[error("session mixer write: session expired")]
    SessionExpired,
    /// The targeted session exposes no volume interface.
    #[error("session mixer write: volume interface unavailable")]
    VolumeUnavailable,
    /// The endpoint admission changed before the write applied.
    #[error("session mixer write: endpoint admission retired")]
    AdmissionRetired,
}

#[cfg(test)]
mod tests {
    use super::SessionMixerError;

    #[test]
    fn display_text_matches_the_previous_string_errors() {
        for (error, text) in [
            (
                SessionMixerError::InvalidEndpointId,
                "MMDevice endpoint ID is empty or contains NUL",
            ),
            (
                SessionMixerError::NotRenderEndpoint,
                "MMDevice endpoint is not a render endpoint",
            ),
            (
                SessionMixerError::EndpointLost,
                "MMDevice endpoint is no longer active",
            ),
            (
                SessionMixerError::UnrecognizedSessionState,
                "IAudioSessionControl::GetState: unrecognized state",
            ),
            (
                SessionMixerError::SessionWithoutUniqueProcess,
                "Active audio session has no unique process",
            ),
            (
                SessionMixerError::SessionObservationUnavailable,
                "Virtual endpoint session observation unavailable",
            ),
            (
                SessionMixerError::StaleWrite,
                "session mixer write: stale generation or row membership",
            ),
            (
                SessionMixerError::SubscriptionLost,
                "session mixer write: no subscription",
            ),
            (
                SessionMixerError::SessionDisappeared,
                "session mixer write: session disappeared",
            ),
            (
                SessionMixerError::SessionExpired,
                "session mixer write: session expired",
            ),
            (
                SessionMixerError::VolumeUnavailable,
                "session mixer write: volume interface unavailable",
            ),
            (
                SessionMixerError::AdmissionRetired,
                "session mixer write: endpoint admission retired",
            ),
        ] {
            assert_eq!(error.to_string(), text);
        }
    }

    #[test]
    fn com_display_keeps_operation_and_underlying_error() {
        let cause = windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL);
        let expected = format!("GetSessionEnumerator: {cause}");
        let error = SessionMixerError::Com {
            operation: "GetSessionEnumerator",
            error: cause,
        };
        assert_eq!(error.to_string(), expected);
    }
}
