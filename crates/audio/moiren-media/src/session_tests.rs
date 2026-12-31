//! Behavior tests for the playback session: real worker threads, a
//! control-side stand-in for the audio callback (deadline + polling, no
//! filesystem access — fixtures are embedded, the second frequency is
//! synthesized in memory).

use std::{
    io::{Cursor, Read, Seek, SeekFrom},
    path::PathBuf,
    sync::{Mutex, mpsc},
    time::{Duration, Instant},
};

use symphonia::core::io::MediaSource;

use super::*;

use moiren_engine::{
    boundary::RtAudioSource,
    buffer::{BufferArena, BufferSlotLayout, PortAccess, PreparedIo, ProcessIo},
    media::{MediaSettings, media_source},
    processor::ProcessContext,
    sample::ProcessingSample,
};

use crate::{MediaError, decode::Decoder};

const WAV: &[u8] = include_bytes!("../tests/fixtures/media/tone-440-8k-2s.wav");
const TRUNCATED_MP3: &[u8] = include_bytes!("../tests/fixtures/media/truncated-440-8k.mp3");

/// The fixture's native rate. Most tests run the pipeline at this rate so
/// the resampler is a passthrough and every frame count is exact.
const RATE: u32 = 8_000;
/// Consumer read granularity, comfortably below the high watermark of the
/// transport used here.
const BLOCK: usize = 256;
const RING_FRAMES: usize = 4_096;
const TOTAL_FRAMES: u64 = 16_000;

fn test_deadline() -> Instant {
    Instant::now() + Duration::from_secs(if cfg!(miri) { 300 } else { 20 })
}

fn tiny_pause() -> Duration {
    if cfg!(miri) {
        Duration::from_millis(2)
    } else {
        Duration::from_micros(200)
    }
}

/// Polls a standalone session (one the `Rig` does not own, e.g. a successor
/// spawned on a reclaimed feed) until `pred` holds or the deadline passes.
fn wait_for_session(
    session: &PlaybackSession,
    deadline: Instant,
    mut pred: impl FnMut(&PlaybackStatus) -> bool,
) -> PlaybackStatus {
    loop {
        let status = session.status();
        if pred(&status) {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "deadline exceeded waiting: {status:?}"
        );
        std::thread::sleep(tiny_pause());
    }
}

/// Wraps fixture bytes in an in-memory seekable source.
fn box_cursor(bytes: &[u8]) -> Box<dyn symphonia::core::io::MediaSource> {
    Box::new(Cursor::new(bytes.to_vec()))
}

