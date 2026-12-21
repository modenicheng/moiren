//! Fixed-ratio multi-channel resampler for control-side media preparation.
//!
//! Kernel math mirrors the streaming stereo SRC in
//! `crates/audio/moiren-audio-clock/src/resample.rs` (32-tap windowed-sinc, 256
//! phase tables, Blackman-Harris family window). Differences: every channel
//! of an interleaved frame is filtered with the same kernel, output positions
//! accumulate as exact integer rationals instead of a drifting `f64` cursor
//! (so no drift servo is needed), and ring storage is sized from a fixed
//! per-call input cap instead of a caller-chosen capacity.
//!
//! Control-side component: `Resampler::new` allocates the ring and the phase
//! tables once; `process` and `flush` never allocate, lock or fail — the only
//! growth is the caller's own output vector. Tests live at module root
//! instead of `mod tests` because this file must compile standalone with
//! `rustc --test` without any cross-module paths.

use std::f64::consts::PI;

const TAPS: usize = 32;
const HALF: usize = TAPS / 2;
const PHASES: usize = 256;

/// Ring headroom above the per-call input cap. Between two calls at most
/// `TAPS - 1` frames of history plus one rational step (up to
/// 384_000 / 8_000 = 48 frames) stay retained, so 512 frames leave a wide
/// margin without making the ring allocation noticeable.
const RING_HEADROOM_FRAMES: usize = 512;

/// Rates outside `8_000..=384_000`, or a zero channel count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResampleError {
    Rate,
}

/// Streaming resampler for one fixed input/output rate pair and channel
/// count.
///
/// Output positions are accumulated as exact rationals
/// (`position * output_rate` in integer units), so output timing never
/// depends on how the input was chunked and a long stream never drifts.
/// Same-rate construction is a sample-exact passthrough with no filter
/// state. Input samples must be finite; the unit-sum kernels keep DC gain
/// at exactly 1.
pub struct Resampler {
    channels: usize,
    input_rate: u32,
    output_rate: u32,
    /// One unit-sum kernel per phase. Empty for same-rate passthrough,
    /// which bypasses the filter entirely.
    kernels: Box<[[f64; TAPS]]>,
    /// Interleaved ring of `capacity * channels` samples. The first `HALF`
    /// slots act as implicit zero history after `new`/`reset`, which is why
    /// `written` starts at `HALF`.
    frames: Box<[f32]>,
    /// Ring-space index of the oldest frame a future window still needs.
    head: usize,
    /// Ring-space index one past the newest written frame; grows forever and
    /// wraps through `% capacity` only at slot access.
    written: usize,
    /// Center position of the next output frame, in units of
    /// `1 / output_rate` frames. Exact integer accumulation: no drift.
    pos_units: u128,
}

impl Resampler {
    /// Input frames accepted by a single [`Resampler::process`] call.
    /// Callers chunk accordingly; samples beyond the cap in one call are
    /// ignored (asserted in debug builds).
    pub const MAX_INPUT_FRAMES: usize = 8192;

    /// Fixed ring size: one max-size chunk plus history headroom. Never
    /// reallocated.
    const CAPACITY_FRAMES: usize = Self::MAX_INPUT_FRAMES + RING_HEADROOM_FRAMES;

