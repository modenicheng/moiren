//! Fixed-size diagnostics accumulated on the capture owner and logged after Stop.
use crate::stats::{DISCONTINUITY, TIMESTAMP_ERROR};
#[cfg(all(windows, debug_assertions))]
use crate::{capture::CaptureReport, clock_bridge::BridgeObserver};

#[derive(Debug, Default, PartialEq, Eq)]
struct Measurements {
    count: u64,
    min: Option<u64>,
    max: Option<u64>,
}

impl Measurements {
    fn record(&mut self, value: u64) {
        self.count = self.count.saturating_add(1);
        self.min = Some(self.min.map_or(value, |min| min.min(value)));
        self.max = Some(self.max.map_or(value, |max| max.max(value)));
    }
}

#[derive(Default)]
struct Intervals {
    previous: Option<u64>,
    measured: Measurements,
}

impl Intervals {
    fn record(&mut self, stamp: Option<u64>) {
        let previous = std::mem::replace(&mut self.previous, stamp);
        if let (Some(previous), Some(stamp)) = (previous, stamp)
            && let Some(interval) = stamp.checked_sub(previous).filter(|&delta| delta > 0)
        {
            self.measured.record(interval);
        }
    }
}

#[derive(Default)]
pub(crate) struct ProcessCaptureDebug {
    wakes: Intervals,
    packets: Intervals,
    packet_frames: Measurements,
    #[cfg(all(windows, debug_assertions))]
    pub(crate) bridge: Option<BridgeObserver>,
}

impl ProcessCaptureDebug {
    pub(crate) fn record_wake(&mut self, qpc_100ns: Option<u64>) {
        self.wakes.record(qpc_100ns);
    }

    pub(crate) fn record_packet(&mut self, frames: u32, flags: u32, qpc_100ns: u64) {
        self.packet_frames.record(u64::from(frames));
        if flags & DISCONTINUITY != 0 {
            self.packets.previous = None;
        }
        self.packets
            .record((flags & TIMESTAMP_ERROR == 0 && qpc_100ns != 0).then_some(qpc_100ns));
    }
}

#[cfg(all(windows, debug_assertions))]
impl ProcessCaptureDebug {
    pub(crate) fn from_env() -> Option<Self> {
        (std::env::var_os("MOIREN_PROCESS_CAPTURE_DEBUG").as_deref()
            == Some(std::ffi::OsStr::new("1")))
        .then(Self::default)
    }

    pub(crate) fn log(self, report: &CaptureReport, requested_buffer_frames: Option<u32>) {
        let bridge = self.bridge.as_ref().map(BridgeObserver::snapshot);
        log::info!(
            target: "moiren::audio::process_capture",
            "Process Loopback capture summary: pid={:?} status={:?} failure={:?} started={} \
             elapsed_seconds={:.3} requested_buffer_frames_48khz={requested_buffer_frames:?} \
             actual_buffer_frames={:?} stream_latency_100ns={:?} \
             audio_wakes={} timeout_wakes={} packets={} packet_size_frames={:?} \
             wake_interval_100ns={:?} packet_qpc_interval_100ns={:?} \
             wake_histogram_100ns={:?} callback_histogram_100ns={:?} \
             captured_frames={:?} bridge_dropped_frames={:?} capture_discontinuities={:?} \
             capture_timestamp_errors={:?} capture_silent_frames={:?} capture_nonfinite_samples={:?} \
             bridge_queue_fill_frames={:?} bridge_min_max_fill_frames={:?} bridge_correction_ppm={:?} \
             bridge_prime_discarded_frames={:?} bridge_backlog_discarded_frames={:?} \
             bridge_age_discarded_frames={:?} bridge_resets={:?} \
             bridge_priming_output_frames={:?} bridge_underrun_output_frames={:?}",
            report.process.as_ref().map(|process| process.pid),
            report.status,
            report.failure,
            report.stream_started,
            report.elapsed_seconds,
            report.buffer_frames,
            report.stream_latency_100ns,
            report.audio_wakes,
            report.timeout_wakes,
            report.packets,
            self.packet_frames,
            self.wakes.measured,
            self.packets.measured,
            report.latency.wake_interval_100ns,
            report.latency.callback_duration_100ns,
            bridge.map(|b| b.captured_frames),
            bridge.map(|b| b.dropped_frames),
            bridge.map(|b| b.discontinuities),
            bridge.map(|b| b.timestamp_errors),
            bridge.map(|b| b.silent_frames),
            bridge.map(|b| b.nonfinite_samples),
            bridge.filter(|b| b.output_frames != 0).map(|b| b.fill_frames),
            bridge.filter(|b| b.output_frames != 0).map(|b| (b.min_fill_frames, b.max_fill_frames)),
            bridge.filter(|b| b.output_frames != 0).map(|b| b.correction_ppm),
            bridge.map(|b| b.prime_discarded_frames),
            bridge.map(|b| b.backlog_discarded_frames),
            bridge.map(|b| b.age_discarded_frames),
            bridge.map(|b| b.resets),
            bridge.map(|b| b.priming_frames),
            bridge.map(|b| b.underrun_frames),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_intervals_skip_invalid_regressed_and_discontinuous_timestamps() {
        let mut debug = ProcessCaptureDebug::default();
        for (stamp, flags) in [
            (100, 0),
            (200, 0),
            (250, TIMESTAMP_ERROR),
            (400, 0),
            (350, 0),
            (500, DISCONTINUITY),
            (550, 0),
            (0, 0),
            (700, 0),
        ] {
            debug.record_packet(128, flags, stamp);
        }
        assert_eq!(
            debug.packets.measured,
            Measurements {
                count: 2,
                min: Some(50),
                max: Some(100),
            },
        );
        assert_eq!(debug.packet_frames.count, 9);
    }

    #[test]
    fn wake_intervals_restart_after_a_missing_timestamp() {
        let mut debug = ProcessCaptureDebug::default();
        for stamp in [Some(100), None, Some(200), Some(250), Some(250)] {
            debug.record_wake(stamp);
        }
        assert_eq!(
            debug.wakes.measured,
            Measurements {
                count: 1,
                min: Some(50),
                max: Some(50),
            },
        );
    }
}