/// Renders a standard PCM s16 mono WAV in memory, so the track-switch test
/// gets a second frequency without adding a fixture file. Same amplitude
/// scale as the rendered fixtures (0.0625).
fn sine_wav_bytes(freq_hz: f64, seconds: f64) -> Vec<u8> {
    let frames = (f64::from(RATE) * seconds) as usize;
    let data_len = frames * 2;
    let mut out = Vec::with_capacity(44 + data_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    for frame in 0..frames {
        let t = frame as f64 / f64::from(RATE);
        let sample = (2.0 * std::f64::consts::PI * freq_hz * t).sin() * 0.0625;
        out.extend_from_slice(&((sample * 32767.0).round() as i16).to_le_bytes());
    }
    out
}

/// Single-bin DFT (Goertzel) amplitude of `freq_hz`.
fn goertzel_amplitude(samples: &[f64], rate: u32, freq_hz: f64) -> f64 {
    let n = samples.len() as f64;
    let omega = 2.0 * std::f64::consts::PI * freq_hz / f64::from(rate);
    let coeff = 2.0 * omega.cos();
    let (mut s1, mut s2) = (0.0, 0.0);
    for &sample in samples {
        let s0 = sample + coeff * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    let power = s1 * s1 + s2 * s2 - coeff * s1 * s2;
    2.0 * power.sqrt() / n
}

fn rms(samples: &[f64]) -> f64 {
    (samples.iter().map(|s| s * s).sum::<f64>() / samples.len() as f64).sqrt()
}

/// The last block read: the one whose frames moved the position past a
/// predicate. Silence pumped while the worker had not taken a command yet is
/// not part of the verdict: under load the test thread can outrun the
/// worker by any number of those blocks.
fn last_block(heard: &[f64]) -> &[f64] {
    &heard[heard.len().saturating_sub(BLOCK)..]
}

/// How long a staged test lets the worker finish an open it is not blocked
/// on, before checking that the switch is still held. Generous against a
/// loaded machine; the checks behind it hold for as long as the hold lasts.
const VERDICT_WINDOW: Duration = Duration::from_millis(300);

/// A control-side stand-in for the audio callback: one prepared output slot
/// and paced reads. A read is only issued when the ring can serve it whole,
/// so a consumer this fast can never cause an underrun.
struct Rig {
    session: PlaybackSession,
    source: moiren_engine::media::MediaSource,
    arena: BufferArena<f32>,
    io: PreparedIo,
    ctx: ProcessContext,
    /// Everything ever served, for spectral checks.
    collected: Vec<f64>,
    /// Per-read slices, so silence gaps are observable as chunk boundaries.
    chunks: Vec<Vec<f64>>,
    served_frames: u64,
    trace: Vec<u64>,
    /// Optional per-block pacing. A switch test must consume at roughly real
    /// time so the load command genuinely interrupts the old track mid-play
    /// instead of overtaking it; everything else runs unpaced for speed.
    pace: Option<Duration>,
}

impl Rig {
    fn new(processing_rate: u32) -> Self {
        let (source, feed) = media_source(
            1,
            MediaSettings {
                buffer_frames: RING_FRAMES,
            },
        )
        .expect("valid transport");
        let session = PlaybackSession::spawn(feed, processing_rate).expect("worker spawns");
        let arena = BufferArena::<f32>::new(
            &[BufferSlotLayout {
                channels: 1,
                capacity_frames: BLOCK,
            }],
            BLOCK * 4,
        )
        .expect("arena");
        let io = arena
            .prepare_io(&[PortAccess::Write {
                port: 0,
                slot: arena.slot(0).expect("one slot"),
            }])
            .expect("prepared io");
        let ctx = ProcessContext {
            timeline_epoch: 1,
            timeline_start: 0,
            frames: BLOCK,
            processing_sr: f64::from(processing_rate),
        };
        Self {
            session,
            source,
            arena,
            io,
            ctx,
            collected: Vec::new(),
            chunks: Vec::new(),
            served_frames: 0,
            trace: Vec::new(),
            pace: None,
        }
    }

    /// One RT-style read of at most `block` frames, sized to whatever the
    /// ring can serve whole right now. The output is zeroed first, mirroring
    /// an adapter that prepares silence before the source runs.
    fn pump(&mut self, block: usize) -> Vec<f64> {
        // `queued_frames` peeks at the queue without consuming anything, so
        // the read is sized to exactly what the ring can serve whole.
        let available = self.source.queued_frames();
        let frames = available.min(block);
        if frames == 0 {
            return Vec::new();
        }
        let (served, plane) = self
            .arena
            .with_io(&self.io, 0..frames, |io| {
                let ProcessIo::Separate { mut outputs, .. } = io else {
                    panic!("expected a separate prepared output");
                };
                let mut block = outputs.get_mut(0).expect("one prepared output");
                for channel in block.channels_mut() {
                    channel.fill(f32::ZERO);
                }
                let report = self.source.read(&self.ctx, block);
                assert_eq!(
                    report.transferred_frames, frames,
                    "a consumer sized by the queue is always served whole"
                );
                let block = outputs.get_mut(0).expect("one prepared output");
                let plane: Vec<f64> = block.channel(0)[..frames]
                    .iter()
                    .map(|sample| sample.to_f64())
                    .collect();
                (report.transferred_frames as u64, plane)
            })
            .expect("prepared io");
        self.served_frames += served;
        plane
    }

    /// Polls `status()` until `pred` holds or the deadline passes.
    fn wait_for(
        &self,
        deadline: Instant,
        mut pred: impl FnMut(&PlaybackStatus) -> bool,
    ) -> PlaybackStatus {
        loop {
            let status = self.session.status();
            if pred(&status) {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "deadline exceeded waiting: {status:?}"
            );
            std::thread::sleep(tiny_pause());
        }
    }

    /// Pumps blocks until `done(status, served)` holds or the deadline
    /// passes; returns everything read during this call.
    fn pump_while(
        &mut self,
        block: usize,
        deadline: Instant,
        mut done: impl FnMut(&PlaybackStatus, u64) -> bool,
    ) -> Vec<f64> {
        let mut out = Vec::new();
        loop {
            let status = self.session.status();
            self.trace.push(status.position_frames);
            if done(&status, self.served_frames) {
                return out;
            }
            assert!(
                Instant::now() < deadline,
                "deadline exceeded: {status:?} served {} frames",
                self.served_frames
            );
            let plane = self.pump(block);
            if plane.is_empty() {
                std::thread::sleep(tiny_pause());
            } else {
                self.chunks.push(plane.clone());
                self.collected.extend_from_slice(&plane);
                out.extend_from_slice(&plane);
                if let Some(pace) = self.pace {
                    std::thread::sleep(pace);
                }
            }
        }
    }

    fn assert_position_monotonic(&self) {
        for window in self.trace.windows(2) {
            assert!(
                window[1] >= window[0],
                "position must never move backwards: {} -> {}",
                window[0],
                window[1]
            );
        }
    }

    /// The gate the RT side is reading right now.
    fn gate(&self) -> MediaGate {
        self.source.gate()
    }

    /// Pumps until the gate reads `gate`: a ring that has to be discarded
    /// only empties through reads, and the worker only settles the gate once
    /// it is empty.
    fn pump_until_gate(&mut self, gate: MediaGate, deadline: Instant) {
        while self.gate() != gate {
            let status = self.session.status();
            assert!(
                Instant::now() < deadline,
                "deadline exceeded waiting for the gate: {status:?}"
            );
            self.pump(BLOCK);
            std::thread::sleep(tiny_pause());
        }
    }
}

/// The playback tests from here on pace two threads against each other on
/// real time: the worker sleeps for audio-time durations and the consumer
/// polls against wall-clock deadlines. Miri only advances its clock while
/// every thread is blocked, so a worker sleep outlasts a consumer that
/// drains the ring in no time at all, and the deadlines expire long before
/// a track ends (after minutes of wall clock per test on top). They are
/// native-only; Miri keeps the scheduling-rule test and the three session
/// tests that need no paced playback.
#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn autoplayed_track_reaches_finished_with_monotonic_position_and_no_underruns() {
    // 2x upsampling exercises the resampler path; the other tests run at the
    // fixture rate (passthrough) to keep the frame math exact.
    let mut rig = Rig::new(16_000);
    rig.session.load_source(box_cursor(WAV), true);
    let deadline = test_deadline();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    let read = rig.pump_while(BLOCK, deadline, |status, _| {
        status.state != PlaybackState::Playing
    });

    let status = rig.session.status();
    assert_eq!(status.state, PlaybackState::Finished, "{status:?}");
    assert_eq!(status.error, None);
    let total = status.total_frames.expect("wav advertises a length");
    assert_eq!(total, 32_000, "16000 source frames at 2x");
    // The flush of the resampler tail is bounded by the kernel length, so
    // the produced total lands within a few dozen frames of the ideal 2x.
    assert!(
        status.position_frames.abs_diff(total) <= 64,
        "final position {} must land on the total {total}",
        status.position_frames
    );
    assert_eq!(status.underruns, 0, "a queue-paced consumer never starves");
    assert_eq!(read.len() as u64, status.position_frames);
    rig.assert_position_monotonic();
    let interior = &read[2_048..read.len() - 2_048];
    assert!(rms(interior) > 0.02, "the tone must be audible");
    let amplitude = goertzel_amplitude(interior, 16_000, 440.0);
    assert!(
        (0.03..=0.09).contains(&amplitude),
        "440 Hz survives the resample: {amplitude}"
    );
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn paused_output_is_silent_and_frozen_then_play_resumes_and_finishes() {
    let mut rig = Rig::new(RATE);
    rig.session.load_source(box_cursor(WAV), true);
    let deadline = test_deadline();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    rig.pump_while(BLOCK, deadline, |status, _| status.position_frames >= 4_000);

    rig.session.pause();
    let paused = rig.wait_for(deadline, |status| status.state == PlaybackState::Paused);
    let frozen_at = paused.position_frames;
    assert!(frozen_at >= 4_000);
    // Paused reads stay silent, consume nothing and never move the position.
    for _ in 0..4 {
        let plane = rig.pump(BLOCK);
        assert!(
            plane.iter().all(|sample| *sample == 0.0),
            "paused output is silent"
        );
        assert_eq!(rig.session.status().position_frames, frozen_at);
    }

    rig.session.play();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    let read = rig.pump_while(BLOCK, deadline, |status, _| {
        status.state != PlaybackState::Playing
    });
    let status = rig.session.status();
    assert_eq!(status.state, PlaybackState::Finished, "{status:?}");
    assert_eq!(status.underruns, 0);
    assert!(read.iter().any(|sample| sample.abs() > 0.01));
    // Resuming continued the same track: exactly the unheard remainder was
    // served, not a restarted track, and the listener-heard position
    // survives the pause — it ends at the track's full length.
    let expected_remainder = TOTAL_FRAMES - frozen_at;
    assert!(
        (read.len() as u64).abs_diff(expected_remainder) <= BLOCK as u64,
        "served {} after resume, expected ~{expected_remainder}",
        read.len()
    );
    assert!(
        status.position_frames.abs_diff(TOTAL_FRAMES) <= 64,
        "final position {} must equal the total {TOTAL_FRAMES}",
        status.position_frames
    );
    rig.assert_position_monotonic();
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn loop_current_replays_the_track_until_disabled_then_finishes() {
    let mut rig = Rig::new(RATE);
    rig.session.set_loop_current(true);
    assert!(rig.session.status().loop_current, "the flag echoes on");
    rig.session.load_source(box_cursor(WAV), true);
    let deadline = test_deadline();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    // Well past two laps of the 2 s track.
    rig.pump_while(BLOCK, deadline, |_, served| served >= 40_000);

    let mid = rig.session.status();
    assert_eq!(mid.state, PlaybackState::Playing, "looping never finishes");
    assert_eq!(mid.error, None);
    assert_eq!(mid.underruns, 0);
    // Every rewind is a track boundary: the listener-heard position returns
    // to ~0 and climbs again. Two and a half laps of the 2 s track must show
    // at least two such wraps in the position trace.
    let wraps = rig
        .trace
        .windows(2)
        .filter(|window| window[0] > 12_000 && window[1] < 4_000)
        .count();
    assert!(
        wraps >= 2,
        "expected at least two lap wraps, trace tail: {:?}",
        &rig.trace[rig.trace.len().saturating_sub(32)..]
    );
    let recent = &rig.collected[rig.collected.len() - 8_000..];
    assert!(rms(recent) > 0.02, "the loop keeps producing sound");

    rig.session.set_loop_current(false);
    assert!(!rig.session.status().loop_current, "the flag echoes off");
    rig.pump_while(BLOCK, deadline, |status, _| {
        status.state != PlaybackState::Playing
    });
    assert_eq!(rig.session.status().state, PlaybackState::Finished);
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn loading_another_track_mid_play_replaces_the_old_frequency_after_one_transition_block() {
    let mut rig = Rig::new(RATE);
    rig.session.load_source(box_cursor(WAV), true);
    let deadline = test_deadline();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    rig.pump_while(BLOCK, deadline, |status, _| status.position_frames >= 8_000);
    assert_eq!(rig.session.status().state, PlaybackState::Playing);

    // Park the worker behind a mostly full ring before switching. The switch
    // only drains when old audio is still queued: if the ring happened to be
    // empty when the worker took the command, it would open the new track
    // at once and no silent read would ever be observable (a loaded machine
    // can drain the ring between two of our reads). A queued high watermark
    // makes the drain — and with it the silent gap — a certainty.
    let parked_at = RING_FRAMES * 7 / 10;
    while rig.source.queued_frames() < parked_at {
        assert!(
            Instant::now() < deadline,
            "the worker never filled the ring: {} frames queued",
            rig.source.queued_frames()
        );
        std::thread::sleep(tiny_pause());
    }

    rig.session
        .load_source(box_cursor(&sine_wav_bytes(1_000.0, 1.0)), true);
    // Pace the consumer at roughly half real time so the drain of the queued
    // old audio and the prefill of the new track are read in distinct
    // blocks: the worker holds the gate at Draining while the old audio is
    // still queued, and the queued audio leaves as silence. Pump through the
    // whole switch (drain gap and prefill are silent spans under a Paused
    // state) until the new track reaches a terminal verdict.
    rig.pace = Some(Duration::from_millis(16));
    rig.pump_while(BLOCK, deadline, |status, _| {
        status.state == PlaybackState::Finished || status.state == PlaybackState::Failed
    });
    let status = rig.session.status();
    assert_eq!(status.state, PlaybackState::Finished, "{status:?}");

    let silent = |chunk: &Vec<f64>| chunk.iter().all(|sample| *sample == 0.0);
    // The switch must pass through a silent drain gap.
    let first_silent = rig
        .chunks
        .iter()
        .position(silent)
        .expect("the switch shows a silent drain gap");
    let last_silent = rig
        .chunks
        .iter()
        .rposition(silent)
        .expect("the switch shows a silent drain gap");
    assert!(
        last_silent + 1 < rig.chunks.len(),
        "audible audio resumes after the gap"
    );

    // Everything audible before the gap is the old tone only.
    let audible_before: Vec<f64> = rig.chunks[..first_silent]
        .iter()
        .flat_map(|chunk| chunk.iter().copied())
        .collect();
    assert!(
        audible_before.len() > 2_048,
        "the old track actually played"
    );
    let old = goertzel_amplitude(&audible_before, RATE, 440.0);
    let new_before = goertzel_amplitude(&audible_before, RATE, 1_000.0);
    assert!(old > 0.03, "440 Hz dominates before the switch: {old}");
    assert!(
        new_before < 0.01,
        "no 1000 Hz before the switch: {new_before}"
    );

    // After the gap (plus one tolerated transition block) only the new tone.
    let skip = (last_silent + 2).min(rig.chunks.len());
    let after: Vec<f64> = rig.chunks[skip..]
        .iter()
        .flat_map(|chunk| chunk.iter().copied())
        .collect();
    assert!(after.len() > 2_048, "the new track actually played");
    let old_after = goertzel_amplitude(&after, RATE, 440.0);
    let new_after = goertzel_amplitude(&after, RATE, 1_000.0);
    assert!(
        old_after < 0.01,
        "no old-frequency content after the switch: {old_after}"
    );
    assert!(new_after > 0.03, "1000 Hz dominates after: {new_after}");
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn reattach_continues_from_the_heard_position_on_the_new_feed() {
    let mut rig = Rig::new(RATE);
    rig.session.load_source(box_cursor(WAV), true);
    let deadline = test_deadline();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    rig.pump_while(BLOCK, deadline, |status, _| status.position_frames >= 8_000);

    // Stop consuming and snapshot the listener state right before the swap.
    let heard = rig.session.status().position_frames;
    let backlog = rig.source.queued_frames() as u64;
    assert!(heard >= 8_000);

    let (source2, feed2) = media_source(
        1,
        MediaSettings {
            buffer_frames: RING_FRAMES,
        },
    )
    .expect("valid transport");
    assert_eq!(
        rig.session
            .reattach(feed2, RATE)
            .map_err(|refusal| refusal.reason()),
        Ok(())
    );
    // The retired feed's RT half goes away with it, just like a swapped plan.
    rig.source = source2;

    // The swap is complete only when the worker opens the new transport's
    // gate, which happens after the seek and the prefill. Reading earlier
    // would see idle-gate silence (reported as full frames, nothing
    // consumed) and pollute the served count below, so wait for the gate
    // itself. The gate is read through the engine's control-side accessor.
    loop {
        if rig.source.gate() == MediaGate::Playing {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "deadline exceeded waiting for the swapped gate"
        );
        std::thread::sleep(tiny_pause());
    }
    // Position continuity: the new span starts at the heard mark instead of
    // rewinding to zero — the boundary re-anchored `(origin, baseline)` with
    // the first seeked frame queued on the new ring.
    let resumed = rig.session.status();
    assert!(
        resumed.position_frames.abs_diff(heard) <= BLOCK as u64 + 64,
        "position after swap {} must continue from the heard {heard}",
        resumed.position_frames
    );
    let read = rig.pump_while(BLOCK, deadline, |status, _| {
        status.state != PlaybackState::Playing
    });
    let status = rig.session.status();
    assert_eq!(status.state, PlaybackState::Finished, "{status:?}");
    assert!(
        status.position_frames.abs_diff(TOTAL_FRAMES) <= 64,
        "final position {} must equal the total {TOTAL_FRAMES}",
        status.position_frames
    );
    let served_after = read.len() as u64;
    let expected = TOTAL_FRAMES - heard;
    // No skipping ahead…
    assert!(
        served_after + 64 >= expected,
        "served {served_after} after reattach, expected at least {expected}"
    );
    // …and at most the unheard ring backlog plus one block is replayed.
    assert!(
        served_after <= expected + backlog + BLOCK as u64 + 64,
        "served {served_after} after reattach, replay bound was {}",
        expected + backlog + BLOCK as u64
    );
}

/// Hands a playing session a fresh single-channel ring for an owner that
/// runs at `rate`, and waits until the worker opens the new transport's
/// gate — the earliest moment resumed readings are meaningful. Returns the
/// lowest position any status read published in between.
fn swap_ring(rig: &mut Rig, rate: u32, deadline: Instant) -> u64 {
    let (source, feed) = media_source(
        1,
        MediaSettings {
            buffer_frames: RING_FRAMES,
        },
    )
    .expect("valid transport");
    assert_eq!(
        rig.session
            .reattach(feed, rate)
            .map_err(|refusal| refusal.reason()),
        Ok(())
    );
    // The retired feed's RT half goes away with it, just like a swapped plan.
    rig.source = source;
    let mut lowest = u64::MAX;
    loop {
        let status = rig.session.status();
        lowest = lowest.min(status.position_frames);
        if rig.source.gate() == MediaGate::Playing {
            return lowest;
        }
        assert!(
            Instant::now() < deadline,
            "deadline exceeded waiting for the swapped gate"
        );
        std::thread::sleep(tiny_pause());
    }
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn a_second_reattach_continues_from_the_position_heard_on_the_second_ring() {
    let mut rig = Rig::new(RATE);
    rig.session.load_source(box_cursor(WAV), true);
    let deadline = test_deadline();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    rig.pump_while(BLOCK, deadline, |status, _| status.position_frames >= 4_000);
    swap_ring(&mut rig, RATE, deadline);
    rig.pump_while(BLOCK, deadline, |status, _| status.position_frames >= 8_000);
    let heard = rig.session.status().position_frames;

    // The anchor already carries the first swap's origin. The second swap
    // continues from what was heard on the second ring — not from where the
    // first one resumed — and no reading in between claims a rewind.
    let lowest = swap_ring(&mut rig, RATE, deadline);
    assert!(
        lowest + BLOCK as u64 + 64 >= heard,
        "a reading during the swap claimed a rewind: {lowest} after {heard}"
    );
    let resumed = rig.session.status();
    assert!(
        resumed.position_frames.abs_diff(heard) <= BLOCK as u64 + 64,
        "position after the second swap {} must continue from the heard {heard}",
        resumed.position_frames
    );
    rig.pump_while(BLOCK, deadline, |status, _| {
        status.state != PlaybackState::Playing
    });
    let status = rig.session.status();
    assert_eq!(status.state, PlaybackState::Finished, "{status:?}");
    assert!(
        status.position_frames.abs_diff(TOTAL_FRAMES) <= 64,
        "final position {} must equal the total {TOTAL_FRAMES}",
        status.position_frames
    );
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn a_reattach_at_another_processing_rate_resumes_at_the_same_moment_in_the_track() {
    // The first owner upsamples 2x; its replacement runs at the source rate.
    let mut rig = Rig::new(2 * RATE);
    rig.session.load_source(box_cursor(WAV), true);
    let deadline = test_deadline();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    rig.pump_while(BLOCK, deadline, |status, _| status.position_frames >= 8_000);
    let heard = rig.session.status().position_frames;
    assert_eq!(rig.session.status().total_frames, Some(2 * TOTAL_FRAMES));

    swap_ring(&mut rig, RATE, deadline);
    let resumed = rig.session.status();
    // The same moment in the track, now counted on the source-rate grid.
    let expected = heard / 2;
    assert!(
        resumed.position_frames.abs_diff(expected) <= BLOCK as u64 + 64,
        "position after the rate change {} must be the heard {heard} on the new grid, about {expected}",
        resumed.position_frames
    );
    assert_eq!(resumed.total_frames, Some(TOTAL_FRAMES));
    // The listener hears the rest of the track exactly once.
    let served = rig
        .pump_while(BLOCK, deadline, |status, _| {
            status.state != PlaybackState::Playing
        })
        .len() as u64;
    let status = rig.session.status();
    assert_eq!(status.state, PlaybackState::Finished, "{status:?}");
    assert!(
        status.position_frames.abs_diff(TOTAL_FRAMES) <= 64,
        "final position {} must equal the total {TOTAL_FRAMES}",
        status.position_frames
    );
    let remaining = TOTAL_FRAMES - expected;
    assert!(
        served + (BLOCK as u64 * 2) >= remaining,
        "served {served} after the swap, expected at least {remaining}"
    );
    assert!(
        served <= remaining + RING_FRAMES as u64,
        "served {served} after the swap, replay bound was {}",
        remaining + RING_FRAMES as u64
    );
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn reattach_hands_the_feed_back_on_a_channel_count_change() {
    let rig = Rig::new(RATE);
    let (_source, feed2) = media_source(
        2,
        MediaSettings {
            buffer_frames: RING_FRAMES,
        },
    )
    .expect("valid transport");
    let refusal = rig
        .session
        .reattach(feed2, RATE)
        .expect_err("a 2ch transport cannot serve the 1ch session");
    assert_eq!(
        refusal.reason(),
        ReattachError::ChannelMismatch {
            expected: 1,
            got: 2,
        }
    );
    // The refusal installed nothing: the returned half is a fresh transport
    // for a session that matches its shape.
    let (_, feed) = refusal.into_parts();
    assert_eq!(feed.channels(), 2);
    let session = PlaybackSession::spawn(feed, RATE).expect("the returned feed spawns a worker");
    session.load_source(box_cursor(WAV), true);
    wait_for_session(&session, test_deadline(), |status| {
        status.state == PlaybackState::Playing
    });
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn reattach_hands_the_feed_back_after_the_worker_exited() {
    let rig = Rig::new(RATE);
    rig.session.load_source(Box::new(PanickingSource), true);
    rig.wait_for(test_deadline(), |_| rig.session.is_closed());

    let (_source, feed) = media_source(
        1,
        MediaSettings {
            buffer_frames: RING_FRAMES,
        },
    )
    .expect("valid transport");
    let refusal = rig
        .session
        .reattach(feed, RATE)
        .expect_err("an exited worker cannot serve a replacement");
    assert_eq!(refusal.reason(), ReattachError::Closed);
    // The caller keeps the control half: a successor session starts on it.
    let (_, feed) = refusal.into_parts();
    let session = PlaybackSession::spawn(feed, RATE).expect("the returned feed spawns a worker");
    session.load_source(box_cursor(WAV), true);
    wait_for_session(&session, test_deadline(), |status| {
        status.state == PlaybackState::Playing
    });
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn an_exited_session_reclaims_its_feed_for_a_successor() {
    let rig = Rig::new(RATE);
    assert!(
        rig.session.reclaim_feed().is_none(),
        "a live worker still owns its ring"
    );
    rig.session.load_source(Box::new(PanickingSource), true);
    rig.wait_for(test_deadline(), |_| rig.session.is_closed());

    let feed = rig
        .session
        .reclaim_feed()
        .expect("an exited worker leases no ring");
    // The dead worker's last gate does not survive the handoff: the ring is
    // silent (and stops counting underruns for a span that can never play)
    // until a successor loads a track.
    assert_eq!(feed.gate(), MediaGate::Idle);
    assert!(
        rig.session.reclaim_feed().is_none(),
        "the half is handed out once"
    );
    let session = PlaybackSession::spawn(feed, RATE).expect("the reclaimed feed spawns a worker");
    session.load_source(box_cursor(WAV), true);
    wait_for_session(&session, test_deadline(), |status| {
        status.state == PlaybackState::Playing
    });
}

/// Loads a track, lets the listener hear two blocks and returns the status
/// snapshot: audio is still queued, so a following switch has to drain.
fn play_two_blocks(rig: &mut Rig, deadline: Instant) {
    rig.session.load_source(box_cursor(WAV), true);
    rig.pump_while(BLOCK, deadline, |status, served| {
        status.state == PlaybackState::Playing && served >= 2 * BLOCK as u64
    });
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn a_status_naming_the_new_load_reads_zero_while_the_old_audio_drains() {
    let mut rig = Rig::new(RATE);
    let deadline = test_deadline();
    assert_eq!(rig.session.status().load_id, 0, "no load was issued yet");
    let first = rig.session.load_source(box_cursor(WAV), true);
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    rig.pump_while(BLOCK, deadline, |_, served| served >= 2 * BLOCK as u64);
    let before = rig.session.status();
    assert_eq!(before.load_id, first);
    assert!(before.position_frames > 0);
    assert!(rig.source.queued_frames() > 0, "audio is still queued");

    // Nobody consumes, so the queued audio keeps the new load in flight.
    let second = rig.session.load_source(box_cursor(WAV), true);
    let switching = rig.wait_for(deadline, |status| status.load_id == second);
    assert!(switching.switching, "{switching:?}");
    assert_eq!(
        switching.state,
        PlaybackState::Paused,
        "nothing sounds during a switch"
    );
    assert_eq!(
        switching.position_frames, 0,
        "the incoming track's readings start at zero: {switching:?}"
    );
    assert_eq!(switching.total_frames, None);

    // Consuming again drains the ring: under the draining gate one block
    // discards everything still queued. Pumping stops there — the worker
    // finishes the switch on the drained ring without the consumer's help —
    // so no block of the new track can be taken before the status is read.
    // (Pumping through the switch raced the worker: a block that sampled
    // the gate after it opened consumed new audio before `switching`
    // cleared, and the position read 256 here.)
    rig.pump(BLOCK);
    assert_eq!(
        rig.source.queued_frames(),
        0,
        "the draining gate discarded the queued audio"
    );
    let opened = rig.wait_for(deadline, |status| !status.switching);
    assert_eq!(opened.state, PlaybackState::Playing, "{opened:?}");
    assert_eq!(opened.load_id, second);
    assert_eq!(
        opened.position_frames, 0,
        "nothing of the new track was heard while it opened"
    );
    assert_eq!(opened.total_frames, Some(TOTAL_FRAMES));
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn pause_during_a_switch_opens_the_new_track_paused() {
    let mut rig = Rig::new(RATE);
    let deadline = test_deadline();
    play_two_blocks(&mut rig, deadline);

    // Pause once the worker has taken the other track and is draining: the
    // state already reads `Paused`, so the caller-side flip is skipped and
    // the mailbox holds nothing to merge into. The intent must still win.
    let second = rig
        .session
        .load_source(box_cursor(&sine_wav_bytes(1_000.0, 1.0)), true);
    let switching = rig.wait_for(deadline, |status| status.load_id == second);
    assert!(switching.switching, "{switching:?}");
    rig.session.pause();
    rig.pump_while(BLOCK, deadline, |status, _| {
        status.load_id == second && !status.switching
    });
    let opened = rig.session.status();
    assert_eq!(opened.state, PlaybackState::Paused, "{opened:?}");
    assert_eq!(opened.position_frames, 0);

    // Held paused: the queued prefill is not served until play.
    let held = rig.pump(BLOCK);
    assert_eq!(held.len(), BLOCK);
    assert!(held.iter().all(|sample| *sample == 0.0));
    rig.session.play();
    let heard = rig.pump_while(BLOCK, deadline, |status, _| {
        status.position_frames >= BLOCK as u64
    });
    assert!(
        rms(last_block(&heard)) > 0.01,
        "the track sounds after play"
    );
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn play_during_a_paused_switch_opens_the_new_track_playing() {
    let mut rig = Rig::new(RATE);
    let deadline = test_deadline();
    play_two_blocks(&mut rig, deadline);
    rig.session.pause();

    // The mirror of the pause test: a held track is draining when play
    // arrives, too late for the mailbox to fold it into the load.
    let second = rig
        .session
        .load_source(box_cursor(&sine_wav_bytes(1_000.0, 1.0)), false);
    let switching = rig.wait_for(deadline, |status| status.load_id == second);
    assert!(switching.switching, "{switching:?}");
    rig.session.play();
    rig.pump_while(BLOCK, deadline, |status, _| {
        status.load_id == second && !status.switching
    });
    let opened = rig.session.status();
    assert_eq!(opened.state, PlaybackState::Playing, "{opened:?}");
    assert_eq!(opened.position_frames, 0);
    let heard = rig.pump_while(BLOCK, deadline, |status, _| {
        status.position_frames >= BLOCK as u64
    });
    assert!(rms(last_block(&heard)) > 0.01, "the track sounds");
}

/// A source whose first access parks until the test lets it go, so a
/// command can be placed while the worker is provably inside `open_track`,
/// past its last look at the mailbox. Dropping the sender releases the
/// worker too: a failing assertion must never leave the session's join
/// hanging.
struct GatedSource {
    inner: Cursor<Vec<u8>>,
    entered: mpsc::Sender<()>,
    /// Behind a mutex only to satisfy `MediaSource: Sync`; nothing but the
    /// worker ever touches it.
    release: Mutex<mpsc::Receiver<()>>,
    passed: bool,
}

impl GatedSource {
    /// The boxed source, the receiver that reports the worker's first
    /// access, and the sender that lets it pass.
    fn stage(bytes: &[u8]) -> (Box<dyn MediaSource>, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered, reached) = mpsc::channel();
        let (release, go) = mpsc::channel();
        let source = Self {
            inner: Cursor::new(bytes.to_vec()),
            entered,
            release: Mutex::new(go),
            passed: false,
        };
        (Box::new(source), reached, release)
    }

    /// Reports the first access and parks on it until released.
    fn gate(&mut self) {
        if self.passed {
            return;
        }
        self.passed = true;
        let _ = self.entered.send(());
        // An error here only means the test side is gone: fall through.
        if let Ok(release) = self.release.lock() {
            let _ = release.recv();
        }
    }
}

impl Read for GatedSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.gate();
        self.inner.read(buf)
    }
}

impl Seek for GatedSource {
    fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
        self.gate();
        self.inner.seek(position)
    }
}

impl MediaSource for GatedSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.inner.get_ref().len() as u64)
    }
}

/// A load whose open is parked: the worker is inside `open_track` and will
/// not look at the mailbox again before the track is open.
struct ParkedOpen {
    load: u64,
    release: mpsc::Sender<()>,
}

fn park_inside_open(rig: &mut Rig, autoplay: bool) -> ParkedOpen {
    let (source, reached, release) = GatedSource::stage(WAV);
    let load = rig.session.load_source(source, autoplay);
    reached
        .recv_timeout(test_deadline().saturating_duration_since(Instant::now()))
        .expect("the worker starts opening the source");
    ParkedOpen { load, release }
}

#[test]
#[cfg_attr(
    miri,
    ignore = "parks the worker behind a channel handshake and a wall-clock wait"
)]
fn a_pause_landing_while_the_file_opens_still_opens_the_track_paused() {
    let mut rig = Rig::new(RATE);
    let deadline = test_deadline();
    let parked = park_inside_open(&mut rig, true);

    // The caller-side flip has nothing to flip (the state already reads
    // `Paused`), so the pause can only reach the worker through the mailbox,
    // after its last look: the open's verdict has to settle it.
    rig.session.pause();
    // The verdict reads the mailbox under this lock, so the switch cannot
    // complete behind the guard.
    let mailbox = rig
        .session
        .shared
        .cmd
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    parked
        .release
        .send(())
        .expect("the worker is parked on the source");
    drop(parked.release);
    std::thread::sleep(VERDICT_WINDOW);
    let held = rig.session.status();
    assert!(
        held.switching,
        "the verdict waits for the mailbox: {held:?}"
    );
    drop(mailbox);

    rig.wait_for(deadline, |status| {
        status.load_id == parked.load && !status.switching
    });
    let opened = rig.session.status();
    assert_eq!(opened.state, PlaybackState::Paused, "{opened:?}");
    assert_eq!(opened.position_frames, 0);
    // Held paused and silent: the queued prefill is not served until play.
    let held = rig.pump(BLOCK);
    assert_eq!(held.len(), BLOCK);
    assert!(held.iter().all(|sample| *sample == 0.0));
    assert_eq!(rig.session.status().position_frames, 0);
    rig.session.play();
    let heard = rig.pump_while(BLOCK, deadline, |status, _| {
        status.position_frames >= BLOCK as u64
    });
    assert!(
        rms(last_block(&heard)) > 0.01,
        "the track sounds after play"
    );
}

#[test]
#[cfg_attr(
    miri,
    ignore = "parks the worker behind a channel handshake and a wall-clock wait"
)]
fn a_play_landing_while_the_file_opens_still_opens_the_track_playing() {
    let mut rig = Rig::new(RATE);
    let deadline = test_deadline();
    let parked = park_inside_open(&mut rig, false);

    // Asked to open paused; the play that follows arrives after the worker's
    // last look at the mailbox, so only the open's verdict can honor it.
    rig.session.play();
    let mailbox = rig
        .session
        .shared
        .cmd
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    parked
        .release
        .send(())
        .expect("the worker is parked on the source");
    drop(parked.release);
    std::thread::sleep(VERDICT_WINDOW);
    let held = rig.session.status();
    assert!(
        held.switching,
        "the verdict waits for the mailbox: {held:?}"
    );
    drop(mailbox);

    rig.wait_for(deadline, |status| {
        status.load_id == parked.load && !status.switching
    });
    let opened = rig.session.status();
    assert_eq!(opened.state, PlaybackState::Playing, "{opened:?}");
    assert_eq!(opened.position_frames, 0);
    let heard = rig.pump_while(BLOCK, deadline, |status, _| {
        status.position_frames >= BLOCK as u64
    });
    assert!(rms(last_block(&heard)) > 0.01, "the track sounds");
}

#[test]
#[cfg_attr(
    miri,
    ignore = "parks the worker behind a channel handshake and a wall-clock wait"
)]
fn a_stop_landing_while_the_file_opens_voids_the_open() {
    let mut rig = Rig::new(RATE);
    let deadline = test_deadline();
    let parked = park_inside_open(&mut rig, true);

    // The flip publishes `Idle` at once; the open still in progress must not
    // put a track back over it when its prefill lands.
    rig.session.stop();
    let stopped = rig.session.status();
    assert_eq!(stopped.state, PlaybackState::Idle, "{stopped:?}");
    parked
        .release
        .send(())
        .expect("the worker is parked on the source");
    drop(parked.release);

    // The queued prefill is discarded, and the gate only settles to `Idle`
    // once the stop has been fully served — with the status it published.
    rig.pump_until_gate(MediaGate::Idle, deadline);
    let settled = rig.session.status();
    assert_eq!(settled.state, PlaybackState::Idle, "{settled:?}");
    assert_eq!(settled.total_frames, None);
    assert_eq!(settled.position_frames, 0);
    assert_eq!(settled.error, None);
    assert_eq!(rig.source.queued_frames(), 0, "the prefill left the ring");
    // Play on a stopped session has nothing to resume.
    rig.session.play();
    std::thread::sleep(VERDICT_WINDOW);
    assert_eq!(rig.session.status().state, PlaybackState::Idle);

    // The session still takes loads afterwards.
    rig.session.load_source(box_cursor(WAV), true);
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    let heard = rig.pump_while(BLOCK, deadline, |status, _| {
        status.position_frames >= BLOCK as u64
    });
    assert!(rms(last_block(&heard)) > 0.01, "the next track sounds");
}

