//! Snapshot projections of one media node's playback state: the discrete
//! card that rides the graph snapshot (and its cache key) and the slow
//! runtime reading that rides the app snapshot. Values here are produced by
//! [`super::PlaybackLines`]; both are plain data so the UI can compare and
//! cache them without service involvement.

use moiren_core::graph::NodeId;

/// Discrete lifecycle of one media node's playback line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaPhase {
    /// Nothing loaded or the line ended; the selected track is only a
    /// highlight, nothing sounds.
    Stopped,
    /// A track is sounding.
    Playing,
    /// A track is loaded and holding its position.
    Paused,
    /// The last engine-requiring action could not be carried out; the cause
    /// names why and the next successful action clears it.
    Failed,
}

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
}

/// Discrete card projection of one media node: rides `GraphSnapshot.media`
/// and enters the graph-page cache key, so it only carries values that move
/// on phase transitions — no clocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaCard {
    pub node: NodeId,
    pub phase: MediaPhase,
    /// Highlighted track as an index into the active list. While a line
    /// holds a track, the highlight follows that track's *path* through
    /// list edits (and disappears when the track leaves the list); when
    /// idle it falls back to the selected track.
    pub current: Option<usize>,
    /// Indexes of active-list tracks whose file is missing or could not be
    /// opened, ascending. An observed fact from the engine wiring, never
    /// persisted.
    pub missing: Vec<usize>,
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