    /// Control-side construction: allocates the ring and, unless the rates
    /// match (passthrough), `PHASES + 1` normalized sinc kernels. Nothing
    /// allocates afterwards.
    ///
    /// # Errors
    ///
    /// [`ResampleError::Rate`] when a rate is outside `8_000..=384_000` or
    /// `channels` is zero.
    pub fn new(input_rate: u32, output_rate: u32, channels: usize) -> Result<Self, ResampleError> {
        if !(8_000..=384_000).contains(&input_rate)
            || !(8_000..=384_000).contains(&output_rate)
            || channels == 0
        {
            return Err(ResampleError::Rate);
        }
        let kernels = if input_rate == output_rate {
            Box::default()
        } else {
            // Copied from crates/audio/moiren-audio-clock/src/resample.rs:
            // windowed-sinc with a Blackman-Harris family window and
            // per-phase unit normalization, which pins DC gain to exactly 1.
            let cutoff = (f64::from(output_rate) / f64::from(input_rate)).min(1.0) * 0.94;
            let mut tables = vec![[0.0; TAPS]; PHASES + 1].into_boxed_slice();
            for (phase, kernel) in tables.iter_mut().enumerate() {
                let fraction = phase as f64 / PHASES as f64;
                let mut sum = 0.0;
                for (tap, coefficient) in kernel.iter_mut().enumerate() {
                    let distance = tap as f64 - (HALF - 1) as f64 - fraction;
                    let x = PI * distance * cutoff;
                    let sinc = if x.abs() < 1e-12 { 1.0 } else { x.sin() / x };
                    let window = 0.42
                        + 0.5 * (PI * distance / HALF as f64).cos()
                        + 0.08 * (2.0 * PI * distance / HALF as f64).cos();
                    *coefficient = cutoff * sinc * window.max(0.0);
                    sum += *coefficient;
                }
                for coefficient in kernel.iter_mut() {
                    *coefficient /= sum;
                }
            }
            tables
        };
        Ok(Self {
            channels,
            input_rate,
            output_rate,
            kernels,
            frames: vec![0.0; Self::CAPACITY_FRAMES * channels].into_boxed_slice(),
            head: 0,
            written: HALF,
            pos_units: HALF as u128 * u128::from(output_rate),
        })
    }

    pub fn input_rate(&self) -> u32 {
        self.input_rate
    }

    pub fn output_rate(&self) -> u32 {
        self.output_rate
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Append interleaved input frames and push every output frame whose
    /// whole 32-tap window lies inside the retained history plus this input;
    /// the rest waits for the next call or [`Resampler::flush`]. Returns the
    /// number of output frames appended to `out`. FIR history survives
    /// between calls and this function never allocates.
    ///
    /// At most [`Self::MAX_INPUT_FRAMES`] frames are accepted per call;
    /// excess frames are ignored (debug builds assert). `input.len()` must
    /// be a multiple of `channels`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) -> usize {
        let total_frames = input.len() / self.channels;
        let frames = total_frames.min(Self::MAX_INPUT_FRAMES);
        debug_assert_eq!(
            frames, total_frames,
            "process accepts at most MAX_INPUT_FRAMES frames per call"
        );
        debug_assert_eq!(
            input.len() % self.channels,
            0,
            "interleaved input must be whole frames"
        );
        let before = out.len();
        if self.kernels.is_empty() {
            out.extend_from_slice(&input[..frames * self.channels]);
        } else {
            self.append(&input[..frames * self.channels], frames);
            self.produce(out, false);
            self.drop_dead();
        }
        (out.len() - before) / self.channels
    }

    /// End of stream: drain the filter tail, reading past the final input
    /// frame as silence, so the total output lands within one kernel length
    /// of `floor(input_frames * output_rate / input_rate)`. Same-rate
    /// passthrough has no tail and emits nothing.
    pub fn flush(&mut self, out: &mut Vec<f32>) -> usize {
        let before = out.len();
        if !self.kernels.is_empty() {
            self.produce(out, true);
            self.drop_dead();
        }
        (out.len() - before) / self.channels
    }

    /// Clear stream history for a new segment or seek without releasing or
    /// reallocating any storage.
    pub fn reset(&mut self) {
        self.head = 0;
        self.written = HALF;
        self.pos_units = HALF as u128 * u128::from(self.output_rate);
        self.frames.fill(0.0);
    }

