use std::{
    collections::BTreeMap,
    io::{self, Seek, Write},
    path::Path,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

#[cfg(feature = "flac")]
use crate::recorder::FlacRecording;
#[cfg(feature = "mp3")]
use crate::recorder::Mp3Recording;
use crate::{
    media::{MediaFeed, MediaGate},
    meter::signal::{AudioWindow, ChannelLevel, SignalLevelMeter},
    processor::{DynamicsPoint, EffectiveSource},
    recorder::{
        RecorderReader, RecorderState, RecorderStats, RecordingSession, RecordingSource,
        WavRecording, spawn_recording,
    },
    spectrum::{SpectrumSettings, SpectrumWindow},
};
use moiren_core::graph::{NodeId, NodeKind, PortId};
use moiren_signal::{
    BlockInit, Bus, HostControl, LatestBlock, LatestValue, PreparedPublisher, PublisherStatus,
    RtHost, Shape, Subscriber, Topic,
};

pub type ManagedLevelTopic = LatestBlock<AudioWindow, ChannelLevel>;
pub type ManagedSpectrumTopic = LatestBlock<SpectrumWindow, f32>;

/// Control-side subscription handle shared by every managed signal flavor:
/// the owning generation plus one bus subscriber. It becomes stale when its
/// owner generation is replaced; staleness against later owner changes is
/// the flavor's per-read concern.
pub struct ManagedSubscription<T: Shape> {
    pub owner_generation: u64,
    pub subscriber: Subscriber<T>,
}

pub type ManagedLevelSubscription = ManagedSubscription<ManagedLevelTopic>;
pub type ManagedSignalSubscription = ManagedSubscription<LatestValue<f32>>;
pub type ManagedSpectrumSubscription = ManagedSubscription<ManagedSpectrumTopic>;

use super::{BackendError, EngineProject, NodeConfig};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ReductionKind {
    Compressor,
    Gate,
    Expander,
    Ducker,
    Limiter,
}

impl ReductionKind {
    fn family(self) -> &'static str {
        match self {
            Self::Compressor => "compressor",
            Self::Gate => "gate",
            Self::Expander => "expander",
            Self::Ducker => "ducker",
            Self::Limiter => "limiter",
        }
    }

    fn of(config: &NodeConfig) -> Option<Self> {
        match config {
            NodeConfig::Compressor(_) => Some(Self::Compressor),
            NodeConfig::Gate(_) => Some(Self::Gate),
            NodeConfig::Expander(_) => Some(Self::Expander),
            NodeConfig::Ducker(_) => Some(Self::Ducker),
            NodeConfig::Limiter(_) => Some(Self::Limiter),
            _ => None,
        }
    }
}

/// One confirmed node's reduction topic. Holding it does not create demand.
#[derive(Debug, Clone)]
pub struct ManagedReductionSource {
    hub: Weak<SignalHub>,
    node: NodeId,
    kind: ReductionKind,
    topic: Topic<LatestValue<f32>>,
}

impl PartialEq for ManagedReductionSource {
    fn eq(&self, other: &Self) -> bool {
        self.topic == other.topic
    }
}

impl Eq for ManagedReductionSource {}

impl ManagedReductionSource {
    pub fn kind(&self) -> NodeKind {
        match self.kind {
            ReductionKind::Compressor => NodeKind::Compressor,
            ReductionKind::Gate => NodeKind::Gate,
            ReductionKind::Expander => NodeKind::Expander,
            ReductionKind::Ducker => NodeKind::Ducker,
            ReductionKind::Limiter => NodeKind::Limiter,
        }
    }

    /// Subscribe off RT. Only publications after this demand count as readings.
    pub fn subscribe(&self) -> Result<ManagedReductionSubscription, String> {
        self.subscribe_reading(false)
    }

    /// Post-filter sidechain peak for the block, in linear amplitude (not dB).
    /// Only Ducker publishes this additional reading.
    pub fn subscribe_detector_level(&self) -> Result<ManagedReductionSubscription, String> {
        if self.kind != ReductionKind::Ducker {
            return Err("detector level is only available on Ducker".into());
        }
        self.subscribe_reading(true)
    }

    /// Demand atomic detector/attenuation pairs independently of the legacy
    /// block-end meter. Do not replay a point from before this subscription.
    pub fn subscribe_work_point(&self) -> Result<ManagedPointSubscription, String> {
        let hub = self.hub.upgrade().ok_or("dynamics owner is closed")?;
        let mut guard = hub.directory.lock().unwrap_or_else(|p| p.into_inner());
        let dir = &mut *guard;
        if dir.active_reductions.get(&self.node) != Some(self) {
            return Err("dynamics signal is not active".into());
        }
        let topic = dir
            .work_points
            .get(&(self.node, self.kind))
            .ok_or("work point is not active")?;
        let subscriber = dir
            .bus
            .subscribe(topic, Default::default())
            .map_err(|e| e.to_string())?;
        Ok(ManagedPointSubscription {
            subscriber,
            after_sequence: topic.stats().attempts,
        })
    }

    fn subscribe_reading(&self, detector: bool) -> Result<ManagedReductionSubscription, String> {
        let hub = self.hub.upgrade().ok_or("gain reduction owner is closed")?;
        let mut dir = hub.directory.lock().unwrap_or_else(|p| p.into_inner());
        if dir.active_reductions.get(&self.node) != Some(self) {
            return Err("gain reduction signal is not active".into());
        }
        let dir = &mut *dir;
        let topic = if detector {
            dir.detector_levels
                .get(&self.node)
                .ok_or("detector level is not active")?
        } else {
            &self.topic
        };
        let subscriber = dir
            .bus
            .subscribe(topic, Default::default())
            .map_err(|error| error.to_string())?;
        // Latest subscriptions can be seeded while other readers have demand.
        // Capture the watermark after subscribing to exclude that replay.
        let after_sequence = topic.stats().attempts;
        Ok(ManagedReductionSubscription {
            subscriber,
            after_sequence,
        })
    }
}

