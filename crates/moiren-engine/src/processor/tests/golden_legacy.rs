//! Snapshot of the pre-sidechain dynamics kernels, frozen before design 27
//! S3a. Do not update it when the production kernels change — that is the
//! point. Any intentional DSP change must be recorded here as a new revision
//! with its reason.
//!
//! Revision 1 (2026-12-11, design 27 S3a-1): verbatim copy of
//! `builtin/{compressor,gate,limiter}.rs` plus the `builtin::dynamics` math
//! helpers, with the parameter ramps replaced by the `*Settings::default()`
//! constants and the signal publisher omitted. Only the default-parameter,
//! constant-parameter path is frozen (no ramps); the ramped behavior stays
//! covered by the existing kernel tests. The A/B harness in `tests/golden.rs`
//! compares the production kernels against these snapshots.
//!
//! Freeze scope: the DSP math. The `FrameIo` view plumbing and the
//! `ProcessingSample::from_f64`/`to_f64` conversions are shared transport
//! facilities, not part of the frozen contract. Branches the default
//! parameters make unreachable in the A/B (recorded so a missing hit is
//! never mistaken for a broken fixture): the compressor's hold-window
//! increment — `hold_ms` defaults to 0, so the window is zero frames and
//! the release branch always runs once the target drops below the
//! reduction — and `legacy_sanitize_sample_rate`'s fallback, which no
//! matrix rate can trigger.

use crate::{buffer::FrameIo, sample::ProcessingSample};

/// One-pole step from `current` toward `target` with time constant `ms`,
/// copied from `builtin::dynamics::smooth_step` + `smooth_coefficient`; see
/// there for the `exp_m1` rationale. Renamed so the frozen copy can never
/// silently track the production helper after a later edit.
fn legacy_smooth(current: f64, target: f64, ms: f64, sample_rate: f64) -> f64 {
    if ms == 0.0 {
        target
    } else {
        current + (target - current) * -(-1000.0 / (ms * sample_rate)).exp_m1()
    }
}

/// dB to linear amplitude, copied from `builtin::dynamics::db_to_gain`.
fn legacy_db_to_gain(db: f64) -> f64 {
    10.0_f64.powf(db / 20.0)
}

/// Non-finite/non-positive rate guard, copied from
/// `builtin::dynamics::sanitize_sample_rate`.
fn legacy_sanitize_sample_rate(sample_rate: f64) -> f64 {
    if sample_rate.is_finite() && sample_rate > 0.0 {
        sample_rate
    } else {
        48_000.0
    }
}

/// Feedforward peak compressor, copied from `builtin::compressor::Compressor`
/// with the ten parameter ramps frozen at `CompressorSettings::default()`.
/// State fields and their initial values match the production kernel; only
/// the unused signal publisher is dropped.
#[derive(Debug, Default)]
pub(crate) struct LegacyCompressor {
    reduction_db: f64,
    hold_elapsed_frames: u64,
    // Test-only reachability bookkeeping for `tests/golden.rs`; never feeds
    // back into the DSP math.
    pub(crate) saw_positive_reduction: bool,
    pub(crate) saw_silence: bool,
}

impl LegacyCompressor {
    /// Parameter values in production id order (input gain, threshold, ratio,
    /// attack, release, hold, knee, makeup, output gain, mix) frozen at
    /// `CompressorSettings::default()`.
    const VALUES: [f64; 10] = [0.0, -18.0, 4.0, 10.0, 100.0, 0.0, 6.0, 0.0, 0.0, 1.0];

    /// Giannoulis / Massberg / Reiss, JAES 2012, Eq. (4); copied verbatim from
    /// `Compressor::target_reduction`.
    fn target_reduction(level_db: f64, threshold: f64, ratio: f64, knee: f64) -> f64 {
        let above = level_db - threshold;
        let slope = 1.0 - 1.0 / ratio;
        if above <= -knee * 0.5 {
            0.0
        } else if knee > 0.0 && above < knee * 0.5 {
            slope * (above + knee * 0.5).powi(2) / (2.0 * knee)
        } else {
            slope * above
        }
    }