    /// Copy `frames` interleaved frames into the ring. Callers keep at most
    /// `TAPS - 1` frames plus one rational step of history, so the live
    /// range always fits the fixed capacity.
    fn append(&mut self, input: &[f32], frames: usize) {
        debug_assert!(self.written - self.head + frames <= Self::CAPACITY_FRAMES);
        for j in 0..frames {
            let slot = ((self.written + j) % Self::CAPACITY_FRAMES) * self.channels;
            self.frames[slot..slot + self.channels]
                .copy_from_slice(&input[j * self.channels..(j + 1) * self.channels]);
        }
        self.written += frames;
    }

    /// Produce outputs while the whole FIR window is inside the written
    /// region. With `tail`, centers before `written` are also produced and
    /// missing samples read as silence (end-of-stream drain).
    fn produce(&mut self, out: &mut Vec<f32>, tail: bool) {
        let output_rate = u128::from(self.output_rate);
        loop {
            let center = (self.pos_units / output_rate) as usize;
            if tail {
                if center >= self.written {
                    break;
                }
            } else if center + HALF + 1 > self.written || center < self.head + HALF - 1 {
                break;
            }
            let phase = ((self.pos_units % output_rate) * PHASES as u128 / output_rate) as usize;
            let kernel = &self.kernels[phase];
            let window_start = center - (HALF - 1);
            for channel in 0..self.channels {
                let mut acc = 0.0f64;
                for (tap, coefficient) in kernel.iter().enumerate() {
                    let index = window_start + tap;
                    if index >= self.written {
                        // Only reachable while draining: silence past EOF.
                        continue;
                    }
                    debug_assert!(index >= self.head);
                    acc += coefficient
                        * f64::from(
                            self.frames[(index % Self::CAPACITY_FRAMES) * self.channels + channel],
                        );
                }
                out.push(acc as f32);
            }
            self.pos_units += u128::from(self.input_rate);
        }
    }

    /// Release frames no future window can reach: everything before the
    /// next output's window start. Bounding the retained history this way
    /// keeps the fixed ring from overflowing without reallocation.
    fn drop_dead(&mut self) {
        let center = (self.pos_units / u128::from(self.output_rate)) as usize;
        let dead = center.saturating_sub(HALF - 1).min(self.written);
        self.head = self.head.max(dead);
    }
}

#[cfg(test)]
fn sine(amplitude: f64, freq_hz: f64, rate: u32, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|n| (amplitude * (2.0 * PI * freq_hz * n as f64 / f64::from(rate)).sin()) as f32)
        .collect()
}

/// Feed the whole interleaved slice through `process` in max-size chunks,
/// the way a decode loop would.
#[cfg(test)]
fn process_all(resampler: &mut Resampler, input: &[f32], out: &mut Vec<f32>) -> usize {
    let channels = resampler.channels();
    let mut frames = 0;
    for chunk in input.chunks(Resampler::MAX_INPUT_FRAMES * channels) {
        frames += resampler.process(chunk, out);
    }
    frames
}

