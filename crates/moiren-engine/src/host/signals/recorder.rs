use std::{
    io::{self, Seek, Write},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

#[cfg(feature = "flac")]
use crate::recorder::FlacRecording;
#[cfg(feature = "mp3")]
use crate::recorder::Mp3Recording;
use crate::recorder::{
    RecorderReader, RecorderState, RecorderStats, RecordingSession, RecordingSource, WavRecording,
    spawn_recording,
};

pub(super) type ReaderSlot<T> = Arc<Mutex<Option<(u64, T)>>>;

/// Control-side handle to a recorder endpoint, tied to the owner generation
/// that prepared its SPSC queue.
pub struct ManagedRecorderReader {
    pub(super) owner_generation: u64,
    pub(super) slot: ReaderSlot<RecorderEndpoint>,
}

pub(super) struct RecorderEndpoint {
    reader: Option<RecorderReader>,
    alive: Arc<AtomicBool>,
}

impl From<RecorderReader> for RecorderEndpoint {
    fn from(reader: RecorderReader) -> Self {
        Self {
            reader: Some(reader),
            alive: Arc::new(AtomicBool::new(true)),
        }
    }
}

impl Drop for RecorderEndpoint {
    fn drop(&mut self) {
        // A worker owns the consumer while leased. Revocation never waits for
        // file IO; the worker stops capture, drains and finalizes independently.
        self.alive.store(false, Ordering::Release);
    }
}

struct RecorderLease {
    owner_generation: u64,
    slot: ReaderSlot<RecorderEndpoint>,
    alive: Arc<AtomicBool>,
    reader: Option<RecorderReader>,
}

impl RecordingSource for RecorderLease {
    fn reader(&mut self) -> Option<&mut RecorderReader> {
        Some(self.reader.as_mut().expect("lease owns the consumer"))
    }

    fn finished(&mut self) -> bool {
        // A revoked endpoint (its generation was replaced) finalizes like a
        // plain reader that stopped or disconnected.
        !self.alive.load(Ordering::Acquire)
            || self
                .reader
                .as_ref()
                .is_some_and(|reader| reader.state() != RecorderState::Recording)
    }
}

impl Drop for RecorderLease {
    fn drop(&mut self) {
        let mut reader = self.reader.take();
        {
            let mut slot = self.slot.lock().unwrap_or_else(|p| p.into_inner());
            if let Some((generation, endpoint)) = slot.as_mut()
                && *generation == self.owner_generation
                && Arc::ptr_eq(&endpoint.alive, &self.alive)
                && endpoint.alive.load(Ordering::Acquire)
                && endpoint.reader.is_none()
            {
                endpoint.reader = reader.take();
            }
        }
        // A replaced endpoint must never receive the retired SPSC consumer.
        // Reclaim it outside the slot lock; no lease owns the host or hub.
        drop(reader);
    }
}

/// How the shared record spine turns a claimed lease into a recording
/// session: either the lease itself stays the worker's recording source, or
/// its reader leaves the lease for a rebindable session that discards the
/// queued preroll on its own.
enum SessionSpawn {
    Plain,
    Rebindable,
}

impl ManagedRecorderReader {
    pub fn owner_generation(&self) -> u64 {
        self.owner_generation
    }

    pub fn channel_count(&self) -> Option<usize> {
        self.with_reader(|reader| reader.channel_count())
    }

    pub fn capacity_frames(&self) -> Option<usize> {
        self.with_reader(|reader| reader.capacity_frames())
    }

    pub fn start(&self) -> bool {
        self.with_reader(|reader| reader.start()).is_some()
    }

    pub fn stop(&self) -> bool {
        self.with_reader(|reader| reader.stop()).is_some()
    }

    pub fn is_recording(&self) -> Option<bool> {
        self.with_reader(|reader| reader.is_recording())
    }

    pub fn stats(&self) -> Option<RecorderStats> {
        self.with_reader(|reader| reader.stats())
    }

    pub fn queued_frames(&self) -> Option<usize> {
        self.with_reader(|reader| reader.queued_frames())
    }

    pub fn read_interleaved(&mut self, samples: &mut [f32]) -> Option<usize> {
        self.with_reader(|reader| reader.read_interleaved(samples))
    }

    /// Record on a control-side worker with exclusive ownership of the queue.
    /// `sample_rate` is the graph's processing sample rate, not the hardware
    /// mix rate. Buffered complete frames are included. While leased, raw
    /// reader queries return None and start/stop return false.
    ///
    /// A busy/stale claim fails before opening or truncating the destination.
    /// WAV initialization errors return the reader without changing capture;
    /// after worker startup, completion or failure returns it stopped.
    ///
    /// Retained for the host recording tests and hidden from docs; production
    /// recording goes through [`Self::record_rebindable_now`].
    #[doc(hidden)]
    pub fn record_wav(
        &self,
        path: impl AsRef<Path>,
        sample_rate: u32,
    ) -> io::Result<RecordingSession> {
        self.claim_and_record(
            |channels| WavRecording::create(path, channels, sample_rate),
            false,
            SessionSpawn::Plain,
        )
    }

    /// Like `record_wav`, with an empty caller-owned seekable destination.
    /// `sample_rate` must be the graph's processing rate, not a device mix rate.
    /// All writer IO runs without holding the hub or reader slot lock.
    pub fn record_with_writer<W: Write + Seek + Send + 'static>(
        &self,
        writer: W,
        sample_rate: u32,
    ) -> io::Result<RecordingSession> {
        self.claim_and_record(
            |channels| WavRecording::from_writer(writer, channels, sample_rate),
            false,
            SessionSpawn::Plain,
        )
    }

    /// Like `record_wav`, but audio queued before this call is discarded, so
    /// the file starts with capture observed after this call. The discard
    /// waits out any in-flight observer block, which can park this thread for
    /// up to one audio block; call it from a control-side service, never RT.
    ///
    /// Retained for the host recording tests and hidden from docs; production
    /// recording goes through [`Self::record_rebindable_now`].
    #[doc(hidden)]
    pub fn record_wav_now(
        &self,
        path: impl AsRef<Path>,
        sample_rate: u32,
    ) -> io::Result<RecordingSession> {
        self.claim_and_record(
            |channels| WavRecording::create(path, channels, sample_rate),
            true,
            SessionSpawn::Plain,
        )
    }

    /// Like `record_wav_now`, encoded to MP3 with the caller's settings
    /// (mono or stereo, LAME-native sample rates only). The same lease and
    /// ordering rules apply: encoder creation failures return the reader
    /// unclaimed.
    ///
    /// Retained for the host recording tests and hidden from docs; production
    /// recording goes through [`Self::record_rebindable_now`].
    #[cfg(feature = "mp3")]
    #[doc(hidden)]
    pub fn record_mp3_now(
        &self,
        path: impl AsRef<Path>,
        sample_rate: u32,
        encoding: crate::recorder::Mp3Encoding,
    ) -> io::Result<RecordingSession> {
        self.claim_and_record(
            |channels| Mp3Recording::create(path, channels, sample_rate, encoding),
            true,
            SessionSpawn::Plain,
        )
    }

    /// Like `record_wav_now`, encoded losslessly to FLAC with the caller's
    /// compression level (up to eight channels, STREAMINFO-rate sample rates
    /// only). The same lease and ordering rules apply: encoder creation
    /// failures return the reader unclaimed.
    ///
    /// Retained for the host recording tests and hidden from docs; production
    /// recording goes through [`Self::record_rebindable_now`].
    #[cfg(feature = "flac")]
    #[doc(hidden)]
    pub fn record_flac_now(
        &self,
        path: impl AsRef<Path>,
        sample_rate: u32,
        encoding: crate::recorder::FlacEncoding,
    ) -> io::Result<RecordingSession> {
        self.claim_and_record(
            |channels| FlacRecording::create(path, channels, sample_rate, encoding),
            true,
            SessionSpawn::Plain,
        )
    }

    /// Claim this generation's raw reader for a rebindable session: the
    /// caller feeds it to `RecordingSession::reattach` on later owners.
    /// Follows the same lease rules as the `record_*` entry points: a busy
    /// or stale claim fails without touching capture.
    pub fn claim_reader(&self) -> io::Result<RecorderReader> {
        let mut lease = self.claim()?;
        // The empty lease keeps the slot marked leased; its Drop has no
        // reader to return, so the consumer stays owned by the session.
        Ok(lease.reader.take().expect("claim installs a reader"))
    }

    /// Rebindable variant of the `_now` entry points: the returned session
    /// accepts readers from later owners via
    /// [`crate::recorder::RecordingSession::reattach`]. `sink` builds the
    /// destination from the channel count; creation failures return the
    /// reader to the slot, like the plain entry points.
    pub fn record_rebindable_now<S: crate::recorder::RecordingSink>(
        &self,
        sink: impl FnOnce(usize) -> io::Result<S>,
    ) -> io::Result<RecordingSession> {
        self.claim_and_record(sink, false, SessionSpawn::Rebindable)
    }

    /// Shared spine of the whole `record_*` family, in the family's fixed
    /// order: claim the reader, build the sink from the live channel count (a
    /// sink failure drops the lease, returning the reader to the slot before
    /// anything else can start), optionally discard the queued preroll, then
    /// hand the consumer to a recording session exactly once.
    fn claim_and_record<S: crate::recorder::RecordingSink>(
        &self,
        sink: impl FnOnce(usize) -> io::Result<S>,
        skip_queued: bool,
        spawn: SessionSpawn,
    ) -> io::Result<RecordingSession> {
        let mut lease = self.claim()?;
        let sink = sink(
            lease
                .reader
                .as_ref()
                .expect("claim installs a reader")
                .channel_count(),
        )?;
        if skip_queued {
            lease
                .reader
                .as_mut()
                .expect("claim installs a reader")
                .skip_queued();
        }
        match spawn {
            SessionSpawn::Plain => spawn_recording(lease, sink),
            SessionSpawn::Rebindable => {
                let reader = lease.reader.take().expect("claim installs a reader");
                // The empty lease keeps the slot marked leased; the consumer
                // now belongs to the session.
                drop(lease);
                reader.record_rebindable(sink)
            }
        }
    }

    fn claim(&self) -> io::Result<RecorderLease> {
        let mut slot = self.slot.lock().unwrap_or_else(|p| p.into_inner());
        let (generation, endpoint) = slot
            .as_mut()
            .filter(|(generation, _)| *generation == self.owner_generation)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "recorder is not active"))?;
        let reader = endpoint.reader.take().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::WouldBlock,
                "recorder consumer is already leased",
            )
        })?;
        // Keep Some(generation, endpoint) installed: validated observer reuse
        // retains that marker even while the consumer is on the WAV worker.
        Ok(RecorderLease {
            owner_generation: *generation,
            slot: Arc::clone(&self.slot),
            alive: Arc::clone(&endpoint.alive),
            reader: Some(reader),
        })
    }

    fn with_reader<T>(&self, f: impl FnOnce(&mut RecorderReader) -> T) -> Option<T> {
        let mut slot = self
            .slot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (generation, endpoint) = slot.as_mut()?;
        if *generation != self.owner_generation {
            return None;
        }
        endpoint.reader.as_mut().map(f)
    }
}
