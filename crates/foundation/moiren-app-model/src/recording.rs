//! Discrete recording intent and card state: the saved format preference and
//! the per-node graph-card projection. The recording runtime itself (sessions,
//! workers, disk probes) stays in the application service; only plain values
//! live here.

use moiren_core::graph::NodeId;
use serde::{Deserialize, Serialize};

/// Encoded-output preference. WAV and FLAC are lossless; MP3 is mono or
/// stereo only. The format is resolved when a recording starts,
/// so changing it never disturbs a running session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RecordingFormat {
    #[default]
    Wav,
    Mp3,
    Flac,
}

impl RecordingFormat {
    /// Extension of the generated recording file name.
    pub fn extension(self) -> &'static str {
        match self {
            RecordingFormat::Wav => "wav",
            RecordingFormat::Mp3 => "mp3",
            RecordingFormat::Flac => "flac",
        }
    }
}

/// Discrete lifecycle of one node's recording. Terminal phases keep their
/// entry until the next start replaces it, preserving the result and elapsed audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingPhase {
    Recording,
    Paused,
    /// The engine owner that fed this session went away; the file stays
    /// open and continues automatically once the replacement owner runs.
    Rebinding,
    Stopping,
    Finished,
    Failed,
}

impl RecordingPhase {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Finished | Self::Failed)
    }
}

/// Discrete per-node projection for the graph canvas. Clock values travel
/// separately so they do not invalidate the cached card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingCard {
    pub node: NodeId,
    pub phase: RecordingPhase,
}