/// Single-bin DFT (Goertzel) amplitude of `freq_hz`; exact when the window
/// spans whole cycles of the tone.
#[cfg(test)]
fn goertzel_amplitude(samples: &[f32], rate: u32, freq_hz: f64) -> f64 {
    let n = samples.len() as f64;
    let omega = 2.0 * PI * freq_hz / f64::from(rate);
    let coeff = 2.0 * omega.cos();
    let (mut s1, mut s2) = (0.0, 0.0);
    for &sample in samples {
        let s0 = f64::from(sample) + coeff * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    let power = s1 * s1 + s2 * s2 - coeff * s1 * s2;
    2.0 * power.sqrt() / n
}

/// Frequency (integer Hz) with the strongest single-bin amplitude in
/// `low_hz..=high_hz`.
#[cfg(test)]
fn dominant_frequency(samples: &[f32], rate: u32, low_hz: f64, high_hz: f64) -> f64 {
    let mut best_freq = low_hz;
    let mut best_amp = 0.0;
    let mut freq = low_hz;
    while freq <= high_hz {
        let amp = goertzel_amplitude(samples, rate, freq);
        if amp > best_amp {
            best_amp = amp;
            best_freq = freq;
        }
        freq += 1.0;
    }
    best_freq
}

#[cfg(test)]
fn floor_ratio_frames(input_frames: usize, input_rate: u32, output_rate: u32) -> i64 {
    (input_frames as u128 * u128::from(output_rate) / u128::from(input_rate)) as i64
}

#[test]
fn passthrough_copies_interleaved_samples_exactly_and_flush_emits_nothing() {
    let mut resampler = Resampler::new(48_000, 48_000, 2).unwrap();
    assert_eq!(resampler.input_rate(), 48_000);
    assert_eq!(resampler.output_rate(), 48_000);
    assert_eq!(resampler.channels(), 2);
    let mono = sine(0.5, 997.0, 48_000, 4_096);
    let input: Vec<f32> = mono.iter().flat_map(|&s| [s, s]).collect();
    let mut out = Vec::new();
    let frames = resampler.process(&input, &mut out);
    assert_eq!(frames, 4_096);
    assert_eq!(out, input);
    assert_eq!(resampler.flush(&mut out), 0);
    assert_eq!(out, input);
}

/// The accuracy verdicts from here on each filter about a second of audio
/// through the 32-tap kernel. They are native-only: Miri emulates floating
/// point in software, so one of them costs minutes inside a CI Miri job that
/// already spends half of its hour on the rest of the engine suite, and the
/// kernel is plain safe arithmetic with no memory contract for Miri to
/// check. Miri keeps the copy path, the rational output position and the
/// argument validation.
#[test]
#[cfg_attr(miri, ignore = "filters a whole second of audio: minutes under Miri")]
fn upsample_44k1_to_48k_preserves_1khz_tone_frequency_amplitude_and_frame_count() {
    let input = sine(0.5, 1000.0, 44_100, 44_100);
    let mut resampler = Resampler::new(44_100, 48_000, 1).unwrap();
    let mut out = Vec::new();
    let frames = process_all(&mut resampler, &input, &mut out);
    let tail = resampler.flush(&mut out);
    let total = (frames + tail) as i64;
    assert!((total - 48_000).abs() <= TAPS as i64);
    assert!(out.iter().all(|s| s.is_finite()));
    // 43_968 = 916 whole cycles of 1 kHz @ 48 kHz, so the single bin at
    // 1000 Hz captures the full amplitude without leakage.
    let interior = &out[2_000..2_000 + 43_968];
    let amplitude = goertzel_amplitude(interior, 48_000, 1000.0);
    let error_db = 20.0 * (amplitude / 0.5).abs().log10();
    assert!(
        error_db.abs() < 1.0,
        "amplitude {amplitude} off by {error_db} dB"
    );
    let peak = dominant_frequency(interior, 48_000, 985.0, 1015.0);
    assert!((peak - 1000.0).abs() <= 10.0, "dominant frequency {peak}");
}

#[test]
#[cfg_attr(miri, ignore = "filters a whole second of audio: minutes under Miri")]
fn downsample_48k_to_44k1_preserves_1khz_tone_frequency_amplitude_and_frame_count() {
    let input = sine(0.5, 1000.0, 48_000, 48_000);
    let mut resampler = Resampler::new(48_000, 44_100, 1).unwrap();
    let mut out = Vec::new();
    let frames = process_all(&mut resampler, &input, &mut out);
    let tail = resampler.flush(&mut out);
    let total = (frames + tail) as i64;
    assert!((total - 44_100).abs() <= TAPS as i64);
    assert!(out.iter().all(|s| s.is_finite()));
    // 43_218 = 980 whole cycles of 1 kHz @ 44.1 kHz.
    let interior = &out[400..400 + 43_218];
    let amplitude = goertzel_amplitude(interior, 44_100, 1000.0);
    let error_db = 20.0 * (amplitude / 0.5).abs().log10();
    assert!(
        error_db.abs() < 1.0,
        "amplitude {amplitude} off by {error_db} dB"
    );
    let peak = dominant_frequency(interior, 44_100, 985.0, 1015.0);
    assert!((peak - 1000.0).abs() <= 10.0, "dominant frequency {peak}");
}

#[test]
#[cfg_attr(miri, ignore = "filters a whole second of audio: minutes under Miri")]
fn dc_input_holds_unit_gain_across_the_interior_of_the_stream() {
    for (input_rate, output_rate, input_frames) in
        [(44_100u32, 48_000u32, 44_100usize), (8_000, 384_000, 8_000)]
    {
        let input = vec![1.0f32; input_frames * 2];
        let mut resampler = Resampler::new(input_rate, output_rate, 2).unwrap();
        let mut out = Vec::new();
        process_all(&mut resampler, &input, &mut out);
        resampler.flush(&mut out);
        assert!(out.iter().all(|s| s.is_finite()));
        let trim = 2_000;
        assert!(out.len() > 2 * trim);
        for &sample in &out[trim..out.len() - trim] {
            assert!((sample - 1.0).abs() <= 1e-4, "DC gain drifted to {sample}");
        }
    }
}

#[test]
#[cfg_attr(miri, ignore = "filters a whole second of audio: minutes under Miri")]
fn resampled_outputs_stay_finite_at_extreme_rate_ratios() {
    // 48x up: 8 kHz -> 384 kHz.
    let up_input = sine(0.25, 500.0, 8_000, 1_600);
    let mut resampler = Resampler::new(8_000, 384_000, 1).unwrap();
    let mut out = Vec::new();
    let frames = process_all(&mut resampler, &up_input, &mut out);
    let tail = resampler.flush(&mut out);
    assert!((frames + tail) as i64 - floor_ratio_frames(1_600, 8_000, 384_000) <= TAPS as i64);
    assert!(out.iter().all(|s| s.is_finite()));
    // 48x down: 384 kHz -> 8 kHz.
    let down_input = sine(0.25, 500.0, 384_000, 76_800);
    let mut resampler = Resampler::new(384_000, 8_000, 1).unwrap();
    let mut out = Vec::new();
    let frames = process_all(&mut resampler, &down_input, &mut out);
    let tail = resampler.flush(&mut out);
    assert!((frames + tail) as i64 - floor_ratio_frames(76_800, 384_000, 8_000) <= TAPS as i64);
    assert!(out.iter().all(|s| s.is_finite()));
}

#[test]
fn impulse_lands_on_the_exact_rational_output_position_without_drift() {
    let mut input = vec![0.0f32; 1_000];
    input[480] = 1.0;
    let mut resampler = Resampler::new(48_000, 44_100, 1).unwrap();
    let mut out = Vec::new();
    process_all(&mut resampler, &input, &mut out);
    resampler.flush(&mut out);
    // Output frame k is centered at HALF + k*48000/44100; the impulse at
    // input frame 480 lines up exactly with k = 441, with zero fractional
    // error because 480*44100 = 441*48000.
    let peak_index = out
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(index, _)| index)
        .unwrap();
    let gain = out[peak_index];
    assert_eq!(peak_index, 441);
    assert!(gain > 0.5, "impulse gain {gain}");
}

