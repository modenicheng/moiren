//! Bounded media playback transport. Construct and reclaim both endpoints on
//! the control side; the source only dequeues into the prepared output.
//!
//! This module is the ring ([`MediaFeed`]) and its RT consumer
//! ([`MediaSource`]). The pipeline that fills the ring — probe, decode,
//! resample, channel map, and the [`session`] worker that chains them — lives
//! in the sibling modules and never runs on the audio thread, and neither
//! does [`analyze`], the one-shot per-track analysis (tags, cover bytes,
//! waveform peaks) behind the playlist UI.
use std::sync::{
    Arc,
    atomic::{AtomicU8, AtomicU64, Ordering},
};

use rtrb::{Producer, RingBuffer};
use serde::{Deserialize, Serialize};

use crate::processor::{ProcessorError, builtin::MAX_CHANNELS};

pub mod analyze;
pub mod decode;
mod error;
pub mod mix;
pub mod probe;
pub mod resample;
pub mod session;
mod source;

pub use error::MediaError;
pub use session::{PlaybackSession, PlaybackState, PlaybackStatus, ReattachError};
pub use source::MediaSource;

#[cfg(test)]
mod tests;

/// Same built-in queue budget as the recorder transport; see
/// `recorder::MAX_BUFFER_BYTES` for why the factory bounds total storage.
const MAX_BUFFER_BYTES: usize = 64 * 1024 * 1024;

/// Serialized with the node's builtin settings, like every other processor's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MediaSettings {
    pub buffer_frames: usize,
}

impl MediaSettings {
    /// 100 s @ 48 kHz. Preparation is capped independently of channel count;
    /// the factory also limits total queue storage to 64 MiB.
    pub const MAX_BUFFER_FRAMES: usize = 4_800_000;

    pub const fn valid(self) -> bool {
        // Plain comparisons keep this const-callable; a range `contains` is
        // not a stable const fn.
        self.buffer_frames >= 1_024 && self.buffer_frames <= Self::MAX_BUFFER_FRAMES
    }
}

impl Default for MediaSettings {
    fn default() -> Self {
        // 1 s @ 48 kHz.
        Self {
            buffer_frames: 48_000,
        }
    }
}

/// Playback gate shared between the control side and the audio thread.
///
/// The RT semantics of every value are "output silence and report full
/// frames, no discontinuity", except [`MediaGate::Playing`], which dequeues:
///
/// - [`MediaGate::Idle`]: nothing queued or stale content may linger; the
///   ring keeps whatever the session pushed while idle.
/// - [`MediaGate::Playing`]: dequeue interleaved frames into the output.
/// - [`MediaGate::Paused`]: like Idle; queued content is preserved.
/// - [`MediaGate::Draining`]: dequeue and discard until the ring is empty, so
///   stale audio leaves the queue before a session refills it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MediaGate {
    Idle = 0,
    Playing = 1,
    Paused = 2,
    Draining = 3,
}

fn gate_from_u8(value: u8) -> MediaGate {
    match value {
        1 => MediaGate::Playing,
        2 => MediaGate::Paused,
        3 => MediaGate::Draining,
        // Only this module stores gates; a corrupted value degrades to the
        // silent Idle state instead of panicking on the audio thread.
        _ => MediaGate::Idle,
    }
}

// Every counter has exactly one writer: the source on the audio thread reads
// the gate and writes the counters; control-side feeds only flip the gate.
pub(super) struct MediaControl {
    gate: AtomicU8,
    played_frames: AtomicU64,
    underruns: AtomicU64,
}

/// Control-side producer half of the media ring. A decoder pushes interleaved
/// frames here and drives the gate; nothing on this half ever blocks.
pub struct MediaFeed {
    tx: Producer<f32>,
    channels: usize,
    capacity_frames: usize,
    control: Arc<MediaControl>,
}

impl MediaFeed {
    pub fn capacity_frames(&self) -> usize {
        self.capacity_frames
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Complete frames the ring can still accept. Only whole frames are
    /// ever committed, so this is exact, not a rounded sample count.
    pub fn free_frames(&self) -> usize {
        self.tx.slots() / self.channels
    }

    pub fn gate(&self) -> MediaGate {
        gate_from_u8(self.control.gate.load(Ordering::Acquire))
    }

    /// Publish a gate change. The audio thread observes it from the next
    /// block it reads; an in-flight read may still run with the old gate.
    pub fn set_gate(&self, gate: MediaGate) {
        self.control.gate.store(gate as u8, Ordering::Release);
    }

    /// Frames the source actually wrote while Playing. Monotonic; the
    /// session derives the playback position from `played_frames - baseline`.
    pub fn played_frames(&self) -> u64 {
        self.control.played_frames.load(Ordering::Acquire)
    }

    /// Cumulative count of Playing reads that could not serve a whole block.
    pub fn underruns(&self) -> u64 {
        self.control.underruns.load(Ordering::Relaxed)
    }

    /// Enqueue interleaved samples, whole frames only: a trailing partial
    /// frame is left unwritten and the ring never holds a torn frame. Returns
    /// the number of samples accepted (frames written times channels), never
    /// allocating. Queue-full and disconnected sources accept nothing.
    pub fn push_interleaved(&mut self, samples: &[f32]) -> usize {
        let frames = (samples.len() / self.channels).min(self.free_frames());
        if frames == 0 {
            return 0;
        }
        let count = frames * self.channels;
        // Only this endpoint reserves capacity, so the reservation cannot fail.
        let chunk = self
            .tx
            .write_chunk_uninit(count)
            .expect("reserved producer capacity");
        let written = chunk.fill_from_iter(samples[..count].iter().copied());
        debug_assert_eq!(written, count);
        count
    }
}

/// Allocate a float32 SPSC queue off the audio thread. Both endpoints must
/// also be dropped off that thread, since the final endpoint reclaims the
/// ring. Interleaved layout: frame-major, `channels` samples per frame.
pub fn media_source(
    channels: usize,
    settings: MediaSettings,
) -> Result<(MediaSource, MediaFeed), ProcessorError> {
    if !(1..=MAX_CHANNELS).contains(&channels) || !settings.valid() {
        return Err(ProcessorError::InvalidIo);
    }
    let samples = channels
        .checked_mul(settings.buffer_frames)
        .ok_or(ProcessorError::InvalidIo)?;
    let bytes = samples
        .checked_mul(std::mem::size_of::<f32>())
        .ok_or(ProcessorError::InvalidIo)?;
    if bytes > MAX_BUFFER_BYTES || bytes > isize::MAX as usize {
        return Err(ProcessorError::InvalidIo);
    }
    let (tx, rx) = RingBuffer::new(samples);
    let control = Arc::new(MediaControl {
        gate: AtomicU8::new(MediaGate::Idle as u8),
        played_frames: AtomicU64::new(0),
        underruns: AtomicU64::new(0),
    });
    Ok((
        MediaSource {
            rx,
            channels,
            control: Arc::clone(&control),
        },
        MediaFeed {
            tx,
            channels,
            capacity_frames: settings.buffer_frames,
            control,
        },
    ))
}

/// Single-writer counter update shared by the media source paths; saturation
/// preserves monotonic statistics during long sessions. See the recorder's
/// `add_frames` for why no compare-exchange loop is needed.
pub(super) fn add_frames(counter: &AtomicU64, frames: usize) {
    let current = counter.load(Ordering::Relaxed);
    counter.store(current.saturating_add(frames as u64), Ordering::Relaxed);
}
