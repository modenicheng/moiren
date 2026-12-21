use std::{
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::recorder::{RecorderReader, RecorderState, RecorderStats};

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

/// A claimed queue consumer. The lease owns the reader until it drops, which
/// returns it to the slot; recording workers in `moiren-recorder` drive the
/// lease as their recording source through its `reader`/`finished` accessors
/// and hand the reader to a session exactly once via [`Self::into_reader`].
pub struct RecorderLease {
    owner_generation: u64,
    slot: ReaderSlot<RecorderEndpoint>,
    alive: Arc<AtomicBool>,
    reader: Option<RecorderReader>,
}

impl RecorderLease {
    /// The claimed consumer while the lease holds it.
    pub fn reader(&mut self) -> &mut RecorderReader {
        self.reader.as_mut().expect("lease owns the consumer")
    }

    /// Whether a recording worker driving this lease as its source should
    /// finalize: the endpoint was revoked (its generation was replaced or the
    /// node removed), or the reader stopped or disconnected. A revoked
    /// endpoint finalizes like a plain reader that stopped.
    pub fn finished(&mut self) -> bool {
        !self.alive.load(Ordering::Acquire)
            || self
                .reader
                .as_ref()
                .is_some_and(|reader| reader.state() != RecorderState::Recording)
    }

    /// Consume the lease and take its reader, leaving the slot marked leased:
    /// the empty lease's Drop has no reader to return, so the consumer now
    /// belongs to the caller's recording session.
    pub fn into_reader(mut self) -> Option<RecorderReader> {
        self.reader.take()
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

    /// Claim this generation's queue consumer as a [`RecorderLease`]. While
    /// leased, raw reader queries return None and start/stop return false.
    /// A busy or stale claim fails before anything else can start:
    /// `NotConnected` when the slot holds a different owner generation,
    /// `WouldBlock` when another worker already holds the consumer.
    pub fn claim_lease(&self) -> io::Result<RecorderLease> {
        self.claim()
    }

    /// Claim this generation's raw reader for a rebindable session: the
    /// caller feeds it to the recorder crate's `RecordingSession::reattach`
    /// on later owners. Follows the same lease rules as
    /// [`Self::claim_lease`]: a busy or stale claim fails without touching
    /// capture.
    pub fn claim_reader(&self) -> io::Result<RecorderReader> {
        // The empty lease keeps the slot marked leased; its Drop has no
        // reader to return, so the consumer stays owned by the session.
        let lease = self.claim_lease()?;
        Ok(lease.into_reader().expect("claim installs a reader"))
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