#[test]
#[cfg_attr(
    miri,
    ignore = "parks the worker behind a channel handshake and a wall-clock wait"
)]
fn a_stop_then_play_while_the_file_opens_stays_stopped() {
    let mut rig = Rig::new(RATE);
    let deadline = test_deadline();
    let parked = park_inside_open(&mut rig, true);

    // `stop` flips the state to Idle and queues Stop; the newer Play replaces
    // that pending command. The open's verdict must still honor the stopped
    // state instead of resurrecting the cancelled track.
    rig.session.stop();
    rig.session.play();
    parked
        .release
        .send(())
        .expect("the worker is parked on the source");
    drop(parked.release);

    rig.pump_until_gate(MediaGate::Idle, deadline);
    let settled = rig.session.status();
    assert_eq!(settled.state, PlaybackState::Idle, "{settled:?}");
    assert_eq!(settled.total_frames, None);
    assert_eq!(settled.position_frames, 0);
    assert_eq!(settled.error, None);
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn a_seek_while_playing_keeps_the_state_playing_and_grows_from_the_target() {
    let mut rig = Rig::new(RATE);
    rig.session.load_source(box_cursor(WAV), true);
    let deadline = test_deadline();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    rig.pump_while(BLOCK, deadline, |status, _| status.position_frames >= 2_000);
    let before = rig.session.status();

    // 1_000 ms = 8_000 processed frames at the fixture rate.
    rig.session.seek(1_000);
    // The seek must be phase-invisible: every status read through the whole
    // drain-and-prefill stays `Playing` and unswitched, and the position
    // jumps to the target the moment the worker takes the command.
    rig.pump_while(BLOCK, deadline, |status, _| {
        assert_eq!(
            status.state,
            PlaybackState::Playing,
            "a seek must not flash Paused: {status:?}"
        );
        assert!(!status.switching, "a seek must not read as switching");
        status.position_frames > 8_000
    });
    let after = rig.session.status();
    assert_eq!(after.state, PlaybackState::Playing);
    assert_eq!(
        after.load_id, before.load_id,
        "a seek keeps the load identity"
    );
    assert_eq!(
        after.total_frames, before.total_frames,
        "a seek keeps the length"
    );
    assert_eq!(after.error, None);
    assert_eq!(after.underruns, 0, "a queue-paced consumer never starves");
    rig.assert_position_monotonic();
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn a_seek_while_paused_holds_the_target_and_play_resumes_from_it() {
    let mut rig = Rig::new(RATE);
    rig.session.load_source(box_cursor(WAV), true);
    let deadline = test_deadline();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    rig.pump_while(BLOCK, deadline, |status, _| status.position_frames >= 2_000);
    rig.session.pause();
    let paused = rig.wait_for(deadline, |status| status.state == PlaybackState::Paused);
    let load_id = paused.load_id;

    // 1_250 ms = 10_000 processed frames.
    rig.session.seek(1_250);
    // The position reads the target from the moment the worker takes the
    // seek. Pump — don't just poll — so the discard keeps moving: a drain
    // left un-pumped past its bounded deadline would legitimately park the
    // seek as if the RT side were gone.
    rig.pump_while(BLOCK, deadline, |status, _| {
        status.state == PlaybackState::Paused && status.position_frames == 10_000
    });
    // The seek's verdict settles the gate back to `Paused`; pumping drives
    // the drain to that point.
    rig.pump_until_gate(MediaGate::Paused, deadline);
    let frozen = rig.session.status().position_frames;
    // Frozen: further pumping neither sounds nor moves the position.
    for _ in 0..4 {
        let plane = rig.pump(BLOCK);
        assert!(
            plane.iter().all(|sample| *sample == 0.0),
            "a seeked paused track stays silent"
        );
        assert_eq!(rig.session.status().position_frames, frozen);
    }

    // Play resumes from the target, not from zero: exactly the unheard
    // remainder of the track is served to the end.
    rig.session.play();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    let read = rig.pump_while(BLOCK, deadline, |status, _| {
        status.state != PlaybackState::Playing
    });
    let status = rig.session.status();
    assert_eq!(status.state, PlaybackState::Finished, "{status:?}");
    assert_eq!(status.error, None);
    assert_eq!(status.load_id, load_id, "a seek keeps the load identity");
    assert!(
        status.position_frames.abs_diff(TOTAL_FRAMES) <= 64,
        "final position {} must equal the total {TOTAL_FRAMES}",
        status.position_frames
    );
    let expected = TOTAL_FRAMES - frozen;
    assert!(
        (read.len() as u64).abs_diff(expected) <= 2 * BLOCK as u64,
        "served {} after the seeked resume, expected ~{expected}",
        read.len()
    );
    assert!(rms(last_block(&read)) > 0.01, "the track sounds after play");
    rig.assert_position_monotonic();
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn a_seek_clamps_past_the_track_end_and_seeking_to_zero_restarts() {
    let mut rig = Rig::new(RATE);
    rig.session.load_source(box_cursor(WAV), true);
    let deadline = test_deadline();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    rig.pump_while(BLOCK, deadline, |status, _| status.position_frames >= 4_000);

    // Back to the start: the position reads zero while the queued audio is
    // discarded and grows from there once the seeked prefill queues. Pump
    // through the drain so it cannot idle out to its bounded deadline.
    rig.session.seek(0);
    rig.pump_while(BLOCK, deadline, |status, _| {
        assert_eq!(status.state, PlaybackState::Playing);
        assert!(!status.switching);
        status.position_frames == 0
    });
    rig.pump_while(BLOCK, deadline, |status, _| {
        assert_eq!(status.state, PlaybackState::Playing);
        status.position_frames >= BLOCK as u64
    });

    // Past the end: clamped onto the track's total. The position reads the
    // total from the moment the worker takes the seek, and seeking onto the
    // end then carries the track into `Finished` — possibly within the same
    // worker iteration, so the state may already have settled by the next
    // sample. What must never happen is a pause/failure flash.
    rig.session.seek(u32::MAX);
    rig.pump_while(BLOCK, deadline, |status, _| {
        assert!(
            matches!(
                status.state,
                PlaybackState::Playing | PlaybackState::Finished
            ),
            "a clamped end seek must stay in the playback phase: {status:?}"
        );
        status.position_frames >= TOTAL_FRAMES
    });
    assert_eq!(rig.session.status().total_frames, Some(TOTAL_FRAMES));
    rig.pump_while(BLOCK, deadline, |status, _| {
        status.state != PlaybackState::Playing
    });
    let status = rig.session.status();
    assert_eq!(status.state, PlaybackState::Finished, "{status:?}");
    assert_eq!(status.error, None);
    // The flushed tail of the freshly reset resampler (up to one kernel
    // block) still counts past the total on this path, unlike a natural
    // finish where the delay line has already been drained by decoding.
    assert!(
        status.position_frames.abs_diff(TOTAL_FRAMES) <= 2 * BLOCK as u64,
        "final position {} must land on the total {TOTAL_FRAMES}",
        status.position_frames
    );
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn a_pause_folded_into_a_pending_seek_lands_paused_at_the_target() {
    let mut rig = Rig::new(RATE);
    rig.session.load_source(box_cursor(WAV), true);
    let deadline = test_deadline();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    rig.pump_while(BLOCK, deadline, |status, _| status.position_frames >= 2_000);

    // The pause lands in the mailbox first; the seek placed right behind it
    // folds the pause into its autoplay, so the resume verdict must hold
    // the track paused at the target.
    rig.session.pause();
    rig.session.seek(1_000);
    rig.pump_while(BLOCK, deadline, |status, _| {
        status.state == PlaybackState::Paused
            && status.position_frames.abs_diff(8_000) <= BLOCK as u64
    });
    let seeked = rig.session.status();
    assert_eq!(seeked.state, PlaybackState::Paused, "{seeked:?}");
    assert_eq!(seeked.error, None);
    // Give the worker the drain and the verdict, then re-check: still
    // paused at the target, and the queued audio stays silent.
    for _ in 0..4 {
        let plane = rig.pump(BLOCK);
        assert!(plane.iter().all(|sample| *sample == 0.0));
        let held = rig.session.status();
        assert_eq!(held.state, PlaybackState::Paused, "{held:?}");
        assert!(
            held.position_frames.abs_diff(8_000) <= BLOCK as u64,
            "{held:?}"
        );
    }
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn a_play_folded_into_a_pending_seek_lands_playing_at_the_target() {
    let mut rig = Rig::new(RATE);
    rig.session.load_source(box_cursor(WAV), true);
    let deadline = test_deadline();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    rig.pump_while(BLOCK, deadline, |status, _| status.position_frames >= 2_000);
    rig.session.pause();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Paused);

    // The play lands after the seek; its intent must be settled by the
    // seek's resume verdict, not applied twice or lost.
    rig.session.seek(1_000);
    rig.session.play();
    rig.pump_while(BLOCK, deadline, |status, _| {
        status.state == PlaybackState::Playing && status.position_frames > 8_000
    });
    let seeked = rig.session.status();
    assert_eq!(seeked.state, PlaybackState::Playing, "{seeked:?}");
    assert_eq!(seeked.error, None);
    assert!(
        seeked.position_frames > 8_000,
        "the resumed position must grow from the target"
    );
}

/// A track shorter than the ring's high watermark (`7 / 10` of 4 096
/// frames): the whole of it queues in the prefill, so the worker arms the
/// finish drain the moment the play verdict opens the gate — no consumer
/// needed to get there. Its bounded wait is the ring's audio time (half a
/// second at the fixture rate) plus 250 ms.
const SHORT_TRACK_SECONDS: f64 = 0.25;
const SHORT_TRACK_FRAMES: u64 = 2_000;
/// Long enough for the worker's next iteration to reach EOF and arm the
/// finish drain, a fraction of the wait it arms.
const FINISH_ARMED: Duration = Duration::from_millis(50);

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn a_play_right_after_a_pause_during_the_finish_drain_resumes_the_tail() {
    let short = sine_wav_bytes(440., SHORT_TRACK_SECONDS);
    let mut rig = Rig::new(RATE);
    rig.session.load_source(box_cursor(&short), true);
    let deadline = test_deadline();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    std::thread::sleep(FINISH_ARMED);

    // The pause closes the gate on the unheard tail while the finish drain
    // is in flight, and the play lands right behind it — inside the drain's
    // bounded wait. The drain must take the resume, not swallow it.
    rig.session.pause();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Paused);
    assert_eq!(rig.gate(), MediaGate::Paused);
    rig.session.play();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    assert_eq!(rig.gate(), MediaGate::Playing);

    // The whole tail plays out and the track finishes on it.
    let read = rig.pump_while(BLOCK, deadline, |status, _| {
        status.state != PlaybackState::Playing
    });
    let status = rig.session.status();
    assert_eq!(status.state, PlaybackState::Finished, "{status:?}");
    assert_eq!(status.error, None);
    assert_eq!(rig.gate(), MediaGate::Idle);
    assert!(
        (read.len() as u64).abs_diff(SHORT_TRACK_FRAMES) <= 2 * BLOCK as u64,
        "the whole unheard tail plays out after the resume: served {}",
        read.len()
    );
    assert!(
        rms(last_block(&read)) > 0.01,
        "the tail sounds after the resume"
    );
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn a_tail_resumed_after_a_long_pause_keeps_its_whole_drain_time() {
    let short = sine_wav_bytes(440., SHORT_TRACK_SECONDS);
    let mut rig = Rig::new(RATE);
    rig.session.load_source(box_cursor(&short), true);
    let deadline = test_deadline();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    std::thread::sleep(FINISH_ARMED);

    // Paused for longer than the drain's grace but inside its bounded wait:
    // the deadline armed before the pause would expire with 144 ms of the
    // tail still queued.
    rig.session.pause();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Paused);
    std::thread::sleep(Duration::from_millis(600));
    rig.session.play();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);

    // Real time from here: 32 ms per block, so the tail needs its full
    // 250 ms of audio time.
    rig.pace = Some(Duration::from_millis(32));
    let read = rig.pump_while(BLOCK, deadline, |status, _| {
        status.state != PlaybackState::Playing
    });
    let status = rig.session.status();
    assert_eq!(
        status.state,
        PlaybackState::Finished,
        "the resumed tail must not be cut off when the pre-pause deadline expires: {status:?}"
    );
    assert_eq!(status.error, None);
    assert!(
        (read.len() as u64).abs_diff(SHORT_TRACK_FRAMES) <= 2 * BLOCK as u64,
        "the whole tail plays out: served {}",
        read.len()
    );
    assert!(rms(last_block(&read)) > 0.01, "the tail sounds to its end");
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn a_seek_placed_while_a_switch_owns_the_worker_is_dropped() {
    let mut rig = Rig::new(RATE);
    let deadline = test_deadline();
    rig.session.load_source(box_cursor(WAV), true);
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    rig.pump_while(BLOCK, deadline, |status, _| status.position_frames >= 4_000);

    // Park the worker behind a mostly full ring before the switch, so the
    // switch really has to drain (an unpaced consumer can outrun the worker
    // and leave the ring empty, which would open the new track immediately
    // and let the seek land on it legitimately).
    let parked_at = RING_FRAMES * 7 / 10;
    while rig.source.queued_frames() < parked_at {
        assert!(
            Instant::now() < deadline,
            "the worker never filled the ring: {} frames queued",
            rig.source.queued_frames()
        );
        std::thread::sleep(tiny_pause());
    }
    let second = rig
        .session
        .load_source(box_cursor(&sine_wav_bytes(1_000.0, 1.0)), true);
    let switching = rig.wait_for(deadline, |status| {
        status.load_id == second && status.switching
    });
    assert_eq!(switching.state, PlaybackState::Paused);
    // The worker owns no track while it drains the old audio; the seek must
    // be dropped there because positions do not carry across tracks.
    rig.session.seek(1_000);
    // Nobody pumps, so the drain cannot complete inside this window: the
    // worker's only possible reaction to the seek is the drop itself. Fifty
    // milliseconds cover many command polls (5 ms) while staying far below
    // the drain's bounded deadline, which must not expire here.
    std::thread::sleep(Duration::from_millis(50));
    let held = rig.session.status();
    assert!(
        held.switching,
        "the dropped seek must not end the switch: {held:?}"
    );

    // Now drain and let the new track open: it must start from zero with
    // its own length, untouched by the seek. One block empties the parked
    // ring — under the draining gate a read discards everything still
    // queued — and pumping stops there: the worker finishes the switch on
    // the drained ring without the consumer's help. Pumping through the
    // completion races the open instead: `open_track` queues the prefill
    // and flips the gate to `Playing` before it publishes
    // `switching == false`, so a block served inside that window advances
    // the position before any status read can see the switch end (this
    // read 256 here once — the same window the new-load test above had to
    // close by stopping its pump). With the consumer parked for the rest
    // of the wait, the completing status read cannot race the flag.
    rig.pump(BLOCK);
    assert_eq!(
        rig.source.queued_frames(),
        0,
        "the draining gate discarded the parked audio"
    );
    let opened = rig.wait_for(deadline, |status| {
        status.load_id == second && !status.switching
    });
    assert_eq!(opened.state, PlaybackState::Playing, "{opened:?}");
    assert_eq!(opened.load_id, second);
    assert_eq!(
        opened.position_frames, 0,
        "the new track must start at zero: {opened:?}"
    );
    assert_eq!(
        opened.total_frames,
        Some(8_000),
        "the new track must carry its own length"
    );
    rig.pump_while(BLOCK, deadline, |status, _| {
        status.position_frames >= BLOCK as u64
    });
    assert!(
        rms(last_block(&rig.collected)) > 0.01,
        "the new track sounds"
    );
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn a_stop_after_a_seek_settles_idle_at_zero() {
    let mut rig = Rig::new(RATE);
    rig.session.load_source(box_cursor(WAV), true);
    let deadline = test_deadline();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    rig.pump_while(BLOCK, deadline, |status, _| status.position_frames >= 2_000);

    rig.session.seek(1_000);
    // Wait until the worker has taken the seek (the position reads the
    // target), then stop — possibly while the seek's drain is still
    // running, which must void it.
    rig.wait_for(deadline, |status| status.position_frames == 8_000);
    rig.session.stop();
    rig.pump_until_gate(MediaGate::Idle, deadline);
    let stopped = rig.session.status();
    assert_eq!(stopped.state, PlaybackState::Idle, "{stopped:?}");
    assert_eq!(stopped.position_frames, 0);
    assert_eq!(stopped.total_frames, None);
    assert_eq!(stopped.error, None);
    assert!(!stopped.switching);
    assert_eq!(
        rig.source.queued_frames(),
        0,
        "the seeked audio left the ring"
    );
    // The session still plays afterwards.
    rig.session.load_source(box_cursor(WAV), true);
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    rig.pump_while(BLOCK, deadline, |status, _| {
        status.position_frames >= BLOCK as u64
    });
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn a_loop_keeps_rewinding_after_a_seek_near_the_end() {
    let mut rig = Rig::new(RATE);
    rig.session.set_loop_current(true);
    rig.session.load_source(box_cursor(WAV), true);
    let deadline = test_deadline();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    rig.pump_while(BLOCK, deadline, |status, _| status.position_frames >= 4_000);
    let before = rig.session.status();

    // 1_750 ms = 14_000 frames: 2_000 frames before the end. The loop must
    // still rewind past the seeked span instead of finishing there.
    rig.session.seek(1_750);
    // Let the seek land. Whether the seeked span, the seam, or a lap start
    // is what the samples catch, the state must never leave `Playing`.
    rig.pump_while(BLOCK, deadline, |status, _| {
        assert_eq!(
            status.state,
            PlaybackState::Playing,
            "a looping seek keeps playing: {status:?}"
        );
        // A lap wrap shows as a fresh climb from below the target.
        status.position_frames > 0 && status.position_frames < 4_000
    });
    // A full lap must play out from here on. A lap can climb past the
    // track's total (the rewound decoder's flushed kernel tail still counts)
    // before its rewind lands, so the done condition is the wrap itself: a
    // climb past 12_000 followed by a fall below 4_000.
    let mut climbed = false;
    rig.pump_while(BLOCK, deadline, |status, _| {
        assert_eq!(
            status.state,
            PlaybackState::Playing,
            "the loop keeps playing: {status:?}"
        );
        if status.position_frames > 12_000 {
            climbed = true;
        }
        climbed && status.position_frames > 0 && status.position_frames < 4_000
    });
    let status = rig.session.status();
    assert_eq!(status.state, PlaybackState::Playing);
    assert_eq!(
        status.load_id, before.load_id,
        "the loop keeps the identity"
    );
    assert_eq!(status.total_frames, before.total_frames);
    assert_eq!(status.error, None);
    let wraps = rig
        .trace
        .windows(2)
        .filter(|window| window[0] > 12_000 && window[1] < 4_000)
        .count();
    assert!(
        wraps >= 1,
        "expected at least one lap wrap after the seek, trace tail: {:?}",
        &rig.trace[rig.trace.len().saturating_sub(32)..]
    );
    let recent = &rig.collected[rig.collected.len().saturating_sub(4_000)..];
    assert!(rms(recent) > 0.02, "the loop keeps producing sound");
}

#[test]
fn a_command_waiting_in_the_mailbox_carries_the_newest_play_pause_intent() {
    let load = |autoplay| {
        Some(Command::Load(LoadRequest {
            id: 7,
            open: OpenSource::Memory(Box::new(Cursor::new(Vec::new()))),
            autoplay,
        }))
    };
    assert_eq!(waiting_autoplay(None), None);
    assert_eq!(waiting_autoplay(Some(&Command::Play)), Some(true));
    assert_eq!(waiting_autoplay(Some(&Command::Pause)), Some(false));
    // Play/pause folded into a pending load by the mailbox rule.
    assert_eq!(waiting_autoplay(load(true).as_ref()), Some(true));
    assert_eq!(waiting_autoplay(load(false).as_ref()), Some(false));
    // A stop carries no autoplay: it voids the open instead.
    assert_eq!(waiting_autoplay(Some(&Command::Stop)), None);
}

/// A `Shared` with an empty mailbox and a bare core, for exercising the
/// pure `place` rules. Nothing here touches the worker.
fn fresh_shared() -> Shared {
    Shared {
        cmd: Mutex::new(None),
        next_load_id: AtomicU64::new(0),
        pending_feed: Mutex::new(None),
        signal: Condvar::new(),
        core: Mutex::new(Core {
            feed: None,
            origin: 0,
            baseline: 0,
            state: PlaybackState::Idle,
            total_frames: None,
            error: None,
            loop_current: false,
            load_id: 0,
            switching: false,
        }),
        shutdown: AtomicBool::new(false),
        closed: AtomicBool::new(false),
    }
}

fn seek_command(position_ms: u32, autoplay: Option<bool>) -> Command {
    Command::Seek {
        position_ms,
        autoplay,
    }
}

fn place_load(shared: &Shared, slot: &mut Option<Command>, autoplay: bool) -> u64 {
    let request = LoadRequest {
        id: 0,
        open: OpenSource::Memory(Box::new(Cursor::new(Vec::new()))),
        autoplay,
    };
    shared
        .place(slot, Command::Load(request))
        .expect("a load is given an id")
}

fn expect_seek(slot: Option<&Command>, position_ms: u32, autoplay: Option<bool>) {
    let Some(Command::Seek {
        position_ms: got_ms,
        autoplay: got_auto,
    }) = slot
    else {
        panic!("the slot must hold a seek, got something else");
    };
    assert_eq!(*got_ms, position_ms);
    assert_eq!(*got_auto, autoplay);
}

#[test]
fn the_mailbox_supersedes_a_pending_seek_by_intent_and_drops_it_on_a_track_change() {
    // Empty slot: a seek waits alone with no folded intent (the public seek
    // always enqueues `None`).
    let shared = fresh_shared();
    let mut slot = None;
    assert_eq!(shared.place(&mut slot, seek_command(1_000, None)), None);
    expect_seek(slot.as_ref(), 1_000, None);

    // A pending load voids the seek: the track is about to change.
    let shared = fresh_shared();
    let mut slot = None;
    let id = place_load(&shared, &mut slot, true);
    assert_eq!(shared.place(&mut slot, seek_command(1_000, None)), None);
    let Some(Command::Load(pending)) = slot.as_ref() else {
        panic!("the load must stand");
    };
    assert_eq!(pending.id, id, "the load keeps its identity");

    // A pending stop voids the seek the same way.
    let shared = fresh_shared();
    let mut slot = None;
    assert_eq!(shared.place(&mut slot, Command::Stop), None);
    assert_eq!(shared.place(&mut slot, seek_command(1_000, None)), None);
    assert!(
        matches!(slot.as_ref(), Some(Command::Stop)),
        "the stop must stand"
    );

    // A pending play/pause is folded into the seek's autoplay: its verdict
    // settles the intent.
    let shared = fresh_shared();
    let mut slot = None;
    assert_eq!(shared.place(&mut slot, Command::Play), None);
    assert_eq!(shared.place(&mut slot, seek_command(1_000, None)), None);
    expect_seek(slot.as_ref(), 1_000, Some(true));

    let shared = fresh_shared();
    let mut slot = None;
    assert_eq!(shared.place(&mut slot, Command::Pause), None);
    assert_eq!(shared.place(&mut slot, seek_command(1_000, None)), None);
    expect_seek(slot.as_ref(), 1_000, Some(false));

    // The newest position wins over an older one; a folded autoplay stays.
    let shared = fresh_shared();
    let mut slot = None;
    assert_eq!(shared.place(&mut slot, Command::Play), None);
    assert_eq!(shared.place(&mut slot, seek_command(1_000, None)), None);
    assert_eq!(shared.place(&mut slot, seek_command(2_000, None)), None);
    expect_seek(slot.as_ref(), 2_000, Some(true));

    // A play/pause against a pending seek folds in without losing the
    // position; the newest intent wins.
    let shared = fresh_shared();
    let mut slot = None;
    assert_eq!(shared.place(&mut slot, seek_command(1_000, None)), None);
    assert_eq!(shared.place(&mut slot, Command::Play), None);
    expect_seek(slot.as_ref(), 1_000, Some(true));
    assert_eq!(shared.place(&mut slot, Command::Pause), None);
    expect_seek(slot.as_ref(), 1_000, Some(false));

    // A load or a stop cancels the pending seek outright; the load gets the
    // next id in enqueue order.
    let shared = fresh_shared();
    let mut slot = None;
    assert_eq!(shared.place(&mut slot, seek_command(1_000, None)), None);
    let id = place_load(&shared, &mut slot, false);
    let Some(Command::Load(pending)) = slot.as_ref() else {
        panic!("the load must replace the seek");
    };
    assert_eq!(pending.id, id);

    let shared = fresh_shared();
    let mut slot = None;
    assert_eq!(shared.place(&mut slot, seek_command(1_000, None)), None);
    assert_eq!(shared.place(&mut slot, Command::Stop), None);
    assert!(matches!(slot.as_ref(), Some(Command::Stop)));

    // `waiting_autoplay` reads a pending seek's folded intent verbatim.
    assert_eq!(waiting_autoplay(Some(&seek_command(1, None))), None);
    assert_eq!(
        waiting_autoplay(Some(&seek_command(1, Some(true)))),
        Some(true)
    );
    assert_eq!(
        waiting_autoplay(Some(&seek_command(1, Some(false)))),
        Some(false)
    );
}

/// Serves the first `available` bytes like a file, then fails every read
/// with an IO error instead of reporting end of file.
struct FailingSource {
    bytes: Vec<u8>,
    available: usize,
    position: u64,
}

impl FailingSource {
    fn new(bytes: &[u8], available: usize) -> Self {
        Self {
            bytes: bytes.to_vec(),
            available,
            position: 0,
        }
    }
}

impl Read for FailingSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let readable = (self.available as u64).saturating_sub(self.position) as usize;
        if readable == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "fixture read fails",
            ));
        }
        let len = buf.len().min(readable);
        let start = self.position as usize;
        buf[..len].copy_from_slice(&self.bytes[start..start + len]);
        self.position += len as u64;
        Ok(len)
    }
}