    /// Copied verbatim from `Compressor::coefficient` with the per-frame ramp
    /// sample replaced by the frozen `VALUES` constant.
    fn coefficient(&mut self, peak: f64, sample_rate: f64) -> f64 {
        let values = Self::VALUES;
        // Adding input gain in dB avoids overflowing the detector's amplitude.
        let level_db = if peak == 0.0 {
            f64::NEG_INFINITY
        } else {
            20.0 * peak.log10() + values[0]
        };
        let target = Self::target_reduction(level_db, values[1], values[2], values[6]);
        if target >= self.reduction_db {
            self.reduction_db = legacy_smooth(self.reduction_db, target, values[3], sample_rate);
            self.hold_elapsed_frames = 0;
        } else if self.hold_elapsed_frames < (values[5] * (sample_rate / 1000.0)).ceil() as u64 {
            self.hold_elapsed_frames = self.hold_elapsed_frames.saturating_add(1);
        } else {
            self.reduction_db = legacy_smooth(self.reduction_db, target, values[4], sample_rate);
        }
        let wet_gain = legacy_db_to_gain(values[0] - self.reduction_db + values[7]);
        ((1.0 - values[9]) + values[9] * wet_gain) * legacy_db_to_gain(values[8])
    }

    /// Copied verbatim from `Compressor::process_linked`, the one kernel both
    /// transports share: detection completes before any linked channel of the
    /// frame is overwritten.
    pub(crate) fn process<S: ProcessingSample, Io: FrameIo<S>>(
        &mut self,
        io: &mut Io,
        sample_rate: f64,
    ) {
        for frame in 0..io.frames() {
            // Complete detection before overwriting any linked channel.
            let peak = (0..io.channel_count()).fold(0.0_f64, |peak, channel| {
                peak.max(io.read(channel, frame).abs())
            });
            // Observation only: peak == 0.0 is the exact trigger of the -inf
            // level path in `coefficient`.
            self.saw_silence |= peak == 0.0;
            let gain = self.coefficient(peak, sample_rate);
            // Observation only: positive attenuation seen.
            self.saw_positive_reduction |= self.reduction_db > 0.0;
            for channel in 0..io.channel_count() {
                io.write(channel, frame, S::from_f64(io.read(channel, frame) * gain));
            }
        }
    }
}

/// Linked peak gate, copied from `builtin::gate::Gate` with the five parameter
/// ramps frozen at `GateSettings::default()`. State fields and their initial
/// values match the production kernel; only the unused signal publisher is
/// dropped.
#[derive(Debug)]
pub(crate) struct LegacyGate {
    envelope: f64,
    gain: f64,
    hold_elapsed_frames: u64,
    open: bool,
    initialized: bool,
    // Test-only reachability bookkeeping for `tests/golden.rs`; never feeds
    // back into the DSP math.
    pub(crate) ever_opened: bool,
    pub(crate) closed_after_open: bool,
}

impl Default for LegacyGate {
    fn default() -> Self {
        Self {
            envelope: 0.0,
            gain: 1.0,
            hold_elapsed_frames: 0,
            open: false,
            initialized: false,
            ever_opened: false,
            closed_after_open: false,
        }
    }
}

impl LegacyGate {
    /// `GateSettings::default()` frozen as constants.
    const THRESHOLD_DB: f64 = -40.0;
    const ATTACK_MS: f64 = 1.0;
    const RELEASE_MS: f64 = 100.0;
    const HOLD_MS: f64 = 10.0;
    const RANGE_DB: f64 = -80.0;

