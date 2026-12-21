//! Control-side mixer worker for caller-admitted live VAD render endpoints.
//!
//! A detached MTA owns session subscriptions and Windows output preferences.
//! The public methods are for control/UI threads, not audio callbacks.
//!
//! The row models this worker produces (`ApplicationSession`,
//! `EndpointSessions`, `ApplicationMeter`, the move/write protocol types and
//! executable icon extraction) live in the leaf crate
//! `moiren-windows-sessions`; the `pub(crate)` re-imports below keep the
//! worker's `super::*` imports and the crate-internal
//! `crate::session_mixer::` paths working. External consumers import the row
//! models from `moiren_windows_sessions::session_mixer` directly.

#[cfg(windows)]
mod error;
#[cfg(windows)]
mod meters;
#[cfg(windows)]
mod r#move;
#[cfg(windows)]
mod policy;
mod rows;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod worker;

#[cfg(windows)]
pub use error::SessionMixerError;
#[cfg(windows)]
pub use worker::SessionMixer;

pub(crate) use moiren_windows_sessions::session_mixer::{
    ApplicationIcon, ApplicationMeter, ApplicationSession, EndpointSessions, MoveApplication,
    MoveFailure, MoveStatus, SessionRowKind, SessionWrite, read_application_icon,
};