type PointSignal = LatestValue<Option<DynamicsPoint>>;

pub struct ManagedPointSubscription {
    subscriber: Subscriber<PointSignal>,
    after_sequence: u64,
}

impl ManagedPointSubscription {
    pub fn publisher_present(&self) -> bool {
        self.subscriber.status().publisher == PublisherStatus::Bound
    }

    /// No message leaves a still-fresh point alone. A published `None` clears
    /// it immediately (silence, disconnected external key, or bypass).
    pub fn read_latest(&mut self) -> Option<Option<DynamicsPoint>> {
        let message = self.subscriber.read_latest()?;
        (self.publisher_present() && message.meta.sequence > self.after_sequence)
            .then_some(message.value)
    }
}

/// Control-side reader of nonnegative dB attenuation, or linear peak when
/// obtained from `subscribe_detector_level`.
pub struct ManagedReductionSubscription {
    subscriber: Subscriber<LatestValue<f32>>,
    after_sequence: u64,
}

impl ManagedReductionSubscription {
    pub fn publisher_present(&self) -> bool {
        self.subscriber.status().publisher == PublisherStatus::Bound
    }

    pub fn read_latest(&mut self) -> Option<f32> {
        let message = self.subscriber.read_latest()?;
        (self.publisher_present()
            && message.meta.sequence > self.after_sequence
            && message.value.is_finite()
            && message.value >= 0.0)
            .then_some(message.value)
    }
}

/// One confirmed node's effective-source topic, parallel to its reduction
/// topic (design 27, R-da): same family segment, separate payload, so the
/// two subscriptions of one node never share a topic. Holding it does not
/// create demand.
#[derive(Debug, Clone)]
pub struct ManagedEffectiveSource {
    hub: Weak<SignalHub>,
    node: NodeId,
    kind: ReductionKind,
    topic: Topic<LatestValue<EffectiveSource>>,
}

impl PartialEq for ManagedEffectiveSource {
    fn eq(&self, other: &Self) -> bool {
        self.topic == other.topic
    }
}

impl Eq for ManagedEffectiveSource {}

impl ManagedEffectiveSource {
    pub fn kind(&self) -> NodeKind {
        match self.kind {
            ReductionKind::Compressor => NodeKind::Compressor,
            ReductionKind::Gate => NodeKind::Gate,
            ReductionKind::Expander => NodeKind::Expander,
            ReductionKind::Ducker => NodeKind::Ducker,
            ReductionKind::Limiter => NodeKind::Limiter,
        }
    }

    /// Subscribe off RT. Only publications after this demand count as readings.
    pub fn subscribe(&self) -> Result<ManagedEffectiveSourceSubscription, String> {
        let hub = self
            .hub
            .upgrade()
            .ok_or("effective source owner is closed")?;
        let mut dir = hub.directory.lock().unwrap_or_else(|p| p.into_inner());
        if dir.active_effective_sources.get(&self.node) != Some(self) {
            return Err("effective source signal is not active".into());
        }
        let subscriber = dir
            .bus
            .subscribe(&self.topic, Default::default())
            .map_err(|error| error.to_string())?;
        // Latest subscriptions can be seeded while other readers have demand.
        // Capture the watermark after subscribing to exclude that replay.
        let after_sequence = self.topic.stats().attempts;
        Ok(ManagedEffectiveSourceSubscription {
            subscriber,
            after_sequence,
        })
    }
}

/// Control-side reader of the detector source a dynamics kernel actually
/// used at the end of a DSP block.
pub struct ManagedEffectiveSourceSubscription {
    subscriber: Subscriber<LatestValue<EffectiveSource>>,
    after_sequence: u64,
}

impl ManagedEffectiveSourceSubscription {
    pub fn publisher_present(&self) -> bool {
        self.subscriber.status().publisher == PublisherStatus::Bound
    }

    pub fn read_latest(&mut self) -> Option<EffectiveSource> {
        let message = self.subscriber.read_latest()?;
        (self.publisher_present() && message.meta.sequence > self.after_sequence)
            .then_some(message.value)
    }
}

type ReaderSlot<T> = Arc<Mutex<Option<(u64, T)>>>;

/// Control-side handle to a recorder endpoint, tied to the owner generation
/// that prepared its SPSC queue.
pub struct ManagedRecorderReader {
    owner_generation: u64,
    slot: ReaderSlot<RecorderEndpoint>,
}

