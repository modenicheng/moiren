#[cfg(debug_assertions)]
use std::{sync::Mutex, time::Instant};

pub(super) const CHANNELS: u16 = 2;

/// Aggregate observations on the USB/IP server callback. Upstream may pad
/// short transfers with silence. Frame and timing gaps include stream pauses
/// and are not hardware XRUN or latency measurements.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SilentPcmDiagnostics {
    pub frames: u64,
    pub peak_i32_pcm: u32,
    pub contiguous_callbacks: u64,
    pub gap_callbacks: u64,
    pub gap_frames: u64,
    pub overlap_callbacks: u64,
    pub overlap_frames: u64,
    pub max_callback_gap_us: u64,
}

#[cfg(debug_assertions)]
#[derive(Default)]
struct Counters {
    summary: SilentPcmDiagnostics,
    previous: Option<(u64, Instant)>,
}

pub(super) struct Discard {
    #[cfg(debug_assertions)]
    counters: Option<Mutex<Counters>>,
}

impl Discard {
    pub(super) fn new(enabled: bool) -> Self {
        #[cfg(not(debug_assertions))]
        let _ = enabled;
        Self {
            #[cfg(debug_assertions)]
            counters: enabled.then(Mutex::default),
        }
    }

    pub(super) fn playback(&self, frame: u64, samples: &[i32]) {
        #[cfg(not(debug_assertions))]
        let _ = (frame, samples);

        #[cfg(debug_assertions)]
        if let Some(counters) = &self.counters {
            let frames = (samples.len() / usize::from(CHANNELS)) as u64;
            if frames == 0 {
                return;
            }
            let peak = samples.iter().map(|sample| sample.unsigned_abs()).max();
            // The upstream USB/IP worker is separate from Engine::render.
            let mut counters = counters.lock().unwrap_or_else(|err| err.into_inner());
            let now = Instant::now();
            let end = frame.saturating_add(frames);
            let previous = counters.previous.replace((end, now));
            let stats = &mut counters.summary;
            stats.frames = stats.frames.saturating_add(frames);
            stats.peak_i32_pcm = stats.peak_i32_pcm.max(peak.unwrap_or_default());
            if let Some((expected, last_callback)) = previous {
                if frame > expected {
                    stats.gap_callbacks += 1;
                    stats.gap_frames = stats.gap_frames.saturating_add(frame - expected);
                } else if frame < expected {
                    stats.overlap_callbacks += 1;
                    stats.overlap_frames = stats.overlap_frames.saturating_add(expected - frame);
                } else {
                    stats.contiguous_callbacks += 1;
                }
                let gap_us = now.duration_since(last_callback).as_micros();
                let gap_us = u64::try_from(gap_us).unwrap_or(u64::MAX);
                stats.max_callback_gap_us = stats.max_callback_gap_us.max(gap_us);
            }
        }
    }

    pub(super) fn snapshot(&self) -> Option<SilentPcmDiagnostics> {
        #[cfg(debug_assertions)]
        return self.counters.as_ref().map(|counters| {
            counters
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .summary
        });
        #[cfg(not(debug_assertions))]
        None
    }
}
