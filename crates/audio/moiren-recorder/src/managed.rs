//! Managed recording entry points over the engine hub's reader handle. The
//! spine claims the lease from [`ManagedRecorderReader::claim_lease`] and
//! keeps the engine's fixed order and error semantics: claim the reader,
//! build the sink from the live channel count (a sink failure drops the
//! lease, returning the reader to the slot before anything else can start),
//! optionally discard the queued preroll, then hand the consumer to a
//! recording session exactly once.
use std::{io, path::Path};

use moiren_engine::host::{ManagedRecorderReader, RecorderLease};
use moiren_engine::recorder::RecorderReader;

#[cfg(feature = "flac")]
use crate::flac::{FlacEncoding, FlacRecording};
#[cfg(feature = "mp3")]
use crate::mp3::{Mp3Encoding, Mp3Recording};
use crate::{
    session::{RecordingSession, RecordingSource, spawn_recording},
    sink::RecordingSink,
    wav::WavRecording,
};

/// How the shared record spine turns a claimed lease into a recording
/// session: either the lease itself stays the worker's recording source, or
/// its reader leaves the lease for a rebindable session that discards the
/// queued preroll on its own.
enum SessionSpawn {
    Plain,
    Rebindable,
}

/// Recording entry points for a [`ManagedRecorderReader`]. A busy or stale
/// claim fails before opening or truncating the destination. Sink
/// initialization errors return the reader without changing capture; after
/// worker startup, completion or failure returns it stopped.
pub trait ManagedRecording {
    /// Record on a control-side worker with exclusive ownership of the queue.
    /// `sample_rate` is the graph's processing sample rate, not the hardware
    /// mix rate. The queued preroll is discarded like the `_now` entry
    /// points, and the returned session accepts readers from later owners via
    /// [`RecordingSession::reattach`] instead of finalizing when its reader
    /// disconnects. `sink` builds the destination from the channel count;
    /// creation failures return the reader to the slot, like the plain entry
    /// points.
    fn record_rebindable_now<S: RecordingSink>(
        &self,
        sink: impl FnOnce(usize) -> io::Result<S>,
    ) -> io::Result<RecordingSession>;

    /// Retained for the host recording tests and hidden from docs; production
    /// recording goes through [`Self::record_rebindable_now`].
    #[doc(hidden)]
    fn record_wav(&self, path: impl AsRef<Path>, sample_rate: u32) -> io::Result<RecordingSession>;

    /// Retained for the host recording tests and hidden from docs; production
    /// recording goes through [`Self::record_rebindable_now`].
    #[doc(hidden)]
    fn record_with_writer<W: io::Write + io::Seek + Send + 'static>(
        &self,
        writer: W,
        sample_rate: u32,
    ) -> io::Result<RecordingSession>;

    /// Retained for the host recording tests and hidden from docs; production
    /// recording goes through [`Self::record_rebindable_now`].
    #[doc(hidden)]
    fn record_wav_now(
        &self,
        path: impl AsRef<Path>,
        sample_rate: u32,
    ) -> io::Result<RecordingSession>;

    /// Retained for the host recording tests and hidden from docs; production
    /// recording goes through [`Self::record_rebindable_now`]. Requires the
    /// `mp3` feature.
    #[cfg(feature = "mp3")]
    #[doc(hidden)]
    fn record_mp3_now(
        &self,
        path: impl AsRef<Path>,
        sample_rate: u32,
        encoding: Mp3Encoding,
    ) -> io::Result<RecordingSession>;

    /// Retained for the host recording tests and hidden from docs; production
    /// recording goes through [`Self::record_rebindable_now`]. Requires the
    /// `flac` feature.
    #[cfg(feature = "flac")]
    #[doc(hidden)]
    fn record_flac_now(
        &self,
        path: impl AsRef<Path>,
        sample_rate: u32,
        encoding: FlacEncoding,
    ) -> io::Result<RecordingSession>;
}

impl ManagedRecording for ManagedRecorderReader {
    fn record_rebindable_now<S: RecordingSink>(
        &self,
        sink: impl FnOnce(usize) -> io::Result<S>,
    ) -> io::Result<RecordingSession> {
        claim_and_record(self, sink, false, SessionSpawn::Rebindable)
    }

    #[doc(hidden)]
    fn record_wav(&self, path: impl AsRef<Path>, sample_rate: u32) -> io::Result<RecordingSession> {
        claim_and_record(
            self,
            |channels| WavRecording::create(path, channels, sample_rate),
            false,
            SessionSpawn::Plain,
        )
    }

    #[doc(hidden)]
    fn record_with_writer<W: io::Write + io::Seek + Send + 'static>(
        &self,
        writer: W,
        sample_rate: u32,
    ) -> io::Result<RecordingSession> {
        claim_and_record(
            self,
            |channels| WavRecording::from_writer(writer, channels, sample_rate),
            false,
            SessionSpawn::Plain,
        )
    }

    #[doc(hidden)]
    fn record_wav_now(
        &self,
        path: impl AsRef<Path>,
        sample_rate: u32,
    ) -> io::Result<RecordingSession> {
        claim_and_record(
            self,
            |channels| WavRecording::create(path, channels, sample_rate),
            true,
            SessionSpawn::Plain,
        )
    }

    #[cfg(feature = "mp3")]
    #[doc(hidden)]
    fn record_mp3_now(
        &self,
        path: impl AsRef<Path>,
        sample_rate: u32,
        encoding: Mp3Encoding,
    ) -> io::Result<RecordingSession> {
        claim_and_record(
            self,
            |channels| Mp3Recording::create(path, channels, sample_rate, encoding),
            true,
            SessionSpawn::Plain,
        )
    }

    #[cfg(feature = "flac")]
    #[doc(hidden)]
    fn record_flac_now(
        &self,
        path: impl AsRef<Path>,
        sample_rate: u32,
        encoding: FlacEncoding,
    ) -> io::Result<RecordingSession> {
        claim_and_record(
            self,
            |channels| FlacRecording::create(path, channels, sample_rate, encoding),
            true,
            SessionSpawn::Plain,
        )
    }
}

/// Shared spine of the whole managed `record_*` family, in the family's fixed
/// order: claim the reader, build the sink from the live channel count (a
/// sink failure drops the lease, returning the reader to the slot before
/// anything else can start), optionally discard the queued preroll, then hand
/// the consumer to a recording session exactly once.
fn claim_and_record<S: RecordingSink>(
    reader: &ManagedRecorderReader,
    sink: impl FnOnce(usize) -> io::Result<S>,
    skip_queued: bool,
    spawn: SessionSpawn,
) -> io::Result<RecordingSession> {
    let mut lease = reader.claim_lease()?;
    let sink = sink(lease.reader().channel_count())?;
    if skip_queued {
        lease.reader().skip_queued();
    }
    match spawn {
        SessionSpawn::Plain => spawn_recording(lease, sink),
        SessionSpawn::Rebindable => {
            let reader = lease.into_reader().expect("claim installs a reader");
            // The slot stays marked leased: the consumer now belongs to the
            // session.
            RecordingSession::start(reader, sink)
        }
    }
}

/// The engine lease keeps its endpoint-revocation semantics: the worker
/// finalizes when the endpoint was revoked, like a plain reader that stopped.
impl RecordingSource for RecorderLease {
    fn reader(&mut self) -> Option<&mut RecorderReader> {
        // The inherent accessor wins resolution; call it explicitly.
        Some(RecorderLease::reader(self))
    }

    fn finished(&mut self) -> bool {
        RecorderLease::finished(self)
    }
}