struct RecorderEndpoint {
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

/// Control-side handle to a media endpoint, tied to the owner generation that
/// prepared its SPSC ring.
pub struct ManagedMediaFeed {
    owner_generation: u64,
    slot: ReaderSlot<MediaEndpoint>,
    /// Identity of the endpoint this handle was created against. A structural
    /// rebuild replaces the endpoint within the same owner generation, so the
    /// flag retires handles that a generation check alone would silently
    /// re-target at the replacement's ring; claim, query and release compare
    /// it under the slot lock against the endpoint it finds there.
    alive: Arc<AtomicBool>,
}

struct MediaEndpoint {
    feed: Option<MediaFeed>,
    alive: Arc<AtomicBool>,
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

#[derive(Default)]
pub(crate) struct PreparedReaders {
    // None explicitly retains an existing endpoint after validated observer
    // reuse; absence removes it. Never replace a retained recording queue.
    pub recorders: BTreeMap<NodeId, Option<RecorderReader>>,
    // Same protocol for media feeds. A reused playlist node keeps its hub
    // endpoint (None): the update compiler transfers the original RT source,
    // so a freshly allocated ring here would orphan the queued audio.
    pub media: BTreeMap<NodeId, Option<MediaFeed>>,
}

struct Directory {
    bus: Bus,
    generation: u64,
    reductions: BTreeMap<(NodeId, ReductionKind), Topic<LatestValue<f32>>>,
    work_points: BTreeMap<(NodeId, ReductionKind), Topic<PointSignal>>,
    detector_levels: BTreeMap<NodeId, Topic<LatestValue<f32>>>,
    active_reductions: Arc<BTreeMap<NodeId, ManagedReductionSource>>,
    effective_sources: BTreeMap<(NodeId, ReductionKind), Topic<LatestValue<EffectiveSource>>>,
    active_effective_sources: Arc<BTreeMap<NodeId, ManagedEffectiveSource>>,
    // Prepared/retired shapes coexist with the active shape until all plan
    // leases retire. Preparation never changes the public subscription target.
    levels: BTreeMap<(NodeId, PortId, usize), Topic<ManagedLevelTopic>>,
    active_levels: BTreeMap<NodeId, Topic<ManagedLevelTopic>>,
    spectra: BTreeMap<(NodeId, usize, usize), Topic<ManagedSpectrumTopic>>,
    active_spectra: BTreeMap<NodeId, Topic<ManagedSpectrumTopic>>,
    recorders: BTreeMap<NodeId, ReaderSlot<RecorderEndpoint>>,
    media: BTreeMap<NodeId, ReaderSlot<MediaEndpoint>>,
}
pub(crate) struct SignalHub {
    directory: Mutex<Directory>,
    pump_topic_checks: usize,
}
impl SignalHub {
    pub(crate) fn new(config: moiren_signal::BusConfig) -> Result<Self, String> {
        Ok(Self {
            // The bus visits directory slots, including empty ones, and needs
            // separate visits to snapshot Latest and deliver each recipient.
            // A fixed small budget makes sparse, large-capacity hosts stale.
            pump_topic_checks: config.max_topics.saturating_mul(4),
            directory: Mutex::new(Directory {
                bus: Bus::new(config).map_err(|error| error.to_string())?,
                generation: 0,
                reductions: BTreeMap::new(),
                work_points: BTreeMap::new(),
                detector_levels: BTreeMap::new(),
                active_reductions: Arc::default(),
                effective_sources: BTreeMap::new(),
                active_effective_sources: Arc::default(),
                levels: BTreeMap::new(),
                active_levels: BTreeMap::new(),
                spectra: BTreeMap::new(),
                active_spectra: BTreeMap::new(),
                recorders: BTreeMap::new(),
                media: BTreeMap::new(),
            }),
        })
    }
    pub(crate) fn create_host(
        &self,
        generation: u64,
        capacity: usize,
    ) -> Result<(HostControl, RtHost), BackendError> {
        let mut guard = self
            .directory
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let directory = &mut *guard;
        directory.active_levels.clear();
        directory.active_spectra.clear();
        directory.active_reductions = Arc::default();
        directory.active_effective_sources = Arc::default();
        unregister_topics(
            &mut directory.bus,
            std::mem::take(&mut directory.reductions),
        )?;
        unregister_topics(
            &mut directory.bus,
            std::mem::take(&mut directory.effective_sources),
        )?;
        unregister_topics(
            &mut directory.bus,
            std::mem::take(&mut directory.detector_levels),
        )?;
        unregister_topics(
            &mut directory.bus,
            std::mem::take(&mut directory.work_points),
        )?;
        directory.generation = generation;
        unregister_topics(&mut directory.bus, std::mem::take(&mut directory.levels))?;
        unregister_topics(&mut directory.bus, std::mem::take(&mut directory.spectra))?;
        clear_slots(&mut directory.recorders);
        clear_slots(&mut directory.media);
        directory.bus.create_host(capacity).map_err(failed)
    }
    pub(crate) fn prepare_levels<S: crate::sample::ProcessingSample>(
        &self,
        project: &EngineProject,
        host: &HostControl,
        bindings: &mut crate::compiler::NodeBindings<S>,
    ) -> Result<(), BackendError> {
        let mut guard = self.directory.lock().unwrap_or_else(|p| p.into_inner());
        let directory = &mut *guard;
        for node in project.graph.nodes() {
            let port = match node.kind() {
                moiren_core::graph::NodeKind::Sink => node.inputs().first(),
                _ => node.outputs().first(),
            }
            .expect("validated IO port");
            let shape = (node.id(), port.id(), port.channels());
            let generation = directory.generation;
            let topic =
                topic_or_register(&mut directory.bus, &mut directory.levels, shape, |bus| {
                    bus.register_latest_block(
                        &format!(
                            "owner/{}/node/{:?}/level/{:?}/{}",
                            generation,
                            node.id(),
                            port.id(),
                            port.channels()
                        ),
                        BlockInit {
                            header: AudioWindow {
                                timeline_epoch: 0,
                                frame_start: 0,
                                frame_end: 0,
                                sample_rate: 0.0,
                            },
                            element: ChannelLevel {
                                peak: 0.0,
                                rms: 0.0,
                            },
                            capacity: port.channels(),
                        },
                    )
                })?;
            let publisher = host
                .prepare(&topic, host.new_binding().map_err(failed)?)
                .map_err(failed)?;
            let window_frames = match project.nodes.get(&node.id()) {
                Some(NodeConfig::Meter(settings)) => settings.window_frames,
                _ => crate::meter::ui_window_frames(project.processing.engine.processing_sr),
            };
            let meter =
                SignalLevelMeter::new(port.channels(), window_frames, publisher).map_err(failed)?;
            match node.kind() {
                moiren_core::graph::NodeKind::Sink => bindings.observe_input(port.id(), meter),
                _ => bindings.observe_output(port.id(), meter),
            }
            .map_err(failed)?;
        }
        Ok(())
    }

