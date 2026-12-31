mod dynamics;
mod media;
mod recorder;
mod subscriptions;

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

#[cfg(test)]
use moiren_core::graph::NodeKind;
use moiren_core::graph::{NodeId, PortId};
use moiren_signal::{
    BlockInit, Bus, HostControl, LatestValue, PreparedPublisher, RtHost, Shape, Subscriber, Topic,
};

use super::{BackendError, EngineProject, NodeConfig};
use crate::{
    media::MediaFeed,
    meter::signal::{AudioWindow, ChannelLevel, SignalLevelMeter},
    processor::EffectiveSource,
    recorder::RecorderReader,
    spectrum::{SpectrumSettings, SpectrumWindow},
};

use dynamics::PointSignal;
pub(crate) use dynamics::ReductionKind;
pub use dynamics::{
    ManagedEffectiveSource, ManagedEffectiveSourceSubscription, ManagedPointSubscription,
    ManagedReductionSource, ManagedReductionSubscription,
};
pub use media::ManagedMediaFeed;
use media::MediaEndpoint;
pub use recorder::{ManagedRecorderReader, RecorderLease};
use recorder::{ReaderSlot, RecorderEndpoint};
pub use subscriptions::{
    ManagedLevelSubscription, ManagedLevelTopic, ManagedSignalSubscription,
    ManagedSpectrumSubscription, ManagedSpectrumTopic, SubscriptionError,
};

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
    pub(crate) fn new(
        config: moiren_signal::BusConfig,
    ) -> Result<Self, moiren_signal::RegisterError> {
        Ok(Self {
            // The bus visits directory slots, including empty ones, and needs
            // separate visits to snapshot Latest and deliver each recipient.
            // A fixed small budget makes sparse, large-capacity hosts stale.
            pump_topic_checks: config.max_topics.saturating_mul(4),
            directory: Mutex::new(Directory {
                bus: Bus::new(config)?,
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
    ) -> Result<ManagedSpectrumSubscription, SubscriptionError> {
        let mut guard = self
            .directory
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let directory = &mut *guard;
        let (owner_generation, subscriber) = subscribe_active(
            &mut directory.bus,
            directory.generation,
            directory.active_spectra.get(&node),
            "spectrum signal",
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

    pub(crate) fn recorder_reader(
        &self,
        node: NodeId,
    ) -> Result<ManagedRecorderReader, SubscriptionError> {
        let directory = self
            .directory
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (owner_generation, slot) = reader_handle(
            &directory.recorders,
            node,
            "recorder reader",
            "recorder reader",
        )?;
        Ok(ManagedRecorderReader {
            owner_generation,
            slot,
        })
    }
    pub(crate) fn media_feed(&self, node: NodeId) -> Result<ManagedMediaFeed, SubscriptionError> {
        let directory = self
            .directory
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (owner_generation, slot) =
            reader_handle(&directory.media, node, "media feed", "media feed")?;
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
    pub(crate) fn subscribe_level(
        &self,
        node: NodeId,
    ) -> Result<ManagedLevelSubscription, SubscriptionError> {
        let mut guard = self.directory.lock().unwrap_or_else(|p| p.into_inner());
        let directory = &mut *guard;
        let (owner_generation, subscriber) = subscribe_active(
            &mut directory.bus,
            directory.generation,
            directory.active_levels.get(&node),
            "node level signal",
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
    ) -> Result<ManagedSignalSubscription, SubscriptionError> {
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
            "compressor signal",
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
    /// Prunes stale topics and reader slots. Returns `true` if any stale topic
    /// could not yet be unregistered (held by a live lease) so the caller
    /// retries on a subsequent tick; `false` means the directory is clean.
    pub(crate) fn prune(&self, project: Option<&EngineProject>) -> bool {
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
        let mut pending = false;
        pending |= unregister_stale(bus, reductions, |(node, _), topic| {
            active_reductions.get(node).map(|source| &source.topic) != Some(topic)
        });
        pending |= unregister_stale(bus, work_points, |(node, kind), _| {
            active_reductions
                .get(node)
                .is_none_or(|source| source.kind != *kind)
        });
        pending |= unregister_stale(bus, detector_levels, |node, _| {
            active_reductions
                .get(node)
                .is_none_or(|source| source.kind != ReductionKind::Ducker)
        });
        pending |= unregister_stale(bus, effective_sources, |(node, _), topic| {
            active_effective_sources
                .get(node)
                .map(|source| &source.topic)
                != Some(topic)
        });
        pending |= unregister_stale(bus, spectra, |(node, ..), topic| {
            active_spectra.get(node) != Some(topic)
        });
        pending |= unregister_stale(bus, levels, |(node, ..), topic| {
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
        pending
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
/// Returns `true` when at least one stale entry stayed registered.
fn unregister_stale<K: Ord + Copy, T: Shape>(
    bus: &mut Bus,
    cache: &mut BTreeMap<K, Topic<T>>,
    stale: impl Fn(&K, &Topic<T>) -> bool,
) -> bool {
    let removed: Vec<_> = cache
        .iter()
        .filter(|(key, topic)| stale(key, topic))
        .map(|(&key, topic)| (key, topic.clone()))
        .collect();
    let mut pending = false;
    for (key, topic) in removed {
        if bus.unregister(&topic).is_ok() {
            cache.remove(&key);
        } else {
            pending = true;
        }
    }
    pending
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
    unprepared: &'static str,
) -> Result<(u64, Subscriber<T>), SubscriptionError> {
    let topic = topic.ok_or(SubscriptionError::NotPrepared { topic: unprepared })?;
    Ok((
        generation,
        bus.subscribe(topic, Default::default())
            .map_err(SubscriptionError::Bus)?,
    ))
}

/// Shared half of the meter/recorder reader twins: resolve a node's reader
/// slot and the owner generation stamped inside it. A missing slot means the
/// observer was never prepared; an empty one means it is not active.
fn reader_handle<T>(
    slots: &BTreeMap<NodeId, ReaderSlot<T>>,
    node: NodeId,
    unprepared: &'static str,
    inactive: &'static str,
) -> Result<(u64, ReaderSlot<T>), SubscriptionError> {
    let slot = slots
        .get(&node)
        .cloned()
        .ok_or(SubscriptionError::NotPrepared { topic: unprepared })?;
    let owner_generation = slot
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .as_ref()
        .map(|(generation, _)| *generation)
        .ok_or(SubscriptionError::NotActive { topic: inactive })?;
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
    use std::{io, sync::atomic::Ordering};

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
