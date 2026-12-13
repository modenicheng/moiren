//! Probe destination space in the background. Format-specific rates convert
//! space to time.
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

use moiren_engine::recorder::{Mp3Encoding, Mp3Mode};

use crate::service::RecordingFormat;

const PROBE_INTERVAL: Duration = Duration::from_secs(5);
const BUSY_RETRY: Duration = Duration::from_millis(250);
const SAMPLE_LIFETIME: Duration = Duration::from_secs(15);
// Float WAV uses the classic RIFF u32 size field with 50 bytes before its data.
const WAV_DATA_LIMIT: u64 = u32::MAX as u64 - 50;

/// One in-flight lookup across all destinations for this service. A stalled
/// network volume cannot occupy the audio preparation lane or hold up exit.
#[derive(Default)]
pub(in crate::service) struct DiskWorker {
    busy: Arc<AtomicBool>,
}

struct ProbePermit(Arc<AtomicBool>);

impl Drop for ProbePermit {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl DiskWorker {
    fn try_start(&self, directory: &Path) -> Option<Receiver<Option<u64>>> {
        self.busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        let permit = ProbePermit(self.busy.clone());
        let (tx, rx) = mpsc::sync_channel(1);
        let directory = directory.to_owned();
        let control = thread::current();
        let guard = moiren_engine::threads::register_thread(
            "moiren-recording-space",
            moiren_engine::threads::ThreadClass::Control,
        );
        thread::Builder::new()
            .name("moiren-recording-space".into())
            .spawn(move || {
                guard.enter();
                let bytes = available_bytes(&directory);
                let _ = tx.send(bytes);
                drop(permit);
                control.unpark();
            })
            .ok()?;
        Some(rx)
    }
}

pub(in crate::service) struct DiskProbe {
    directory: PathBuf,
    next_probe: Instant,
    pending: Option<PendingProbe>,
    sample: Option<DiskSample>,
}

struct PendingProbe {
    result: Receiver<Option<u64>>,
    written_frames: u64,
    stale: bool,
}

pub(in crate::service) struct DiskSample {
    observed_at: Instant,
    pub free_bytes: u64,
    pub written_frames: u64,
}

impl DiskProbe {
    pub(in crate::service) fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            next_probe: Instant::now(),
            pending: None,
            sample: None,
        }
    }

    pub(super) fn directory(&self) -> &Path {
        &self.directory
    }

    pub(super) fn set_directory(&mut self, directory: PathBuf) {
        self.directory = directory;
        self.sample = None;
        self.next_probe = Instant::now();
        if let Some(pending) = &mut self.pending {
            // Keep the outstanding job so target changes cannot queue more
            // work while a filesystem lookup is still in flight.
            pending.stale = true;
        }
    }

    pub(in crate::service) fn poll(
        &mut self,
        worker: &DiskWorker,
        written_frames: u64,
    ) -> Option<&DiskSample> {
        let now = Instant::now();
        if let Some(pending) = &self.pending {
            match pending.result.try_recv() {
                Err(TryRecvError::Empty) => {}
                result => {
                    if !pending.stale {
                        self.sample = result.ok().flatten().map(|free_bytes| DiskSample {
                            observed_at: now,
                            free_bytes,
                            written_frames: pending.written_frames,
                        });
                        self.next_probe = now + PROBE_INTERVAL;
                    }
                    self.pending = None;
                }
            }
        }
        if self.pending.is_none() && now >= self.next_probe {
            if let Some(result) = worker.try_start(&self.directory) {
                self.pending = Some(PendingProbe {
                    result,
                    written_frames,
                    stale: false,
                });
            } else {
                self.next_probe = now + BUSY_RETRY;
            }
        }
        self.sample
            .as_ref()
            .filter(|sample| now.duration_since(sample.observed_at) < SAMPLE_LIFETIME)
    }
}

#[derive(Clone, Copy)]
pub(in crate::service) struct RecordingRate {
    bytes_per_second: u64,
    sample_rate: u64,
    wav_bytes_per_frame: Option<u64>,
}