    pub(crate) fn prepare_spectrum(
        &self,
        node: NodeId,
        channels: usize,
        settings: SpectrumSettings,
        host: &HostControl,
    ) -> Result<PreparedPublisher<ManagedSpectrumTopic>, BackendError> {
        let mut guard = self
            .directory
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let directory = &mut *guard;
        // The host topic carries the exact source window, not magnitudes:
        // the transform runs on whichever control thread reads it.
        let capacity = channels
            .checked_mul(settings.fft_size)
            .ok_or_else(|| failed("spectrum topic capacity overflow"))?;
        let shape = (node, channels, settings.fft_size);
        let generation = directory.generation;
        let topic = topic_or_register(&mut directory.bus, &mut directory.spectra, shape, |bus| {
            bus.register_latest_block(
                &format!(
                    "owner/{}/node/{node:?}/spectrum/{channels}/{}",
                    generation, settings.fft_size
                ),
                BlockInit {
                    header: SpectrumWindow {
                        timeline_epoch: 0,
                        frame_start: 0,
                        frame_end: 0,
                        sample_rate: 0.0,
                        fft_size: settings.fft_size,
                        channels,
                    },
                    element: 0.0_f32,
                    capacity,
                },
            )
        })?;
        host.prepare(&topic, host.new_binding().map_err(failed)?)
            .map_err(failed)
    }

    pub(crate) fn subscribe_spectrum(
        &self,
        node: NodeId,
    ) -> Result<ManagedSpectrumSubscription, String> {
        let mut guard = self
            .directory
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let directory = &mut *guard;
        let (owner_generation, subscriber) = subscribe_active(
            &mut directory.bus,
            directory.generation,
            directory.active_spectra.get(&node),
            "spectrum signal is not prepared",
        )?;
        Ok(ManagedSpectrumSubscription {
            owner_generation,
            subscriber,
        })
    }
    pub(crate) fn install_readers(&self, generation: u64, readers: PreparedReaders) {
        let mut directory = self
            .directory
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut recorders = readers
            .recorders
            .into_iter()
            .map(|(node, reader)| (node, reader.map(RecorderEndpoint::from)))
            .collect();
        install_slots(&mut directory.recorders, generation, &mut recorders);
        let mut media = readers
            .media
            .into_iter()
            .map(|(node, feed)| (node, feed.map(MediaEndpoint::from)))
            .collect();
        install_slots(&mut directory.media, generation, &mut media);
    }

    pub(crate) fn activate(self: &Arc<Self>, generation: u64, project: &EngineProject) {
        let mut directory = self.directory.lock().unwrap_or_else(|p| p.into_inner());
        if directory.generation != generation {
            return;
        }
        let mut levels = BTreeMap::new();
        let mut spectra = BTreeMap::new();
        let mut reductions = BTreeMap::new();
        let mut effective_sources = BTreeMap::new();
        for node in project.graph.nodes() {
            let port = match node.kind() {
                moiren_core::graph::NodeKind::Sink => node.inputs().first(),
                _ => node.outputs().first(),
            }
            .expect("validated IO port");
            let topic = &directory.levels[&(node.id(), port.id(), port.channels())];
            levels.insert(node.id(), topic.clone());
            if let Some(settings) = project
                .nodes
                .get(&node.id())
                .and_then(NodeConfig::spectrum_settings)
            {
                let topic = &directory.spectra[&(node.id(), port.channels(), settings.fft_size)];
                spectra.insert(node.id(), topic.clone());
            }
            if let Some(kind) = project.nodes.get(&node.id()).and_then(ReductionKind::of) {
                reductions.insert(
                    node.id(),
                    ManagedReductionSource {
                        hub: Arc::downgrade(self),
                        node: node.id(),
                        kind,
                        topic: directory.reductions[&(node.id(), kind)].clone(),
                    },
                );
                effective_sources.insert(
                    node.id(),
                    ManagedEffectiveSource {
                        hub: Arc::downgrade(self),
                        node: node.id(),
                        kind,
                        topic: directory.effective_sources[&(node.id(), kind)].clone(),
                    },
                );
            }
        }
        directory.active_levels = levels;
        directory.active_spectra = spectra;
        if *directory.active_reductions != reductions {
            directory.active_reductions = Arc::new(reductions);
        }
        if *directory.active_effective_sources != effective_sources {
            directory.active_effective_sources = Arc::new(effective_sources);
        }
    }

    pub(crate) fn clear_readers(&self, generation: u64) {
        let mut directory = self
            .directory
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        clear_generation(&mut directory.recorders, generation);
        clear_generation(&mut directory.media, generation);
        if directory.generation == generation {
            directory.active_levels.clear();
            directory.active_spectra.clear();
            if !directory.active_reductions.is_empty() {
                directory.active_reductions = Arc::default();
            }
            if !directory.active_effective_sources.is_empty() {
                directory.active_effective_sources = Arc::default();
            }
        }
    }

