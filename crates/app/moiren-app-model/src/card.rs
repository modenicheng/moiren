//! Discrete media-card projection of one media node: the value that rides
//! the graph snapshot (and its cache key). The slow runtime reading that
//! rides the app snapshot stays with the service; both are plain data so the
//! UI can compare and cache them without service involvement.

use std::sync::Arc;

use moiren_core::graph::NodeId;

use super::analysis::TrackAnalysis;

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
    /// The console's analysis of the highlighted track (artist, waveform
    /// peaks, cover). `None` until the background analysis lands, for tracks
    /// without one, and on the core (non-managed) service, which owns no
    /// worker lanes.
    pub analysis: Option<Arc<TrackAnalysis>>,
}
