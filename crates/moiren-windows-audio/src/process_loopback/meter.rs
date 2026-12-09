//! One process-loopback owner per admitted application. Capture and measurement
//! share one ordinary background thread and a private 8 KiB PCM staging area.

use super::{ProcessIdentity, identity, stream::open_client};
use crate::{
    StopSignal,
    capture::{
        CaptureError, CaptureSource,
        wasapi::{
            Wake, api, handle, packet::with_capture_packet, stream::capture_buffer, wait_target,
        },
    },
    session_mixer::ApplicationMeter,
    stats::{DISCONTINUITY, SILENT},
    win32_raii::{Apartment, Streaming},
};
use std::time::Instant;
use windows::Win32::Media::Audio::IAudioCaptureClient;

const STAGING_FRAMES: usize = 1024;
const FRAME_BYTES: usize = 2 * size_of::<f32>();
const STAGING_BYTES: usize = STAGING_FRAMES * FRAME_BYTES;
const WINDOW_FRAMES: usize = crate::NATIVE_SAMPLE_RATE as usize / 100;

/// Opens process loopback directly without a playback graph, clock bridge,
/// second worker or MMCSS registration. COM lives and is released here.
pub(crate) fn run(
    target: ProcessIdentity,
    stop: &StopSignal,
    meter: &ApplicationMeter,
) -> Result<(), CaptureError> {
    let _apartment = api("CoInitializeEx(process meter)", Apartment::new())?;
    let process = identity::open_selected(&target)?;
    // Windows owns its own scheduling and native buffer. Our 8 KiB staging
    // limit is independent of the client's native default.
    let (client, event) = open_client(&process, &stop.event, None, |_| {})?;
    // SAFETY: The initialized client is local to this owner thread.
    let (_, packet_limit) = capture_buffer(
        unsafe { client.GetBufferSize() },
        CaptureSource::ProcessLoopback,
        2,
    )?;
    // SAFETY: Same owner, with the client alive for the lifetime of capture.
    let capture: IAudioCaptureClient =
        api("GetService(process meter)", unsafe { client.GetService() })?;
    let wait = |timeout| {
        wait_target(
            handle(&stop.event),
            event.0,
            Some(process.handle.0),
            timeout,
        )
    };
    if matches!(wait(0)?, Wake::Stop | Wake::TargetExited) {
        return Ok(());
    }
    let _streaming = api("Start(process meter)", Streaming::start(&client))?;
    // Retire before Stop/COM teardown, which can stall on the OS side.
    struct RetireOnExit<'a>(&'a ApplicationMeter);
    impl Drop for RetireOnExit<'_> {
        fn drop(&mut self) {
            self.0.retire();
        }
    }
    let _retire = RetireOnExit(meter);
    let mut staging = [0; STAGING_BYTES];
    let mut window = MeasurementWindow::default();
    let mut previous_packet = None;
    loop {
        match wait(u32::MAX)? {
            Wake::Stop | Wake::TargetExited => return Ok(()),
            Wake::Timeout => continue,
            Wake::Audio => {}
        }
        loop {
            // Bound cancellation latency even if the producer keeps its queue full.
            if matches!(wait(0)?, Wake::Stop | Wake::TargetExited) {
                return Ok(());
            }
            // SAFETY: The capture client is used only by this owner thread.
            if api("GetNextPacketSize(process meter)", unsafe {
                capture.GetNextPacketSize()
            })? == 0
            {
                break;
            }
            let Some((packet, frames)) =
                with_capture_packet(&capture, packet_limit, FRAME_BYTES, |bytes, packet| {
                    Ok(stage_packet(
                        &mut staging,
                        bytes,
                        packet.frames,
                        packet.flags & SILENT != 0,
                    ))
                })?
            else {
                break;
            };
            // The native lease has ended before decoding and measuring samples.
            let observed = Instant::now();
            if packet.frames > frames
                || packet.flags & DISCONTINUITY != 0
                || previous_packet.is_some_and(|last| {
                    observed.duration_since(last)
                        >= crate::session_mixer::meter_readings::STALE_AFTER
                })
            {
                window = MeasurementWindow::default();
            }
            previous_packet = Some(observed);
            window.measure(&staging[..frames * FRAME_BYTES], meter, observed);
        }
    }
}