    pub(crate) fn recorder_reader(&self, node: NodeId) -> Result<ManagedRecorderReader, String> {
        let directory = self
            .directory
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (owner_generation, slot) = reader_handle(
            &directory.recorders,
            node,
            "recorder reader is not prepared",
            "recorder reader is not active",
        )?;
        Ok(ManagedRecorderReader {
            owner_generation,
            slot,
        })
    }
    pub(crate) fn media_feed(&self, node: NodeId) -> Result<ManagedMediaFeed, String> {
        let directory = self
            .directory
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (owner_generation, slot) = reader_handle(
            &directory.media,
            node,
            "media feed is not prepared",
            "media feed is not active",
        )?;
        // `reader_handle` only returns slots that currently hold an endpoint,
        // so its identity flag is always present here.
        let alive = slot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_ref()
            .map(|(_, endpoint)| Arc::clone(&endpoint.alive))
            .expect("reader_handle validated the slot");
        Ok(ManagedMediaFeed {
            owner_generation,
            slot,
            alive,
        })
    }
    pub(crate) fn subscribe_level(&self, node: NodeId) -> Result<ManagedLevelSubscription, String> {
        let mut guard = self.directory.lock().unwrap_or_else(|p| p.into_inner());
        let directory = &mut *guard;
        let (owner_generation, subscriber) = subscribe_active(
            &mut directory.bus,
            directory.generation,
            directory.active_levels.get(&node),
            "node level signal is not prepared",
        )?;
        Ok(ManagedLevelSubscription {
            owner_generation,
            subscriber,
        })
    }
    pub(crate) fn prepare_reduction(
        &self,
        node: NodeId,
        kind: ReductionKind,
        host: &HostControl,
    ) -> Result<PreparedPublisher<LatestValue<f32>>, BackendError> {
        let mut guard = self
            .directory
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let directory = &mut *guard;
        let generation = directory.generation;
        let family = kind.family();
        let topic = topic_or_register(
            &mut directory.bus,
            &mut directory.reductions,
            (node, kind),
            |bus| {
                bus.register_latest_value(
                    &format!("owner/{generation}/node/{node:?}/{family}/reduction"),
                    0.0_f32,
                )
            },
        )?;
        host.prepare(&topic, host.new_binding().map_err(failed)?)
            .map_err(failed)
    }
    /// The effective-source counterpart of [`SignalHub::prepare_reduction`]:
    /// same `owner/{generation}/node/{node:?}/{family}` prefix, an
    /// `effective-source` leaf instead of `reduction` (design 27, R-da).
    /// The initial value is meaningless — subscribers only count publications
    /// after their demand — so it just seeds the typed default.
    ///
    /// `key` is the binding key the node's reduction publisher was prepared
    /// under: the lowering binds one operation's publishers under exactly one
    /// key, so the pair cannot mint separate keys and the frozen reduction
    /// entry stays the sole key source.
    pub(crate) fn prepare_effective_source(
        &self,
        node: NodeId,
        kind: ReductionKind,
        key: moiren_signal::BindingKey,
        host: &HostControl,
    ) -> Result<PreparedPublisher<LatestValue<EffectiveSource>>, BackendError> {
        let mut guard = self
            .directory
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let directory = &mut *guard;
        let generation = directory.generation;
        let family = kind.family();
        let topic = topic_or_register(
            &mut directory.bus,
            &mut directory.effective_sources,
            (node, kind),
            |bus| {
                bus.register_latest_value(
                    &format!("owner/{generation}/node/{node:?}/{family}/effective-source"),
                    EffectiveSource::Internal,
                )
            },
        )?;
        host.prepare(&topic, key).map_err(failed)
    }
    pub(crate) fn prepare_work_point(
        &self,
        node: NodeId,
        kind: ReductionKind,
        key: moiren_signal::BindingKey,
        host: &HostControl,
    ) -> Result<PreparedPublisher<PointSignal>, BackendError> {
        let mut guard = self.directory.lock().unwrap_or_else(|p| p.into_inner());
        let directory = &mut *guard;
        let generation = directory.generation;
        let family = kind.family();
        let topic = topic_or_register(
            &mut directory.bus,
            &mut directory.work_points,
            (node, kind),
            |bus| {
                bus.register_latest_value(
                    &format!("owner/{generation}/node/{node:?}/{family}/work-point"),
                    None,
                )
            },
        )?;
        host.prepare(&topic, key).map_err(failed)
    }

    pub(crate) fn prepare_detector_level(
        &self,
        node: NodeId,
        key: moiren_signal::BindingKey,
        host: &HostControl,
    ) -> Result<PreparedPublisher<LatestValue<f32>>, BackendError> {
        let mut guard = self.directory.lock().unwrap_or_else(|p| p.into_inner());
        let directory = &mut *guard;
        let generation = directory.generation;
        let topic = topic_or_register(
            &mut directory.bus,
            &mut directory.detector_levels,
            node,
            |bus| {
                bus.register_latest_value(
                    &format!("owner/{generation}/node/{node:?}/ducker/detector-level"),
                    0.0_f32,
                )
            },
        )?;
        host.prepare(&topic, key).map_err(failed)
    }