impl Seek for FailingSource {
    fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
        let target = match position {
            SeekFrom::Start(offset) => offset as i64,
            SeekFrom::Current(delta) => self.position as i64 + delta,
            SeekFrom::End(delta) => self.bytes.len() as i64 + delta,
        };
        self.position = u64::try_from(target).unwrap_or(0);
        Ok(self.position)
    }
}

impl MediaSource for FailingSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.bytes.len() as u64)
    }
}

#[test]
fn a_read_error_inside_the_first_prefill_publishes_failed_instead_of_playing() {
    // Enough for the probe and the chunk headers (the stream reads ahead in
    // growing blocks of 1 KiB and up), less than the prefill needs: 70 % of
    // the ring is 2_867 frames, i.e. 5_734 bytes of s16 audio.
    const AVAILABLE: usize = 4 * 1024;
    // The fixture must fail where this test needs it: after a successful
    // probe, inside the decode.
    let mut decoder =
        Decoder::new(Box::new(FailingSource::new(WAV, AVAILABLE))).expect("the head probes");
    let mut decoded = Vec::new();
    assert!(matches!(
        decoder.next_chunk(&mut decoded, RING_FRAMES),
        Err(MediaError::Io)
    ));

    let rig = Rig::new(RATE);
    let deadline = test_deadline();
    let id = rig
        .session
        .load_source(Box::new(FailingSource::new(WAV, AVAILABLE)), true);
    rig.wait_for(deadline, |status| {
        status.state == PlaybackState::Failed && !status.switching
    });
    // A verdict that the opening path overwrote reads `Playing` by now.
    let status = rig.session.status();
    assert_eq!(status.state, PlaybackState::Failed, "{status:?}");
    assert_eq!(status.error, Some(MediaError::Io));
    assert_eq!(status.load_id, id);
    assert!(!status.switching);
}

