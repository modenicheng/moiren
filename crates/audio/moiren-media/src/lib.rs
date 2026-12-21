#![forbid(unsafe_code)]
//! Control-side media pipeline over the engine's media endpoints. The engine
//! keeps the bounded SPSC ring and its audio-thread source
//! (`moiren_engine::media`); this crate owns everything that happens off the
//! audio thread: container probing, decoding, resampling and channel mapping,
//! the one-shot per-track analysis behind the playlist UI (tags, cover bytes,
//! waveform peaks), and the playback session whose worker chains the pipeline
//! and fills the ring.
//!
//! File IO and decode run on the session worker or the caller's control
//! thread, never on RT. The worker never blocks the caller: public session
//! methods only enqueue commands and snapshot status, and a session drop also
//! stops and joins, so release session handles off RT.

pub mod analyze;
pub mod decode;
mod error;
pub mod mix;
pub mod probe;
pub mod resample;
pub mod session;

pub use error::MediaError;
pub use session::{PlaybackSession, PlaybackState, PlaybackStatus, ReattachError};