    /// Copied verbatim from `Gate::process_frame` with the settings struct
    /// replaced by the frozen constants.
    fn process_frame(&mut self, peak: f64, sample_rate: f64) -> f64 {
        let sample_rate = legacy_sanitize_sample_rate(sample_rate);
        if !self.initialized {
            self.gain = legacy_db_to_gain(Self::RANGE_DB);
            self.initialized = true;
        }
        if peak >= self.envelope {
            self.envelope = legacy_smooth(self.envelope, peak, Self::ATTACK_MS, sample_rate);
        } else {
            self.envelope = legacy_smooth(self.envelope, peak, Self::RELEASE_MS, sample_rate);
        }
        let threshold = legacy_db_to_gain(Self::THRESHOLD_DB);
        if self.envelope >= threshold {
            // Observation only: a false -> true transition records an opening.
            self.ever_opened |= !self.open;
            self.open = true;
            self.hold_elapsed_frames = 0;
        } else if self.open {
            let hold_frames = (Self::HOLD_MS * sample_rate / 1_000.0).ceil() as u64;
            if self.hold_elapsed_frames < hold_frames {
                self.hold_elapsed_frames = self.hold_elapsed_frames.saturating_add(1);
            } else {
                // Observation only: this assignment is the hold-exhausted
                // close, and it can only run once the gate has opened.
                self.closed_after_open = true;
                self.open = false;
            }
        }
        let target = if self.open {
            1.0
        } else {
            legacy_db_to_gain(Self::RANGE_DB)
        };
        let time = if target > self.gain {
            Self::ATTACK_MS
        } else {
            Self::RELEASE_MS
        };
        self.gain = legacy_smooth(self.gain, target, time, sample_rate);
        self.gain
    }

    /// Copied verbatim from `Gate::process_linked`.
    pub(crate) fn process<S: ProcessingSample, Io: FrameIo<S>>(
        &mut self,
        io: &mut Io,
        sample_rate: f64,
    ) {
        for frame in 0..io.frames() {
            let peak = (0..io.channel_count()).fold(0.0_f64, |peak, channel| {
                peak.max(io.read(channel, frame).abs())
            });
            let gain = self.process_frame(peak, sample_rate);
            for channel in 0..io.channel_count() {
                io.write(channel, frame, S::from_f64(io.read(channel, frame) * gain));
            }
        }
    }
}

/// Zero-latency linked peak limiter, copied from `builtin::limiter::Limiter`
/// with the three parameter ramps frozen at `LimiterSettings::default()`.
/// State matches the production kernel; only the unused signal publisher is
/// dropped.
#[derive(Debug)]
pub(crate) struct LegacyLimiter {
    gain: f64,
    // Test-only reachability bookkeeping for `tests/golden.rs`; never feeds
    // back into the DSP math.
    pub(crate) saw_duck: bool,
}

impl Default for LegacyLimiter {
    fn default() -> Self {
        Self {
            gain: 1.0,
            saw_duck: false,
        }
    }
}

impl LegacyLimiter {
    /// `LimiterSettings::default()` frozen as constants.
    const THRESHOLD_DB: f64 = -1.0;
    const RELEASE_MS: f64 = 50.0;
    const INPUT_GAIN_DB: f64 = 0.0;

    /// Copied verbatim from `Limiter::process_linked` with the ramp samples
    /// replaced by the frozen constants; like the production kernel, the
    /// per-frame conversions stay inside the frame loop.
    pub(crate) fn process<S: ProcessingSample, Io: FrameIo<S>>(
        &mut self,
        io: &mut Io,
        sample_rate: f64,
    ) {
        let sample_rate = legacy_sanitize_sample_rate(sample_rate);
        for frame in 0..io.frames() {
            let input_gain = legacy_db_to_gain(Self::INPUT_GAIN_DB);
            let threshold = legacy_db_to_gain(Self::THRESHOLD_DB);
            let peak = (0..io.channel_count()).fold(0.0_f64, |peak, channel| {
                peak.max(io.read(channel, frame).abs() * input_gain)
            });
            let target = if peak > threshold {
                threshold / peak
            } else {
                1.0
            };
            self.gain = if target < self.gain {
                // Observation only: the instant-attack duck taken.
                self.saw_duck = true;
                target
            } else {
                legacy_smooth(self.gain, target, Self::RELEASE_MS, sample_rate)
            };
            for channel in 0..io.channel_count() {
                io.write(
                    channel,
                    frame,
                    S::from_f64(io.read(channel, frame) * input_gain * self.gain),
                );
            }
        }
    }
}