/// A source whose every access panics, standing in for a decoder bug.
struct PanickingSource;

impl Read for PanickingSource {
    fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
        panic!("fixture source panics")
    }
}

impl Seek for PanickingSource {
    fn seek(&mut self, _position: SeekFrom) -> std::io::Result<u64> {
        panic!("fixture source panics")
    }
}

impl MediaSource for PanickingSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(4_096)
    }
}

#[test]
fn a_pipeline_panic_publishes_failed_and_closes_the_session() {
    let rig = Rig::new(RATE);
    let id = rig.session.load_source(Box::new(PanickingSource), true);
    assert!(!rig.session.is_closed());
    rig.wait_for(test_deadline(), |_| rig.session.is_closed());
    // Read after the exit was observed: the verdict is complete by then.
    let status = rig.session.status();
    assert_eq!(status.state, PlaybackState::Failed, "{status:?}");
    assert_eq!(status.error, Some(MediaError::Corrupt));
    assert_eq!(status.load_id, id);
    assert!(!status.switching);
}

#[test]
#[cfg_attr(
    miri,
    ignore = "opening a file needs host filesystem access outside Miri isolation"
)]
fn missing_path_reports_failed_with_not_found() {
    let rig = Rig::new(RATE);
    rig.session.load(
        PathBuf::from("no-such-directory-please/absent-tone.wav"),
        true,
    );
    let status = rig.wait_for(test_deadline(), |status| {
        status.state == PlaybackState::Failed
    });
    assert_eq!(status.error, Some(MediaError::NotFound));
    assert_eq!(status.state, PlaybackState::Failed);
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn truncated_mp3_ends_without_panicking_as_finished_or_failed() {
    let mut rig = Rig::new(RATE);
    rig.session.load_source(box_cursor(TRUNCATED_MP3), true);
    let deadline = test_deadline();
    rig.wait_for(deadline, |status| {
        status.state == PlaybackState::Playing || status.state == PlaybackState::Failed
    });
    rig.pump_while(BLOCK, deadline, |status, _| {
        status.state != PlaybackState::Playing
    });
    // Reaching here already proves neither the worker nor the test panicked.
    let status = rig.session.status();
    assert!(
        matches!(
            status.state,
            PlaybackState::Finished | PlaybackState::Failed
        ),
        "truncated stream must end in Finished or Failed: {status:?}"
    );
    if status.state == PlaybackState::Failed {
        assert!(status.error.is_some(), "a failure must carry its cause");
    }
}

#[test]
fn loop_current_echoes_in_status_snapshots() {
    let rig = Rig::new(RATE);
    assert!(!rig.session.status().loop_current);
    rig.session.set_loop_current(true);
    assert!(rig.session.status().loop_current);
    rig.session.set_loop_current(false);
    assert!(!rig.session.status().loop_current);
}

#[test]
fn drop_after_stop_joins_within_a_deadline() {
    let (done, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut rig = Rig::new(RATE);
        rig.session.load_source(box_cursor(WAV), true);
        let deadline = test_deadline();
        rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
        rig.pump(BLOCK);
        rig.session.stop();
        // `stop` first, then the joining Drop; nothing consumes the ring, so
        // the join must not wait out the drain.
        drop(rig.session);
        done.send(())
            .expect("receiver lives longer than this thread");
    });
    let budget = Duration::from_secs(if cfg!(miri) { 240 } else { 10 });
    rx.recv_timeout(budget)
        .expect("drop after stop must join promptly");
}