    pub(crate) fn subscribe_compressor(
        &self,
        node: NodeId,
    ) -> Result<ManagedSignalSubscription, String> {
        let mut guard = self
            .directory
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let directory = &mut *guard;
        let (owner_generation, subscriber) = subscribe_active(
            &mut directory.bus,
            directory.generation,
            directory
                .active_reductions
                .get(&node)
                .filter(|source| source.kind == ReductionKind::Compressor)
                .map(|source| &source.topic),
            "compressor signal is not prepared",
        )?;
        Ok(ManagedSignalSubscription {
            owner_generation,
            subscriber,
        })
    }

    pub(crate) fn gain_reduction_sources(&self) -> Arc<BTreeMap<NodeId, ManagedReductionSource>> {
        self.directory
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .active_reductions
            .clone()
    }

    pub(crate) fn effective_sources(&self) -> Arc<BTreeMap<NodeId, ManagedEffectiveSource>> {
        self.directory
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .active_effective_sources
            .clone()
    }

    pub(crate) fn pump(&self) {
        let mut directory = self
            .directory
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        directory.bus.pump(moiren_signal::PumpBudget {
            topic_checks: self.pump_topic_checks,
            deliveries: 256,
            copy_bytes: 1024 * 1024,
        });
    }
    pub(crate) fn poll_interval(&self, idle: std::time::Duration) -> std::time::Duration {
        if self.has_demand() {
            // Both the engine and compatibility bridge can queue a meter
            // window. One millisecond per stage leaves room for analysis
            // windows and scheduler jitter within a 120 Hz presentation frame.
            idle.min(std::time::Duration::from_millis(1))
        } else {
            idle
        }
    }
    pub(crate) fn has_demand(&self) -> bool {
        self.directory
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .bus
            .has_business_demand()
    }
    pub(crate) fn prune(&self, project: Option<&EngineProject>) {
        let mut directory = self
            .directory
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        // Split the directory borrow: each family prunes against its own
        // active-topic map while the bus mutates independently.
        let Directory {
            bus,
            reductions,
            detector_levels,
            work_points,
            active_reductions,
            effective_sources,
            active_effective_sources,
            levels,
            active_levels,
            spectra,
            active_spectra,
            recorders,
            media,
            ..
        } = &mut *directory;
        unregister_stale(bus, reductions, |(node, _), topic| {
            active_reductions.get(node).map(|source| &source.topic) != Some(topic)
        });
        unregister_stale(bus, work_points, |(node, kind), _| {
            active_reductions
                .get(node)
                .is_none_or(|source| source.kind != *kind)
        });
        unregister_stale(bus, detector_levels, |node, _| {
            active_reductions
                .get(node)
                .is_none_or(|source| source.kind != ReductionKind::Ducker)
        });
        unregister_stale(bus, effective_sources, |(node, _), topic| {
            active_effective_sources
                .get(node)
                .map(|source| &source.topic)
                != Some(topic)
        });
        unregister_stale(bus, spectra, |(node, ..), topic| {
            active_spectra.get(node) != Some(topic)
        });
        unregister_stale(bus, levels, |(node, ..), topic| {
            active_levels.get(node) != Some(topic)
        });
        if let Some(project) = project {
            prune_slots(recorders, &project.nodes, |config| {
                matches!(config, NodeConfig::Recorder(_))
            });
            prune_slots(media, &project.nodes, |config| {
                matches!(config, NodeConfig::MediaPlaylist(_))
            });
        }
    }
}

fn install_slots<T>(
    slots: &mut BTreeMap<NodeId, ReaderSlot<T>>,
    generation: u64,
    readers: &mut BTreeMap<NodeId, Option<T>>,
) {
    let active_nodes: std::collections::BTreeSet<_> = readers.keys().copied().collect();
    for (node, reader) in std::mem::take(readers) {
        let Some(reader) = reader else {
            debug_assert!(slots.get(&node).is_some_and(|slot| {
                slot.lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .as_ref()
                    .is_some_and(|(owner, _)| *owner == generation)
            }));
            continue;
        };
        let slot = slots
            .entry(node)
            .or_insert_with(|| Arc::new(Mutex::new(None)));
        *slot.lock().unwrap_or_else(|poison| poison.into_inner()) = Some((generation, reader));
    }
    slots.retain(|node, slot| {
        if active_nodes.contains(node) {
            return true;
        }
        *slot.lock().unwrap_or_else(|poison| poison.into_inner()) = None;
        false
    });
}

/// Shared prune step of every topic family: collect the entries `stale`
/// reports, unregister them from the bus, and drop only the ones that
/// unregistered cleanly (a busy lease keeps its entry for a later prune).
fn unregister_stale<K: Ord + Copy, T: Shape>(
    bus: &mut Bus,
    cache: &mut BTreeMap<K, Topic<T>>,
    stale: impl Fn(&K, &Topic<T>) -> bool,
) {
    let removed: Vec<_> = cache
        .iter()
        .filter(|(key, topic)| stale(key, topic))
        .map(|(&key, topic)| (key, topic.clone()))
        .collect();
    for (key, topic) in removed {
        if bus.unregister(&topic).is_ok() {
            cache.remove(&key);
        }
    }
}

/// Shared error mapping of every bus/host failure this hub surfaces to the
/// backend: [`BackendError::Failed`] carrying the source message. A file-local
/// helper rather than a `From` impl so unrelated `?` sites keep their
/// inference and match exhaustiveness untouched.
fn failed(error: impl std::fmt::Display) -> BackendError {
    BackendError::Failed(error.to_string())
}

/// Get-or-register shared by every shape-keyed topic cache: a hit reuses the
/// topic an earlier (possibly retired) preparation registered, a miss
/// registers through `build` and caches the result. Caching by shape rather
/// than by active plan lets compatible successors share one topic, and the
/// name formatting runs only on the miss path.
fn topic_or_register<K: Ord + Copy, T: Shape>(
    bus: &mut Bus,
    cache: &mut BTreeMap<K, Topic<T>>,
    key: K,
    build: impl FnOnce(&mut Bus) -> Result<Topic<T>, moiren_signal::RegisterError>,
) -> Result<Topic<T>, BackendError> {
    if let Some(topic) = cache.get(&key) {
        return Ok(topic.clone());
    }
    let topic = build(bus).map_err(failed)?;
    cache.insert(key, topic.clone());
    Ok(topic)
}

/// Shared subscribe step of the three managed subscription flavors: resolve
/// the currently active topic, then bind one subscriber under the current
/// owner generation. Staleness against later owner changes is the caller's
/// per-read concern, not the subscription's.
fn subscribe_active<T: Shape>(
    bus: &mut Bus,
    generation: u64,
    topic: Option<&Topic<T>>,
    unprepared: &str,
) -> Result<(u64, Subscriber<T>), String> {
    let topic = topic.ok_or_else(|| unprepared.to_string())?;
    Ok((
        generation,
        bus.subscribe(topic, Default::default())
            .map_err(|error| error.to_string())?,
    ))
}

/// Shared half of the meter/recorder reader twins: resolve a node's reader
/// slot and the owner generation stamped inside it. A missing slot means the
/// observer was never prepared; an empty one means it is not active.
fn reader_handle<T>(
    slots: &BTreeMap<NodeId, ReaderSlot<T>>,
    node: NodeId,
    unprepared: &str,
    inactive: &str,
) -> Result<(u64, ReaderSlot<T>), String> {
    let slot = slots
        .get(&node)
        .cloned()
        .ok_or_else(|| unprepared.to_string())?;
    let owner_generation = slot
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .as_ref()
        .map(|(generation, _)| *generation)
        .ok_or_else(|| inactive.to_string())?;
    Ok((owner_generation, slot))
}

/// Retire one full topic family when a new owner takes over the bus. The map
/// has been taken up front, so a failed unregister drops its entries on the
/// returning error instead of leaving the directory pointing at dead topics.
fn unregister_topics<K, T: Shape>(
    bus: &mut Bus,
    topics: BTreeMap<K, Topic<T>>,
) -> Result<(), BackendError> {
    for topic in topics.into_values() {
        bus.unregister(&topic).map_err(failed)?;
    }
    Ok(())
}

fn clear_slots<T>(slots: &mut BTreeMap<NodeId, ReaderSlot<T>>) {
    for slot in slots.values() {
        *slot.lock().unwrap_or_else(|poison| poison.into_inner()) = None;
    }
    slots.clear();
}

fn clear_generation<T>(slots: &mut BTreeMap<NodeId, ReaderSlot<T>>, generation: u64) {
    slots.retain(|_, slot| {
        let mut value = slot.lock().unwrap_or_else(|poison| poison.into_inner());
        if value
            .as_ref()
            .is_some_and(|(owner, _)| *owner == generation)
        {
            *value = None;
        }
        value.is_some()
    });
}

fn prune_slots<T>(
    slots: &mut BTreeMap<NodeId, ReaderSlot<T>>,
    nodes: &BTreeMap<NodeId, NodeConfig>,
    keep: impl Fn(&NodeConfig) -> bool,
) {
    slots.retain(|node, slot| {
        if nodes.get(node).is_some_and(&keep) {
            return true;
        }
        *slot.lock().unwrap_or_else(|poison| poison.into_inner()) = None;
        false
    });
}

#[cfg(test)]
mod scheduling_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn new_reduction_demand_excludes_replay_from_another_reader() {
        let hub = Arc::new(SignalHub::new(Default::default()).unwrap());
        let (control, mut host) = hub.create_host(1, 1).unwrap();
        let mut graph = moiren_core::graph::LogicalGraph::new();
        let node = graph.create_node(NodeKind::Limiter, 1).unwrap();
        let publisher = hub
            .prepare_reduction(node, ReductionKind::Limiter, &control)
            .unwrap();
        assert!(hub.gain_reduction_sources().is_empty());
        let source = {
            let mut directory = hub.directory.lock().unwrap();
            let source = ManagedReductionSource {
                hub: Arc::downgrade(&hub),
                node,
                kind: ReductionKind::Limiter,
                topic: directory.reductions[&(node, ReductionKind::Limiter)].clone(),
            };
            directory.active_reductions = Arc::new(BTreeMap::from([(node, source.clone())]));
            source
        };
        let binding = publisher.erase();
        let update = control
            .prepare_update(std::slice::from_ref(&binding))
            .unwrap();
        let operation = update.op_bindings(binding.key()).unwrap();
        drop(host.activate(update).unwrap());
        assert!(!hub.has_demand());
        let mut first = source.subscribe().unwrap();
        let mut publish = |db| {
            host.begin_block();
            host.scope(&operation)
                .publish(&publisher.handle(), db)
                .unwrap();
            hub.pump();
        };
        publish(4.0);
        assert_eq!(first.read_latest(), Some(4.0));
        let mut second = source.subscribe().unwrap();
        assert_eq!(second.read_latest(), None);
        publish(0.0);
        assert_eq!(second.read_latest(), Some(0.0));
        drop((first, second));
        assert!(!hub.has_demand());
    }

