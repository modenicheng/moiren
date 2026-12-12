//! Runtime projections of one media node's playback state: transport
//! gestures, import progress and the slow runtime reading that rides the app
//! snapshot. The discrete card that rides the graph snapshot (and its cache
//! key) lives in moiren-app-model; values here are produced by
//! [`super::PlaybackLines`] and are plain data so the UI can compare and
//! cache them without service involvement.

use std::sync::Arc;

use moiren_core::graph::NodeId;

use moiren_app_model::MediaPhase;

/// One user transport gesture on a media node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaAction {
    Play,
    Pause,
    Toggle,
    Prev,
    Next,
    /// Select a track of the active list by index.
    Select(usize),
    /// Jump within the loaded track to this position; the phase is kept
    /// (a playing track keeps playing from there, a paused one holds).
    /// Seeking only applies to a loaded track: with nothing loaded it is a
    /// no-op — it never starts playback on the user's behalf.
    Seek {
        position_ms: u32,
    },
}

/// An import scan in progress: rides `AppSnapshot.media_imports` and is
/// removed the moment its job completes (or is superseded). `scanned`
/// counts every adjudicated file (accepted plus skipped); `found` is the
/// part of it heading for the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaImport {
    pub node: NodeId,
    /// Index of the list the import lands in (the node's active list at
    /// queue time; re-resolved at completion in case it moved or vanished).
    pub playlist: usize,
    pub scanned: usize,
    pub found: usize,
}

/// One-shot result of the last completed import: rides
/// `AppSnapshot.media_import_summary` and is cleared by the next import or
/// a project load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaImportSummary {
    pub node: NodeId,
    pub added: usize,
    pub duplicates: usize,
    /// Dropped because the target list was over `MAX_TRACKS`.
    pub overflow: usize,
    pub skipped_unsupported: usize,
    pub skipped_unreadable: usize,
    /// Why this import is incomplete, as a `fault_causes` catalog key: the
    /// whole import never ran → `MEDIA_IMPORT_UNAVAILABLE`; some selected
    /// paths could not be read (`skipped_unreadable > 0`) →
    /// `MEDIA_IMPORT_UNREADABLE`. `None` when everything went normally.
    pub cause: Option<&'static str>,
}

/// Slow-varying runtime reading of one media node: rides `AppSnapshot.media`
/// and stays out of the cache key (the hot layer reads it directly). The
/// position is quantized to 250 ms so a running playback does not publish a
/// new snapshot on every poll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSnapshot {
    pub node: NodeId,
    pub phase: MediaPhase,
    pub current: Option<usize>,
    /// Played position of the current track, quantized to 250 ms.
    pub position_ms: u32,
    /// Total length of the current track; `None` when unknown.
    pub duration_ms: Option<u32>,
    /// Cumulative buffer underruns observed on this node.
    pub underruns: u64,
    /// Why the phase is `Failed`, as a `fault_causes` catalog key.
    pub error: Option<&'static str>,
}