#[test]
fn idle_states_wait_for_a_signal_and_only_active_work_polls() {
    // Nothing loaded / not playing: the worker must wait for a signal, not
    // poll — every session that ever played something would otherwise leave
    // a ~100 Hz timed wakeup behind for the whole process lifetime.
    for state in [
        PlaybackState::Idle,
        PlaybackState::Paused,
        PlaybackState::Finished,
        PlaybackState::Failed,
    ] {
        assert_eq!(
            sleep_plan(false, state, false, PLAY_SLEEP_MAX),
            SleepPlan::UntilSignal,
            "{state:?} without a track must sleep until a signal"
        );
        assert_eq!(
            sleep_plan(false, state, true, PLAY_SLEEP_MAX),
            SleepPlan::UntilSignal,
            "{state:?} with a queued track must sleep until a signal"
        );
    }
    // A pending drain wait can progress on its own (the RT consumer empties
    // the ring without notifying): bounded poll.
    assert_eq!(
        sleep_plan(true, PlaybackState::Idle, false, PLAY_SLEEP_MAX),
        SleepPlan::Poll(WAIT_POLL)
    );
    // A playing track can progress on its own: the caller-computed budget
    // passes through unchanged.
    assert_eq!(
        sleep_plan(false, PlaybackState::Playing, true, PLAY_SLEEP_MIN),
        SleepPlan::Poll(PLAY_SLEEP_MIN)
    );
    // Playing but without a track (transient mid-swap): nothing to push yet.
    assert_eq!(
        sleep_plan(false, PlaybackState::Playing, false, PLAY_SLEEP_MAX),
        SleepPlan::UntilSignal
    );
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn an_idle_session_still_wakes_for_play_and_load_commands() {
    let mut rig = Rig::new(RATE);
    let deadline = test_deadline();
    // Paused idle: the worker parks in an untimed wait; a later play() must
    // still reach it and resume the same track.
    rig.session.load_source(box_cursor(WAV), false);
    rig.wait_for(deadline, |status| status.state == PlaybackState::Paused);
    std::thread::sleep(Duration::from_millis(if cfg!(miri) { 600 } else { 150 }));
    rig.session.play();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    rig.pump_while(BLOCK, deadline, |status, _| {
        status.state != PlaybackState::Playing
    });
    assert_eq!(rig.session.status().state, PlaybackState::Finished);

    // Finished idle: the worker parks again; a later load must still be
    // processed, and it must be the new track — its total is 8000 frames,
    // not the 16000 of the finished one.
    std::thread::sleep(Duration::from_millis(if cfg!(miri) { 600 } else { 150 }));
    rig.session
        .load_source(box_cursor(&sine_wav_bytes(1_000.0, 1.0)), true);
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    rig.pump_while(BLOCK, deadline, |status, _| {
        status.state != PlaybackState::Playing
    });
    let status = rig.session.status();
    assert_eq!(status.state, PlaybackState::Finished, "{status:?}");
    assert_eq!(
        status.total_frames,
        Some(8_000),
        "the freshly loaded track must be the one that played"
    );
}

/// A seekable in-memory WAV source whose `seek` blocks once when `armed` is
/// set, letting tests park the worker inside `swap_feed` deterministically.
struct SeekGatedSource {
    inner: Cursor<Vec<u8>>,
    armed: Arc<AtomicBool>,
    entered: mpsc::SyncSender<()>,
    release: Mutex<mpsc::Receiver<()>>,
}

impl Read for SeekGatedSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Seek for SeekGatedSource {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        if self.armed.swap(false, Ordering::AcqRel) {
            let _ = self.entered.send(());
            let _ = self
                .release
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .recv();
        }
        self.inner.seek(pos)
    }
}

