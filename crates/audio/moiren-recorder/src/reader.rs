//! Plain recording entry points over an owned queue reader. These consume the
//! reader itself (there is no lease to claim) and finalize the file when the
//! reader stops or disconnects; recordings that must survive engine owner
//! swaps go through [`RecordingSession::start`] and the managed entry points
//! in [`crate::ManagedRecording`].
use std::{io, path::Path};

use moiren_engine::recorder::{RecorderReader, RecorderState};

#[cfg(feature = "flac")]
use crate::flac::{FlacEncoding, FlacRecording};
#[cfg(feature = "mp3")]
use crate::mp3::{Mp3Encoding, Mp3Recording};
use crate::{
    session::{RecordingSession, RecordingSource, spawn_recording},
    wav::WavRecording,
};

/// Recording entry points for a plain [`RecorderReader`]. `sample_rate` is
/// the graph's processing rate, which can differ from the physical device's
/// mix rate.
pub trait PlainRecording {
    /// Consume the sole queue reader and start an automatic WAV worker.
    /// Existing queued frames are included.
    fn record_wav(self, path: impl AsRef<Path>, sample_rate: u32) -> io::Result<RecordingSession>;

    /// Like `record_wav`, but audio queued before this call is discarded, so
    /// the file starts with capture observed after this call. The discard
    /// stops acceptance and waits out any in-flight observer block first.
    fn record_wav_now(
        self,
        path: impl AsRef<Path>,
        sample_rate: u32,
    ) -> io::Result<RecordingSession>;

    /// Like `record_wav_now`, encoded to MP3 with the caller's settings.
    /// Mono or stereo sessions only; the sample rate must be one LAME
    /// supports natively. Requires the `mp3` feature.
    #[cfg(feature = "mp3")]
    fn record_mp3_now(
        self,
        path: impl AsRef<Path>,
        sample_rate: u32,
        encoding: Mp3Encoding,
    ) -> io::Result<RecordingSession>;

    /// Like `record_wav_now`, encoded losslessly to FLAC with the caller's
    /// compression level. Up to eight channels; the sample rate must fit
    /// STREAMINFO's 20 bits. Requires the `flac` feature.
    #[cfg(feature = "flac")]
    fn record_flac_now(
        self,
        path: impl AsRef<Path>,
        sample_rate: u32,
        encoding: FlacEncoding,
    ) -> io::Result<RecordingSession>;

    /// Control-side variant for custom destinations. All subsequent writes,
    /// seeks and flushes belong exclusively to the recording worker.
    fn record_with_writer<W: io::Write + io::Seek + Send + 'static>(
        self,
        writer: W,
        sample_rate: u32,
    ) -> io::Result<RecordingSession>;
}

impl PlainRecording for RecorderReader {
    fn record_wav(self, path: impl AsRef<Path>, sample_rate: u32) -> io::Result<RecordingSession> {
        let wav = WavRecording::create(path, self.channel_count(), sample_rate)?;
        spawn_recording(self, wav)
    }

    fn record_wav_now(
        mut self,
        path: impl AsRef<Path>,
        sample_rate: u32,
    ) -> io::Result<RecordingSession> {
        let wav = WavRecording::create(path, self.channel_count(), sample_rate)?;
        self.skip_queued();
        spawn_recording(self, wav)
    }

    #[cfg(feature = "mp3")]
    fn record_mp3_now(
        mut self,
        path: impl AsRef<Path>,
        sample_rate: u32,
        encoding: Mp3Encoding,
    ) -> io::Result<RecordingSession> {
        let mp3 = Mp3Recording::create(path, self.channel_count(), sample_rate, encoding)?;
        self.skip_queued();
        spawn_recording(self, mp3)
    }

    #[cfg(feature = "flac")]
    fn record_flac_now(
        mut self,
        path: impl AsRef<Path>,
        sample_rate: u32,
        encoding: FlacEncoding,
    ) -> io::Result<RecordingSession> {
        let flac = FlacRecording::create(path, self.channel_count(), sample_rate, encoding)?;
        self.skip_queued();
        spawn_recording(self, flac)
    }

    fn record_with_writer<W: io::Write + io::Seek + Send + 'static>(
        self,
        writer: W,
        sample_rate: u32,
    ) -> io::Result<RecordingSession> {
        let wav = WavRecording::from_writer(writer, self.channel_count(), sample_rate)?;
        spawn_recording(self, wav)
    }
}

/// A plain reader is its own recording source: the worker finalizes when the
/// reader stops or its engine owner disconnects.
impl RecordingSource for RecorderReader {
    fn reader(&mut self) -> Option<&mut RecorderReader> {
        Some(self)
    }

    fn finished(&mut self) -> bool {
        self.state() != RecorderState::Recording
    }
}
