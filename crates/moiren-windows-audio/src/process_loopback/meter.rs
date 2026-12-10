//! One process-loopback owner per admitted application. Capture and
//! measurement share one ordinary background thread and a private 4096-frame
//! (32 KiB) PCM staging area. Every native packet publishes one window whose
//! duration is its frame count over 48 kHz; there is no cross-packet state,
//! so nothing is ever reset and no samples are dropped.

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
    stats::SILENT,
    win32_raii::{Apartment, Streaming},
};
use windows::Win32::Media::Audio::IAudioCaptureClient;

// 4096 stereo f32 frames (32 KiB) per owner; the 16-meter cap bounds the
// whole process to 512 KiB of staging.
const STAGING_FRAMES: usize = 4096;
const FRAME_BYTES: usize = 2 * size_of::<f32>();
const STAGING_BYTES: usize = STAGING_FRAMES * FRAME_BYTES;

/// Opens process loopback directly without a playback graph, clock bridge,
/// second worker or MMCSS registration. COM lives and is released here.
pub(crate) fn run(
    target: ProcessIdentity,
    stop: &StopSignal,
    meter: &ApplicationMeter,
) -> Result<(), CaptureError> {
    let _apartment = api("CoInitializeEx(process meter)", Apartment::new())?;
    let process = identity::open_selected(&target)?;
    // Windows owns its own scheduling and native buffer. Our 32 KiB staging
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
            let Some((_, frames)) =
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
            // A zero-frame packet carries no window: skip it without
            // publishing, so the display's staleness clock keeps running
            // on the last real window.
            if frames == 0 {
                continue;
            }
            let (levels, clips) = measure(&staging[..frames * FRAME_BYTES], frames);
            meter.latch(clips);
            meter.publish(levels, frames);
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

/// Pure arithmetic over one staged packet: exactly `frames` stereo f32 LE
/// frames from the head of the staging area. Per channel it accumulates the
/// peak (`max |sample|`), the sum of squares in f64 for the RMS, and the clip
/// flag (`|sample| >= 1.0`). Non-finite samples are skipped so they cannot
/// poison a peak or the square sum; the RMS denominator still counts every
/// frame.
fn measure(staging: &[u8], frames: usize) -> ([(f32, f32); 2], [bool; 2]) {
    let mut peaks = [0.0_f32; 2];
    let mut squares = [0.0_f64; 2];
    let mut clips = [false; 2];
    for frame in staging[..frames * FRAME_BYTES].as_chunks::<FRAME_BYTES>().0 {
        let channels = frame.as_chunks::<{ size_of::<f32>() }>().0;
        for (ch, bytes) in channels.iter().enumerate() {
            let sample = f32::from_le_bytes(*bytes);
            if sample.is_finite() {
                peaks[ch] = peaks[ch].max(sample.abs());
                let sample = f64::from(sample);
                squares[ch] += sample * sample;
                clips[ch] |= sample.abs() >= 1.0;
            }
        }
    }
    let levels = std::array::from_fn(|ch| (peaks[ch], (squares[ch] / frames as f64).sqrt() as f32));
    (levels, clips)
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
    fn measure_reports_peak_rms_and_clip_per_channel() {
        let mut pcm = [0; 480 * FRAME_BYTES];
        fill(&mut pcm, [0.5, -1.25]);
        let (levels, clips) = measure(&pcm, 480);
        assert_eq!(levels, [(0.5, 0.5), (1.25, 1.25)]);
        assert_eq!(clips, [false, true]);
    }

    #[test]
    fn measure_handles_odd_frame_counts_and_non_finite_samples() {
        let mut pcm = [0; 3 * FRAME_BYTES];
        fill(&mut pcm[..FRAME_BYTES], [0.5, 0.0]);
        fill(&mut pcm[FRAME_BYTES..2 * FRAME_BYTES], [f32::NAN, 0.0]);
        fill(&mut pcm[2 * FRAME_BYTES..], [0.25, -2.0]);
        let (levels, clips) = measure(&pcm, 3);
        // The NaN frame is skipped for peaks and square sums while the RMS
        // denominator still counts all three frames.
        assert_eq!(levels[0].0, 0.5);
        let expected = ((0.25_f64 + 0.0625) / 3.0).sqrt() as f32;
        assert!((levels[0].1 - expected).abs() < 1e-6);
        assert_eq!(levels[1], (2.0, (4.0_f64 / 3.0).sqrt() as f32));
        assert_eq!(clips, [false, true]);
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
        assert_eq!(staging, [1; 32 * 1024]);
        assert_eq!(stage_packet(&mut staging, &[], 1, true), 1);
        assert_eq!(staging[..FRAME_BYTES], [0; FRAME_BYTES]);
    }
}