    #[test]
    fn sparse_large_directory_delivers_a_level_in_one_pump() {
        let hub = SignalHub::new(moiren_signal::BusConfig {
            max_topics: 8192,
            ..Default::default()
        })
        .unwrap();
        let (control, mut host) = hub.create_host(1, 1).unwrap();
        let (topic, mut subscriber) = {
            let mut directory = hub.directory.lock().unwrap();
            let topic = directory
                .bus
                .register_latest_value("sparse/level", 0.0_f32)
                .unwrap();
            let subscriber = directory.bus.subscribe(&topic, Default::default()).unwrap();
            (topic, subscriber)
        };
        let key = control.new_binding().unwrap();
        let publisher = control.prepare(&topic, key).unwrap();
        let update = control.prepare_update(&[publisher.erase()]).unwrap();
        let operation = update.op_bindings(key).unwrap();
        drop(host.activate(update).unwrap());
        host.begin_block();
        host.scope(&operation)
            .publish(&publisher.handle(), 0.75)
            .unwrap();
        hub.pump();
        assert_eq!(
            subscriber.read_latest().map(|value| value.value),
            Some(0.75)
        );
    }

    #[test]
    fn high_rate_polling_follows_demand_and_respects_a_faster_configured_poll() {
        let hub = SignalHub::new(Default::default()).unwrap();
        let idle = Duration::from_millis(20);
        assert_eq!(hub.poll_interval(idle), idle);
        let subscriber = {
            let mut directory = hub.directory.lock().unwrap();
            let topic = directory
                .bus
                .register_latest_value("scheduling-test", 0.0_f32)
                .unwrap();
            directory.bus.subscribe(&topic, Default::default()).unwrap()
        };
        assert_eq!(hub.poll_interval(idle), Duration::from_millis(1));
        assert_eq!(
            hub.poll_interval(Duration::from_millis(1)),
            Duration::from_millis(1)
        );
        drop(subscriber);
        assert_eq!(hub.poll_interval(idle), idle);
    }
}

#[cfg(test)]
mod reader_tests {
    use super::*;
    use crate::media::{MediaSettings, media_source};

