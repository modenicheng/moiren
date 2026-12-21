#![forbid(unsafe_code)]
//! Control-side recording pipeline over the engine's recorder endpoints. The
//! engine keeps the bounded SPSC queue and its audio-thread observer
//! (`moiren_engine::recorder`); this crate owns everything that happens after
//! a reader leaves the queue: format sinks (WAV, MP3, FLAC), the dedicated
//! `"moiren-recording"` worker session, and the recording entry points for
//! plain readers and managed (`EngineHost`) reader handles.
//!
//! File IO and finalization run on the worker thread, never on RT. Sinks are
//! chosen by the caller; a slow destination can delay joining the worker, and
//! a session drop also stops and joins, so release session handles off RT.

#[cfg(feature = "flac")]
mod flac;
mod managed;
#[cfg(feature = "mp3")]
mod mp3;
mod reader;
mod session;
mod sink;
mod wav;

#[cfg(feature = "flac")]
pub use flac::{FLAC_MAX_LEVEL, FlacEncoding, FlacRecording};
pub use managed::ManagedRecording;
#[cfg(feature = "mp3")]
pub use mp3::{MP3_BITRATE_KBPS, Mp3Encoding, Mp3Mode, Mp3Recording};
pub use reader::PlainRecording;
pub use session::{
    ReattachError, RecordingError, RecordingSession, RecordingState, RecordingStatus,
    RecordingSummary,
};
pub use sink::RecordingSink;
pub use wav::WavRecording;

#[cfg(test)]
mod tests;
