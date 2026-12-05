//! Process-loopback capture hands its bridge back to the control side.
use super::Startup;
use crate::{
    capture::CaptureError,
    clock_bridge::{BridgeObserver, CaptureIngress, ClockBridgeConfig, capture_bridge_with_clock},
};
use std::sync::mpsc;

pub(super) enum CapturePreparation {
    Immediate(mpsc::SyncSender<Result<Startup, CaptureError>>),
}
impl CapturePreparation {
    pub(super) fn prepare(
        &self,
        sample_rate: u32,
        channels: usize,
        buffer_frames: Option<u32>,
        age_clock: Option<crate::latency::clock::QpcClock>,
    ) -> Result<(CaptureIngress, BridgeObserver), CaptureError> {
        let Self::Immediate(sender) = self;
        // Process loopback positions come from the loopback transport, not a
        // position-clocked physical client; gap inference stays off.
        let config = ClockBridgeConfig {
            input_sample_rate: sample_rate,
            input_channels: channels,
            detect_position_gaps: false,
            ..process_bridge_baseline()
        };
        let (ingress, source, observer) = capture_bridge_with_clock(config, age_clock)?;
        sender
            .send(Ok(Startup {
                source,
                observer: observer.clone(),
                sample_rate,
                channels,
                buffer_frames,
            }))
            .map_err(|_| CaptureError::StartupLost)?;
        Ok((ingress, observer))
    }
}

fn process_bridge_baseline() -> ClockBridgeConfig {
    let config = ClockBridgeConfig::default();
    #[cfg(debug_assertions)]
    if let Ok(value) = std::env::var("MOIREN_PROCESS_CAPTURE_PRIME_FRAMES") {
        if let Some(frames) = prime_override(&value) {
            log::info!(target: "moiren::audio::process_capture", "Experimental bridge prime/target: {frames} frames; capacity unchanged");
            return ClockBridgeConfig {
                target_fill_frames: frames,
                ..config
            };
        }
        log::warn!(target: "moiren::audio::process_capture", "Ignoring invalid capture bridge prime; expected 256, 512, 1024 or 2048 frames");
    }
    config
}

#[cfg(any(test, debug_assertions))]
fn prime_override(value: &str) -> Option<usize> {
    value
        .parse()
        .ok()
        .filter(|frames| [256, 512, 1024, 2048].contains(frames))
}

#[cfg(test)]
#[test]
fn bridge_prime_override_admits_only_experimental_presets() {
    assert_eq!(prime_override("512"), Some(512));
    for invalid in ["", "0", "128", "511", "8192", "-256"] {
        assert_eq!(prime_override(invalid), None);
    }
}