    /// A fresh control half for one test endpoint. The RT half is dropped with
    /// the helper: these tests only exercise the control-side claim protocol,
    /// which never pushes into the ring.
    fn endpoint() -> MediaFeed {
        let (_source, feed) = media_source(
            1,
            MediaSettings {
                buffer_frames: 1_024,
            },
        )
        .expect("valid transport");
        feed
    }

    /// Installs one media endpoint for `node` at `generation`.
    fn install_media(hub: &SignalHub, generation: u64, node: NodeId) {
        hub.install_readers(
            generation,
            PreparedReaders {
                media: BTreeMap::from([(node, Some(endpoint()))]),
                ..Default::default()
            },
        );
    }

    fn new_node() -> NodeId {
        let mut graph = moiren_core::graph::LogicalGraph::new();
        graph
            .create_node(NodeKind::MediaPlaylist, 1)
            .expect("valid media node")
    }

    /// Reconstructs the claim's TOCTOU interleaving: the endpoint is replaced
    /// inside the same owner generation after a caller has already passed the
    /// out-of-lock liveness read, and before it takes the slot lock. The
    /// replacement's ring must not be leased to the stale handle — a
    /// generation check alone would.
    #[test]
    fn a_same_generation_replacement_is_refused_by_the_old_handle() {
        let hub = SignalHub::new(Default::default()).expect("hub");
        let node = new_node();
        install_media(&hub, 1, node);
        let handle = hub.media_feed(node).expect("the slot holds an endpoint");
        // Stage the race: the old endpoint stays alive (its flag still reads
        // live, exactly what the racing caller saw) while a replacement takes
        // its place at the same generation.
        let (_, old) = handle
            .slot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take()
            .expect("installed endpoint");
        *handle
            .slot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) =
            Some((1, MediaEndpoint::from(endpoint())));
        assert!(old.alive.load(Ordering::Acquire));
        assert_eq!(
            handle
                .claim_feed()
                .err()
                .expect("the stale handle is refused")
                .kind(),
            io::ErrorKind::NotConnected
        );
        assert_eq!(handle.channels(), None);
        assert_eq!(handle.gate(), None);
    }

    /// A claimed half is recoverable through an explicit release (which a
    /// refused/retired session uses) and never through a replacement
    /// endpoint, whose ring it no longer belongs to.
    #[test]
    fn a_released_media_half_rearms_its_endpoint_but_not_a_replacement() {
        let hub = SignalHub::new(Default::default()).expect("hub");
        let node = new_node();
        install_media(&hub, 1, node);
        let handle = hub.media_feed(node).expect("the slot holds an endpoint");
        let claimed = handle.claim_feed().expect("the endpoint is unclaimed");
        assert_eq!(
            handle
                .claim_feed()
                .err()
                .expect("a second claim is refused")
                .kind(),
            io::ErrorKind::WouldBlock
        );
        // Only the explicit release re-arms the claim: dropping a claimed
        // half leaves the ring without a producer that can ever be re-armed.
        assert!(handle.release_feed(claimed));
        let claimed = handle
            .claim_feed()
            .expect("the released half is claimable again");
        // The endpoint is replaced at the same generation while the half is
        // still claimed: the returned feed belongs to the retired plan.
        *handle
            .slot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) =
            Some((1, MediaEndpoint::from(endpoint())));
        assert!(!handle.release_feed(claimed));
        // The replacement is untouched and claimable through its own handle.
        let current = hub.media_feed(node).expect("the replacement endpoint");
        let fresh = current
            .claim_feed()
            .expect("the replacement endpoint is unclaimed");
        assert_eq!(fresh.channels(), 1);
    }
}