fn stage_packet(
    staging: &mut [u8; STAGING_BYTES],
    bytes: &[u8],
    frames: usize,
    silent: bool,
) -> usize {
    let keep = frames.min(STAGING_FRAMES);
    let destination = &mut staging[..keep * FRAME_BYTES];
    if silent {
        destination.fill(0);
    } else {
        destination.copy_from_slice(&bytes[(frames - keep) * FRAME_BYTES..]);
    }
    keep
}

#[derive(Default)]
struct MeasurementWindow {
    peaks: [f32; 2],
    squares: [f64; 2],
    frames: usize,
}

impl MeasurementWindow {
    fn measure(&mut self, bytes: &[u8], meter: &ApplicationMeter, observed: Instant) {
        let mut clips = [false; 2];
        for frame in bytes.as_chunks::<FRAME_BYTES>().0 {
            let channels = frame.as_chunks::<{ size_of::<f32>() }>().0;
            for (ch, &bytes) in channels.iter().enumerate() {
                let sample = f32::from_le_bytes(bytes);
                if sample.is_finite() {
                    self.peaks[ch] = self.peaks[ch].max(sample.abs());
                    let sample = f64::from(sample);
                    self.squares[ch] += sample * sample;
                    clips[ch] |= sample.abs() >= 1.0;
                }
            }
            self.frames += 1;
            if self.frames == WINDOW_FRAMES {
                meter.latch(clips);
                clips = [false; 2];
                meter.publish(
                    std::array::from_fn(|ch| {
                        (
                            self.peaks[ch],
                            (self.squares[ch] / WINDOW_FRAMES as f64).sqrt() as f32,
                        )
                    }),
                    observed,
                );
                *self = Self::default();
            }
        }
        // Only new samples can set the latch, even when a window spans two packets.
        meter.latch(clips);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(bytes: &mut [u8], samples: [f32; 2]) {
        for frame in bytes.as_chunks_mut::<FRAME_BYTES>().0 {
            let channels = frame.as_chunks_mut::<{ size_of::<f32>() }>().0;
            for (sample, out) in samples.into_iter().zip(channels) {
                *out = sample.to_le_bytes();
            }
        }
    }

    #[test]
    fn publishes_complete_windows_across_packets_and_does_not_relatch_reset_clip() {
        let meter = ApplicationMeter::new();
        let mut window = MeasurementWindow::default();
        let mut pcm = [0; WINDOW_FRAMES * FRAME_BYTES];
        let now = Instant::now();
        fill(&mut pcm, [0.5, -1.25]);
        window.measure(&pcm[..pcm.len() - FRAME_BYTES], &meter, now);
        assert_eq!(meter.read_at(now), (None, [false, true]));
        meter.reset_clip();
        window.measure(&[0; FRAME_BYTES], &meter, now);
        let (levels, clips) = meter.read_at(now);
        let levels = levels.unwrap();
        assert_eq!(levels.map(|level| level.peak), [0.5, 1.25]);
        assert!((levels[0].rms - 0.5 * (479.0_f32 / 480.0).sqrt()).abs() < 1e-6);
        assert_eq!(clips, [false; 2]);
        pcm.fill(0);
        window.measure(&pcm, &meter, now);
        assert_eq!(
            meter.read_at(now).0.unwrap().map(|level| level.peak),
            [0.0; 2]
        );
    }

    #[test]
    fn staging_copies_only_latest_frames_and_accepts_silent_packets_without_bytes() {
        let mut staging = [0; STAGING_BYTES];
        let mut pcm = [1; STAGING_BYTES + FRAME_BYTES];
        pcm[..FRAME_BYTES].fill(2);
        assert_eq!(
            stage_packet(&mut staging, &pcm, STAGING_FRAMES + 1, false),
            STAGING_FRAMES
        );
        assert_eq!(staging, [1; 8 * 1024]);
        assert_eq!(stage_packet(&mut staging, &[], 1, true), 1);
        assert_eq!(staging[..FRAME_BYTES], [0; FRAME_BYTES]);
    }
}
