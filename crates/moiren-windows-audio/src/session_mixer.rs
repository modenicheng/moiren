//! Control-side mixer for caller-admitted live VAD render endpoints.
//!
//! A detached MTA owns session subscriptions and Windows output preferences.
//! The public methods are for control/UI threads, not audio callbacks.

use std::{path::Path, sync::Arc};

// Split-out child modules (pure moves): `icons.rs` extracts executable icons;
// `meters.rs` owns per-application loopback meter workers; `policy.rs` owns
// Windows output-policy access; `worker.rs` holds `SessionMixer`, the mailbox
// loop and COM session subscriptions; `move.rs` holds move orchestration;
// `rows.rs` holds row grouping, membership and admission bookkeeping. Inline
// tests live under `tests/`.
#[cfg(windows)]
mod icons;
pub(crate) mod meter_readings;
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

#[cfg(any(windows, test))]
pub use meter_readings::ApplicationPublisher;
pub use meter_readings::{ApplicationMeter, ApplicationWindow};
#[cfg(windows)]
pub use worker::SessionMixer;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveFailure {
    Unsupported,
    Unavailable,
    Busy,
    SourceChanged,
    TargetChanged,
    ProcessChanged,
    PolicyRejected,
    PartialWrite,
    SavedButUnconfirmed,
    StreamNotObserved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveStatus {
    Pending,
    WaitingForStream,
    Applied,
    Failed(MoveFailure),
}

/// One scalar write applied to every session of an application row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SessionWrite {
    /// Master volume in `0..=1`.
    Volume(f32),
    /// Session mute.
    Mute(bool),
}

#[cfg(windows)]
#[derive(Debug, Clone)]
pub struct MoveApplication {
    pub token: u64,
    pub endpoint: String,
    pub generation: u64,
    pub row_key: String,
    pub instances: Vec<String>,
    pub target: String,
    pub target_identity: [u64; 3],
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct ApplicationLevel {
    pub peak: f32,
    pub rms: f32,
    pub clip: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionRowKind {
    Application,
    Unknown,
    Shared,
    System,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ApplicationIcon {
    pub width: u32,
    pub height: u32,
    /// Top-down packed BGRA8 pixels with straight alpha and no row padding.
    pub bgra: Box<[u8]>,
}

/// Reads the primary icon resource from an executable file. Call on a control thread.
#[cfg(windows)]
pub fn read_application_icon(path: &Path) -> Option<Arc<ApplicationIcon>> {
    icons::extract(path).map(Arc::new)
}

/// Executable icon extraction is unavailable on this platform.
#[cfg(not(windows))]
pub fn read_application_icon(_path: &Path) -> Option<Arc<ApplicationIcon>> {
    None
}

#[derive(Debug, Clone, PartialEq)]
pub struct ApplicationSession {
    /// UI key scoped to this endpoint. Do not persist it.
    pub key: String,
    pub kind: SessionRowKind,
    pub name: Option<String>,
    /// Primary executable icon, when observed for an application in this row.
    pub icon: Option<Arc<ApplicationIcon>>,
    /// Sorted Core Audio session instance identifiers, not process IDs.
    pub instances: Vec<String>,
    /// At least one instance was observed active.
    pub active: bool,
    pub can_move: bool,
    pub meter: Option<ApplicationMeter>,
    /// `None` if the observed scalars differ or any read is unavailable.
    pub volume: Option<f32>,
    /// At least two observed scalars differ.
    pub mixed: bool,
    /// Every instance was observed muted. False includes partial/unknown mute.
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EndpointSessions {
    /// Opaque native device identity supplied in the caller's admission.
    pub native_identity: [u64; 3],
    /// Invalidated by endpoint replacement, subscription loss or row membership changes.
    pub generation: u64,
    pub rows: Vec<ApplicationSession>,
    pub error: Option<String>,
    /// Last rejected/failed worker write, cleared on a successful write or new admission.
    pub write_error: Option<String>,
}