impl MediaSource for SeekGatedSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.inner.get_ref().len() as u64)
    }
}

/// Parks the worker inside `swap_feed`'s decoder seek on a fresh replacement
/// feed, returning the seek gate arm/release handles and the replacement
/// transport's RT half.
fn park_inside_swap_feed(
    rig: &mut Rig,
    autoplay: bool,
) -> (
    mpsc::SyncSender<()>,
    moiren_engine::media::MediaSource,
    Instant,
) {
    let deadline = test_deadline();
    let armed = Arc::new(AtomicBool::new(false));
    let (entered_tx, entered_rx) = mpsc::sync_channel(1);
    let (release_tx, release_rx) = mpsc::sync_channel(1);
    let source = SeekGatedSource {
        inner: Cursor::new(WAV.to_vec()),
        armed: Arc::clone(&armed),
        entered: entered_tx,
        release: Mutex::new(release_rx),
    };
    let target_state = if autoplay {
        PlaybackState::Playing
    } else {
        PlaybackState::Paused
    };
    rig.session.load_source(Box::new(source), autoplay);
    rig.wait_for(deadline, |status| status.state == target_state);
    // Let the worker finish prefilling up to the high watermark so it is
    // idle on the ring before we arm the seek gate and reattach.
    let parked_at = high_water(RING_FRAMES);
    while rig.source.queued_frames() < parked_at {
        assert!(
            Instant::now() < deadline,
            "the worker never filled the ring: {} frames queued",
            rig.source.queued_frames()
        );
        std::thread::sleep(tiny_pause());
    }
    let (source2, feed2) = media_source(
        1,
        MediaSettings {
            buffer_frames: RING_FRAMES,
        },
    )
    .expect("valid transport");
    armed.store(true, Ordering::Release);
    assert_eq!(
        rig.session
            .reattach(feed2, RATE)
            .map_err(|refusal| refusal.reason()),
        Ok(())
    );
    entered_rx
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .expect("worker must enter swap_feed seek");
    (release_tx, source2, deadline)
}

