//! The RT half of the media transport: dequeue-and-copy only.
use std::sync::Arc;

use rtrb::Consumer;

use crate::{
    boundary::{BoundaryReport, RtAudioSource},
    buffer::AudioBlockMut,
    processor::ProcessContext,
    sample::ProcessingSample,
};

use super::{MediaControl, MediaGate, add_frames, gate_from_u8};

/// Realtime consumer half of the media ring. Transfers between compatible
/// plans like any other prepared IO source, so the queued audio survives
/// updates that do not rebuild the node.
pub struct MediaSource {
    pub(super) rx: Consumer<f32>,
    pub(super) channels: usize,
    pub(super) control: Arc<MediaControl>,
}

impl MediaSource {
    /// Frames currently queued in the ring. A control-side peek for
    /// consumers that pace reads against the queue (playback tests, session
    /// diagnostics): it consumes nothing and never blocks.
    pub fn queued_frames(&self) -> usize {
        self.rx.slots() / self.channels
    }

    /// The gate the audio thread observes on its next read. Control-side
    /// polling only; the atomic load never blocks.
    pub fn gate(&self) -> MediaGate {
        gate_from_u8(self.control.gate.load(std::sync::atomic::Ordering::Acquire))
    }
}

impl<S: ProcessingSample> RtAudioSource<S> for MediaSource {
    fn channel_count(&self) -> usize {
        self.channels
    }

    /// Realtime entry point. Never allocate or deallocate, never lock, never
    /// block, and never issue a system call: the only permitted operations
    /// are an atomic gate load, rtrb dequeues, bounded copies, and atomic
    /// counter stores. All construction, decoding and reclamation live on
    /// the control side; the adapter supplies initialized silence, including
    /// any unfilled tail.
    fn read(&mut self, _ctx: &ProcessContext, mut output: AudioBlockMut<'_, S>) -> BoundaryReport {
        let frames = output.frames();
        let gate = gate_from_u8(self.control.gate.load(std::sync::atomic::Ordering::Acquire));
        let full = BoundaryReport {
            transferred_frames: frames,
            discontinuity: false,
            xruns: 0,
        };
        match gate {
            // Idle and paused spans are not shortfalls: the output stays at
            // its prepared silence and the full-frame report keeps the
            // adapter's xrun/discontinuity accounting out of the picture.
            MediaGate::Idle | MediaGate::Paused => full,
            MediaGate::Draining => {
                // Discard the currently queued audio in one bounded pass so a
                // session that observes `free_frames == capacity_frames` knows
                // every stale sample has left the ring. The drain protocol
                // keeps the producer idle here, so one pass empties the queue;
                // later pushes (if any) drain on subsequent blocks.
                let queued = self.rx.slots();
                if queued > 0 {
                    let chunk = self.rx.read_chunk(queued).expect("reserved consumer data");
                    chunk.commit_all();
                }
                full
            }
            MediaGate::Playing => {
                // Serve whole frames only: a torn frame would desynchronize
                // the channel de-interleave and every later position report.
                let available = self.rx.slots();
                let served = if available >= frames * self.channels {
                    frames
                } else {
                    available / self.channels
                };
                if served > 0 {
                    let chunk = self
                        .rx
                        .read_chunk(served * self.channels)
                        .expect("reserved consumer data");
                    let (first, second) = chunk.as_slices();
                    // One strided pass per channel copies the interleaved ring
                    // into the planar output without touching the allocator.
                    for (channel_index, channel) in output.channels_mut().enumerate() {
                        let strided = first
                            .iter()
                            .chain(second.iter())
                            .skip(channel_index)
                            .step_by(self.channels)
                            .take(served);
                        for (frame, sample) in strided.enumerate() {
                            channel[frame] = S::from_f64(f64::from(*sample));
                        }
                    }
                    chunk.commit_all();
                    // Released with the frames it accounts for, so a control
                    // side that reads the baseline (Acquire) and then opens
                    // the gate can never attribute these frames to the span
                    // before its baseline.
                    let played = self
                        .control
                        .played_frames
                        .load(std::sync::atomic::Ordering::Relaxed);
                    self.control.played_frames.store(
                        played.saturating_add(served as u64),
                        std::sync::atomic::Ordering::Release,
                    );
                }
                if served < frames {
                    // Genuine starvation: the adapter zeroes the tail and
                    // reports the xrun/discontinuity, so only the counter and
                    // the honest prefix belong to this side.
                    add_frames(&self.control.underruns, 1);
                }
                BoundaryReport {
                    transferred_frames: served,
                    discontinuity: false,
                    xruns: 0,
                }
            }
        }
    }
}