#[test]
#[cfg_attr(miri, ignore = "filters a whole second of audio: minutes under Miri")]
fn reset_lets_the_resampler_reuse_storage_for_an_identical_stream() {
    let input = sine(0.5, 997.0, 44_100, 4_410);
    let mut resampler = Resampler::new(44_100, 48_000, 2).unwrap();
    let mut first = Vec::new();
    process_all(&mut resampler, &input, &mut first);
    resampler.flush(&mut first);
    resampler.reset();
    let mut second = Vec::new();
    process_all(&mut resampler, &input, &mut second);
    resampler.flush(&mut second);
    assert!(!first.is_empty());
    assert_eq!(first, second);
}

#[test]
#[cfg_attr(miri, ignore = "filters a whole second of audio: minutes under Miri")]
fn irregular_chunks_feed_the_identical_output_as_one_single_call() {
    let input = sine(0.5, 997.0, 44_100, 5_000);
    let mut single_resampler = Resampler::new(44_100, 48_000, 1).unwrap();
    let mut single = Vec::new();
    single_resampler.process(&input, &mut single);
    single_resampler.flush(&mut single);
    let mut chunked_resampler = Resampler::new(44_100, 48_000, 1).unwrap();
    let mut chunked = Vec::new();
    let mut fed = 0;
    for take in [7usize, 257, 1, 999, 500] {
        chunked_resampler.process(&input[fed..fed + take], &mut chunked);
        fed += take;
    }
    chunked_resampler.process(&input[fed..], &mut chunked);
    chunked_resampler.flush(&mut chunked);
    assert_eq!(single, chunked);
    let want = floor_ratio_frames(5_000, 44_100, 48_000);
    assert!((single.len() as i64 - want).abs() <= TAPS as i64);
}