#[test]
#[cfg_attr(
    miri,
    ignore = "parks the worker behind a channel handshake and a wall-clock wait"
)]
fn a_pause_landing_during_swap_feed_leaves_the_new_feed_paused() {
    let mut rig = Rig::new(RATE);
    let (release, source2, deadline) = park_inside_swap_feed(&mut rig, true);
    rig.source = source2;

    rig.session.pause();
    assert_eq!(rig.session.status().state, PlaybackState::Paused);
    release
        .send(())
        .expect("the worker is parked inside swap_feed seek");
    drop(release);

    // Wait for swap_feed's mailbox verdict to consume Command::Pause.
    loop {
        if rig
            .session
            .shared
            .cmd
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_none()
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "swap_feed never consumed Command::Pause"
        );
        std::thread::sleep(tiny_pause());
    }
    assert_eq!(rig.gate(), MediaGate::Paused);
    assert_eq!(rig.session.status().state, PlaybackState::Paused);
    let plane = rig.pump(BLOCK);
    assert!(
        plane.iter().all(|sample| *sample == 0.0),
        "a paused replacement feed must stay silent"
    );
    assert_eq!(rig.gate(), MediaGate::Paused);
}

#[test]
#[cfg_attr(
    miri,
    ignore = "parks the worker behind a channel handshake and a wall-clock wait"
)]
fn a_stop_landing_during_swap_feed_leaves_the_new_feed_idle() {
    let mut rig = Rig::new(RATE);
    let (release, source2, deadline) = park_inside_swap_feed(&mut rig, true);
    rig.source = source2;

    rig.session.stop();
    assert_eq!(rig.session.status().state, PlaybackState::Idle);
    release
        .send(())
        .expect("the worker is parked inside swap_feed seek");
    drop(release);

    // Wait for swap_feed's verdict to consume Command::Stop and for abandon()
    // to publish the settled gate; an empty mailbox alone precedes abandon's
    // gate write.
    loop {
        if rig.gate() == MediaGate::Idle
            && rig
                .session
                .shared
                .cmd
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .is_none()
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "swap_feed never settled after Command::Stop"
        );
        std::thread::sleep(tiny_pause());
    }
    let settled = rig.session.status();
    assert_eq!(settled.state, PlaybackState::Idle, "{settled:?}");
    assert_eq!(settled.total_frames, None);
    assert_eq!(rig.gate(), MediaGate::Idle);
    assert_eq!(rig.source.queued_frames(), 0);
}

#[test]
#[cfg_attr(
    miri,
    ignore = "parks the worker behind a channel handshake and a wall-clock wait"
)]
fn a_stop_then_play_while_a_seek_completes_stays_stopped() {
    let mut rig = Rig::new(RATE);
    let deadline = test_deadline();
    let armed = Arc::new(AtomicBool::new(false));
    let (entered_tx, entered_rx) = mpsc::sync_channel(1);
    let (release_tx, release_rx) = mpsc::sync_channel(1);
    let source = SeekGatedSource {
        inner: Cursor::new(WAV.to_vec()),
        armed: Arc::clone(&armed),
        entered: entered_tx,
        release: Mutex::new(release_rx),
    };
    rig.session.load_source(Box::new(source), true);
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    armed.store(true, Ordering::Release);
    rig.session.seek(1_000);

    // Drain the stale ring so begin_seek reaches complete_seek and blocks in
    // the gated decoder seek.
    loop {
        rig.pump(BLOCK);
        if entered_rx.try_recv().is_ok() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "worker never entered the gated seek"
        );
        std::thread::sleep(tiny_pause());
    }

    // `stop` flips the state to Idle and queues Stop; the newer Play replaces
    // that pending command. The seek verdict must still abandon the span.
    rig.session.stop();
    rig.session.play();
    release_tx
        .send(())
        .expect("the worker is parked in complete_seek");
    drop(release_tx);

    rig.pump_until_gate(MediaGate::Idle, deadline);
    let settled = rig.session.status();
    assert_eq!(settled.state, PlaybackState::Idle, "{settled:?}");
    assert_eq!(settled.total_frames, None);
    assert_eq!(settled.position_frames, 0);
}

#[test]
#[cfg_attr(
    miri,
    ignore = "parks the worker behind a channel handshake and a wall-clock wait"
)]
fn a_pending_load_survives_swap_feed_without_leaking_autoplay() {
    let mut rig = Rig::new(RATE);
    let (release, source2, deadline) = park_inside_swap_feed(&mut rig, false);
    rig.source = source2;

    let second = rig
        .session
        .load_source(box_cursor(&sine_wav_bytes(1_000.0, 1.0)), true);
    release
        .send(())
        .expect("the worker is parked inside swap_feed seek");
    drop(release);

    // Pump the replacement feed so the queued track switch can drain the
    // prefilled old track and open `second` with its own autoplay intent.
    rig.pump_while(128, deadline, |status, _| {
        status.load_id == second && !status.switching && status.state == PlaybackState::Playing
    });
    let opened = rig.session.status();
    assert_eq!(opened.load_id, second);
    assert!(!opened.switching);
    assert_eq!(opened.state, PlaybackState::Playing);
    assert_eq!(opened.total_frames, Some(8_000));
}

#[test]
#[cfg_attr(
    miri,
    ignore = "parks the worker behind a channel handshake and a wall-clock wait"
)]
fn stale_open_track_superseded_by_newer_load_does_not_play_old_track() {
    let mut rig = Rig::new(RATE);
    let deadline = test_deadline();
    let (first_source, entered, release) = GatedSource::stage(WAV);
    let first = rig.session.load_source(first_source, true);
    entered
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .expect("worker entered first open_track");

    // Supersede the first open with a second paused track before releasing it.
    let second_wav = sine_wav_bytes(1_000.0, 0.5);
    let second = rig.session.load_source(box_cursor(&second_wav), false);
    assert_ne!(first, second);
    release.send(()).expect("release first open_track");
    drop(release);

    rig.pump_while(128, deadline, |status, _| {
        status.load_id == second && !status.switching
    });
    let settled = rig.session.status();
    assert_eq!(settled.load_id, second);
    assert_eq!(settled.state, PlaybackState::Paused);
    assert_eq!(settled.total_frames, Some(4_000));
    assert!(!settled.switching);
    assert_eq!(rig.gate(), MediaGate::Paused);
}

#[test]
#[cfg_attr(
    miri,
    ignore = "paces two threads on real time: Miri's virtual clock outruns the consumer"
)]
fn loop_wrap_with_resampling_flushes_tail_and_defers_boundary_anchor() {
    // Run at a different rate from the 8 kHz WAV fixture so the resampler has
    // a real FIR tail to flush on loop wrap.
    let mut rig = Rig::new(16_000);
    rig.session.set_loop_current(true);
    let short_wav = sine_wav_bytes(440.0, 0.15);
    rig.session.load_source(box_cursor(&short_wav), true);
    let deadline = test_deadline();
    rig.wait_for(deadline, |status| status.state == PlaybackState::Playing);
    rig.pump_while(BLOCK, deadline, |_, served| served >= 12_000);
    let mid = rig.session.status();
    assert_eq!(mid.state, PlaybackState::Playing);
    assert_eq!(mid.error, None);
    let wraps = rig
        .trace
        .windows(2)
        .filter(|window| window[0] > 1_500 && window[1] < 1_000)
        .count();
    assert!(wraps >= 2, "expected multiple resampled loop wraps");
}