impl RecordingRate {
    pub(in crate::service) fn new(
        format: RecordingFormat,
        mp3: Mp3Encoding,
        sample_rate: u32,
        channels: usize,
    ) -> Option<Self> {
        if sample_rate == 0
            || channels == 0
            || (format == RecordingFormat::Mp3
                && (channels > 2
                    || !mp3.valid()
                    || !Mp3Encoding::supports_sample_rate(sample_rate)))
            || (format == RecordingFormat::Flac && channels > 8)
        {
            return None;
        }
        let sample_rate = u64::from(sample_rate);
        let channels = channels as u64;
        let bytes_per_second = match format {
            RecordingFormat::Wav => sample_rate.checked_mul(channels.checked_mul(4)?)?,
            // A VBR file has no fixed bitrate. Estimate at the encoder's
            // maximum nominal rate so silence does not inflate the clock.
            RecordingFormat::Mp3 => {
                let kbps = match mp3.mode {
                    Mp3Mode::Cbr => u64::from(mp3.bitrate_kbps),
                    Mp3Mode::Vbr { .. } => 320,
                };
                kbps * 125
            }
            // Use the FLAC sink's 24-bit PCM input rate plus 1% for framing.
            // Compression depends on the signal and can extend this estimate.
            RecordingFormat::Flac => {
                let pcm = sample_rate.checked_mul(channels.checked_mul(3)?)?;
                pcm.checked_add(pcm.div_ceil(100))?
            }
        };
        (bytes_per_second != 0).then_some(Self {
            bytes_per_second,
            sample_rate,
            wav_bytes_per_frame: (format == RecordingFormat::Wav).then(|| channels * 4),
        })
    }

    pub(in crate::service) fn remaining_secs(
        self,
        free_bytes: u64,
        probed_frames: u64,
        written_frames: u64,
    ) -> u64 {
        let since_probe = u128::from(written_frames.saturating_sub(probed_frames))
            * u128::from(self.bytes_per_second)
            / u128::from(self.sample_rate);
        let free_bytes = u128::from(free_bytes).saturating_sub(since_probe) as u64;
        let budget = match self.wav_bytes_per_frame {
            Some(bytes_per_frame) => free_bytes
                .min(WAV_DATA_LIMIT.saturating_sub(written_frames.saturating_mul(bytes_per_frame))),
            None => free_bytes,
        };
        budget / self.bytes_per_second
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn available_bytes(directory: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{Win32::Storage::FileSystem::GetDiskFreeSpaceExW, core::PCWSTR};

    let mut directory = directory.to_owned();
    directory.push(""); // The Win32 call requires a trailing backslash for UNC roots.
    let mut wide: Vec<u16> = directory.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return None;
    }
    wide.push(0);
    let mut free = 0;
    // SAFETY: `wide` is NUL-terminated and lives through the call. The only
    // non-null output points to a writable u64 on this worker's stack.
    unsafe { GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

#[cfg(not(windows))]
fn available_bytes(_: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_estimate_uses_sample_rate_channels_sample_width_and_riff_limit() {
        let rate =
            RecordingRate::new(RecordingFormat::Wav, Mp3Encoding::default(), 48_000, 2).unwrap();
        assert_eq!(rate.remaining_secs(384_000 * 60, 0, 0), 60);
        assert_eq!(rate.remaining_secs(384_000 * 60, 0, 48_000), 59);
        assert_eq!(
            rate.remaining_secs(u64::MAX, 0, 0),
            WAV_DATA_LIMIT / 384_000
        );
        let near_limit = WAV_DATA_LIMIT / 8 - 48_000;
        assert_eq!(rate.remaining_secs(u64::MAX, near_limit, near_limit), 1);
    }

    #[test]
    fn compressed_estimates_use_session_encoding_and_handle_no_space() {
        let cbr = Mp3Encoding {
            bitrate_kbps: 128,
            mode: Mp3Mode::Cbr,
        };
        let vbr = Mp3Encoding {
            mode: Mp3Mode::Vbr { quality: 4 },
            ..cbr
        };
        let mp3 = |encoding| RecordingRate::new(RecordingFormat::Mp3, encoding, 48_000, 2).unwrap();
        assert_eq!(mp3(cbr).remaining_secs(800_000, 0, 0), 50);
        assert_eq!(mp3(vbr).remaining_secs(800_000, 0, 0), 20);
        let flac = RecordingRate::new(RecordingFormat::Flac, cbr, 48_000, 2).unwrap();
        assert_eq!(flac.remaining_secs(288_000 * 101, 0, 0), 100);
        assert_eq!(flac.remaining_secs(0, 0, 0), 0);
        assert!(RecordingRate::new(RecordingFormat::Flac, cbr, 0, 2).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn free_space_probe_accepts_existing_directory_and_reports_invalid_path_as_unknown() {
        assert!(available_bytes(&std::env::temp_dir()).is_some());
        assert_eq!(available_bytes(Path::new("invalid\0directory")), None);
    }
}
