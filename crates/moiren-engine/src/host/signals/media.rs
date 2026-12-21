use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::media::{MediaFeed, MediaGate};

use super::recorder::ReaderSlot;

/// Control-side handle to a media endpoint, tied to the owner generation that
/// prepared its SPSC ring.
pub struct ManagedMediaFeed {
    pub(super) owner_generation: u64,
    pub(super) slot: ReaderSlot<MediaEndpoint>,
    /// Identity of the endpoint this handle was created against. A structural
    /// rebuild replaces the endpoint within the same owner generation, so the
    /// flag retires handles that a generation check alone would silently
    /// re-target at the replacement's ring; claim, query and release compare
    /// it under the slot lock against the endpoint it finds there.
    pub(super) alive: Arc<AtomicBool>,
}

pub(super) struct MediaEndpoint {
    feed: Option<MediaFeed>,
    pub(super) alive: Arc<AtomicBool>,
}

impl From<MediaFeed> for MediaEndpoint {
    fn from(feed: MediaFeed) -> Self {
        Self {
            feed: Some(feed),
            alive: Arc::new(AtomicBool::new(true)),
        }
    }
}

impl Drop for MediaEndpoint {
    fn drop(&mut self) {
        // A playback session owns the control half while claimed. Revocation
        // never waits for the session; the session observes the dead ring
        // (pushes stop draining, `played_frames` stalls) and reconnects
        // through a later owner generation on its own.
        self.alive.store(false, Ordering::Release);
    }
}

impl ManagedMediaFeed {
    pub fn owner_generation(&self) -> u64 {
        self.owner_generation
    }

    /// Read-only queries. A replaced endpoint, a later owner generation or a
    /// claim in flight all read as `None` instead of the replacement's data.
    pub fn channels(&self) -> Option<usize> {
        self.with_feed(|feed| feed.channels())
    }

    pub fn capacity_frames(&self) -> Option<usize> {
        self.with_feed(|feed| feed.capacity_frames())
    }

    pub fn gate(&self) -> Option<MediaGate> {
        self.with_feed(|feed| feed.gate())
    }

    pub fn free_frames(&self) -> Option<usize> {
        self.with_feed(|feed| feed.free_frames())
    }

    pub fn played_frames(&self) -> Option<u64> {
        self.with_feed(|feed| feed.played_frames())
    }

    pub fn underruns(&self) -> Option<u64> {
        self.with_feed(|feed| feed.underruns())
    }

    /// Lease the control half out exclusively (a playback session consumes
    /// it, the way `claim_reader` hands the recorder consumer to a rebindable
    /// session). A replaced endpoint or a generation mismatch fails with
    /// `NotConnected`; an already claimed endpoint with `WouldBlock`.
    ///
    /// The half leaves the endpoint until [`Self::release_feed`] returns it
    /// (a session does that when it cannot serve a replacement transport) or
    /// the endpoint is replaced (structural rebuild, owner change, node
    /// removal). An SPSC ring cannot take a second producer, so dropping a
    /// claimed half cannot re-arm the claim.
    pub fn claim_feed(&self) -> io::Result<MediaFeed> {
        if !self.alive.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "media feed is not active",
            ));
        }
        let mut slot = self.slot.lock().unwrap_or_else(|p| p.into_inner());
        let (_, endpoint) = slot
            .as_mut()
            .filter(|(generation, endpoint)| {
                // Identity, not just the generation: a structural rebuild
                // replaces the endpoint inside the same owner generation.
                *generation == self.owner_generation && Arc::ptr_eq(&endpoint.alive, &self.alive)
            })
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotConnected, "media feed is not active")
            })?;
        // An endpoint inspected under the slot lock is always live: its Drop
        // only runs inside the critical section that replaces or clears it.
        debug_assert!(endpoint.alive.load(Ordering::Acquire));
        endpoint.feed.take().ok_or_else(|| {
            io::Error::new(io::ErrorKind::WouldBlock, "media feed is already claimed")
        })
    }

    /// Returns a half taken by [`Self::claim_feed`] to its endpoint after the
    /// caller could not put it to use (a refused reattach, or an exited
    /// worker's reclaimed half). `true` when the endpoint this handle
    /// identified still owns the slot; `false` when it was replaced or
    /// cleared, so the half belongs to a retired plan and drops with it.
    ///
    /// The identity check runs under the slot lock, the same critical section
    /// that replaces endpoints, so a rebuild cannot park a retired half in a
    /// live slot.
    pub fn release_feed(&self, feed: MediaFeed) -> bool {
        let mut slot = self.slot.lock().unwrap_or_else(|p| p.into_inner());
        let Some((generation, endpoint)) = slot.as_mut() else {
            return false;
        };
        if *generation != self.owner_generation
            || !Arc::ptr_eq(&endpoint.alive, &self.alive)
            || !endpoint.alive.load(Ordering::Acquire)
        {
            return false;
        }
        // A claimed half is the endpoint's only producer. An empty slot can
        // therefore only be missing the half this call hands back; a full one
        // would give the ring a second producer.
        if endpoint.feed.is_some() {
            return false;
        }
        endpoint.feed = Some(feed);
        true
    }

    fn with_feed<T>(&self, f: impl FnOnce(&mut MediaFeed) -> T) -> Option<T> {
        if !self.alive.load(Ordering::Acquire) {
            return None;
        }
        let mut slot = self
            .slot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (generation, endpoint) = slot.as_mut()?;
        // Identity, not just the generation: the flag read above can race a
        // structural rebuild that replaces the endpoint inside the same
        // owner generation.
        if *generation != self.owner_generation || !Arc::ptr_eq(&endpoint.alive, &self.alive) {
            return None;
        }
        endpoint.feed.as_mut().map(f)
    }
}