#[test]
#[cfg_attr(miri, ignore = "filters a whole second of audio: minutes under Miri")]
fn total_frames_after_flush_match_the_input_ratio_within_kernel_length() {
    for (input_rate, output_rate, input_frames) in [
        (44_100u32, 48_000u32, 1_000usize),
        (48_000, 44_100, 1_000),
        (8_000, 384_000, 300),
        (384_000, 8_000, 30_000),
        (48_000, 48_000, 999),
    ] {
        let mono = sine(0.3, 750.0, input_rate, input_frames);
        let input: Vec<f32> = mono.iter().flat_map(|&s| [s, s]).collect();
        let mut resampler = Resampler::new(input_rate, output_rate, 2).unwrap();
        let mut out = Vec::new();
        let frames = process_all(&mut resampler, &input, &mut out);
        let tail = resampler.flush(&mut out);
        let want = floor_ratio_frames(input_frames, input_rate, output_rate);
        assert!(
            (frames + tail) as i64 - want <= TAPS as i64,
            "{input_rate}->{output_rate}: {frames}+{tail} vs {want}"
        );
    }
}

#[test]
fn rates_outside_8k_384k_or_zero_channels_reject_with_rate_error() {
    assert!(matches!(
        Resampler::new(7_999, 48_000, 2),
        Err(ResampleError::Rate)
    ));
    assert!(matches!(
        Resampler::new(48_000, 384_001, 2),
        Err(ResampleError::Rate)
    ));
    assert!(matches!(
        Resampler::new(0, 48_000, 2),
        Err(ResampleError::Rate)
    ));
    assert!(matches!(
        Resampler::new(48_000, 48_000, 0),
        Err(ResampleError::Rate)
    ));
    assert!(Resampler::new(8_000, 384_000, 1).is_ok());
    assert!(Resampler::new(384_000, 8_000, 6).is_ok());
}

#[test]
#[cfg_attr(miri, ignore = "filters a whole second of audio: minutes under Miri")]
fn max_size_call_matches_the_ratio_contract_within_fixed_storage() {
    let input = vec![1.0f32; Resampler::MAX_INPUT_FRAMES * 2];
    let mut resampler = Resampler::new(44_100, 48_000, 2).unwrap();
    let mut out = Vec::new();
    let frames = resampler.process(&input, &mut out);
    let tail = resampler.flush(&mut out);
    let want = floor_ratio_frames(Resampler::MAX_INPUT_FRAMES, 44_100, 48_000);
    assert!((frames + tail) as i64 - want <= TAPS as i64);
    assert!(out.iter().all(|s| s.is_finite()));
}
