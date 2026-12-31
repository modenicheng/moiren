//! The service context: candidate routing truth, bounded job intake, and the
//! content tokens the snapshot publisher consults.
use super::*;
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

pub const MAX_PENDING_JOBS: usize = 16;
pub struct ServiceContext {
    #[cfg(windows)]
    pub(super) vad_sessions: Option<vad_sessions::SessionSnapshot>,
    pub(super) vad_application_moves: Arc<VadApplicationMoves>,
    #[cfg(windows)]
    pub(super) vad_route_control: vad_sessions::RouteControl,
    pub exports: ExportService,
    pub loaded_project: Option<Arc<moiren_project::ProjectDocument>>,
    #[cfg(windows)]
    pub professional_observations: Option<ProfessionalSessionObservations>,
    pub latency_profile: AudioLatencyProfile,
    pub active_latency_profile: Option<AudioLatencyProfile>,
    pub audio_settings: AudioSettings,
    pub active_audio_settings: Option<AudioSettings>,
    pub stream_open_failures: Arc<[moiren_engine::host::StreamOpenFailure]>,
    pub graph: ServiceGraph,
    pub core: ServiceCore,
    /// Runtime recording state per node; see [`recording`] for why it stays
    /// out of the editable graph domain.
    pub recordings: RecordingService,
    /// Playback line state machine of every media playlist node (see
    /// [`media::playback`]); the wiring feeds it and the snapshot assembler
    /// projects it.
    pub media_playback: PlaybackLines,
    /// Import scans currently in flight (at most one); mirrored into
    /// `AppSnapshot.media_imports` until the job completes.
    pub(crate) media_imports: Vec<MediaImport>,
    /// One-shot result of the last completed import; cleared by the next
    /// import or a project load.
    pub(crate) media_import_summary: Option<MediaImportSummary>,
    /// Bounded LRU cache of finished console analyses (peaks, artist, cover)
    /// per track path; the publisher attaches its hits to the media cards.
    pub(crate) media_analysis: AnalysisCache,
    pub catalog: Arc<DeviceCatalog>,
    pub catalog_error: Option<String>,
    /// Content token for the snapshot publisher: bumped whenever the catalog
    /// Arc is swapped for different content (see [`Self::replace_catalog`]).
    pub(super) catalog_epoch: u64,
    /// The validated startup cache or the latest committed scan.
    pub plugins: Arc<PluginLibrary>,
    pub(super) plugins_epoch: u64,
    pub(crate) plugin_scan_config: Arc<PluginScanConfig>,
    pub(crate) plugin_scan: PluginScanSnapshot,
    pub(crate) plugin_live:
        std::collections::BTreeMap<moiren_core::graph::NodeId, PluginLiveStatus>,
    pub(super) plugin_cache_path: Option<std::path::PathBuf>,
    pub control: ControlSummary,
    pub(super) signals: signals::SignalService,
    /// The level subscription registry (decision D-4 route B): holds the
    /// engine's level subscriptions directly against the leases the UI
    /// holds, replacing the relay's copy machinery.
    pub(super) levels: LevelRegistry,
    /// Whether the active session routes its levels into the tone topic
    /// instead of the physical monitor pair. The meter bridge resolves it
    /// from the running host graph and retires it with the owner.
    pub tone_session: bool,
    /// The live owner's engine execution state, refreshed every poll and
    /// cleared with the owner. Powers the waiting-for-resources projection:
    /// the session stays intended while devices are away.
    pub active_execution: Option<moiren_engine::host::ExecutionState>,
    /// Live native-open progress of the starting session (issue #105); the
    /// status bar renders the "Starting audio (2/3)" detail from it.
    pub starting_progress: Option<StartingProgress>,
    pub(super) pending: VecDeque<(JobPriority, Job, DeferredPermit)>,
    pub(super) slots: Arc<AtomicUsize>,
    /// Test observability for the snapshot publisher: counts every
    /// `snapshot(&c)` build so tests can assert the loop skips rebuilds
    /// while no input changes.
    #[cfg(test)]
    pub(super) snapshot_builds: std::sync::atomic::AtomicU64,
}
impl ServiceContext {
    pub(super) fn record_vad_move_failure(
        &mut self,
        request: VadApplicationMove,
        failure: VadApplicationMoveFailure,
    ) {
        self.record_vad_move(
            (request.source, request.row_key),
            VadApplicationMoveResult {
                target: request.target,
                status: VadApplicationMoveStatus::Failed(failure),
            },
        );
    }

    pub(super) fn record_vad_move(
        &mut self,
        key: (moiren_engine::node::VirtualEndpointId, String),
        result: VadApplicationMoveResult,
    ) {
        if self.vad_application_moves.get(&key) != Some(&result) {
            let moves = Arc::make_mut(&mut self.vad_application_moves);
            if moves.len() >= 64
                && !moves.contains_key(&key)
                && let Some(old) = moves.iter().find_map(|(key, value)| {
                    matches!(
                        value.status,
                        VadApplicationMoveStatus::Applied | VadApplicationMoveStatus::Failed(_)
                    )
                    .then(|| key.clone())
                })
            {
                moves.remove(&old);
            }
            moves.insert(key, result);
        }
    }
}

impl Default for ServiceContext {
    fn default() -> Self {
        let signals = signals::SignalService::new().expect("fixed application signal topics");
        let levels = LevelRegistry::new(&signals.topics);
        Self {
            #[cfg(windows)]
            vad_sessions: None,
            vad_application_moves: Arc::default(),
            #[cfg(windows)]
            vad_route_control: vad_sessions::RouteControl::default(),
            exports: ExportService::default(),
            loaded_project: None,
            #[cfg(windows)]
            professional_observations: None,
            latency_profile: AudioLatencyProfile::default(),
            active_latency_profile: None,
            audio_settings: AudioSettings::default(),
            active_audio_settings: None,
            stream_open_failures: Arc::default(),
            graph: ServiceGraph::default(),
            core: ServiceCore::default(),
            recordings: RecordingService::default(),
            media_playback: PlaybackLines::default(),
            media_imports: Vec::new(),
            media_import_summary: None,
            media_analysis: AnalysisCache::default(),
            catalog: Arc::new(DeviceCatalog::default()),
            catalog_error: None,
            catalog_epoch: 0,
            plugins: plugins::empty_library(),
            plugins_epoch: 0,
            plugin_scan_config: Arc::default(),
            plugin_scan: PluginScanSnapshot::default(),
            plugin_live: std::collections::BTreeMap::new(),
            plugin_cache_path: None,
            control: ControlSummary::default(),
            signals,
            levels,
            tone_session: false,
            active_execution: None,
            starting_progress: None,
            pending: VecDeque::with_capacity(MAX_PENDING_JOBS),
            slots: Arc::new(AtomicUsize::new(MAX_PENDING_JOBS)),
            #[cfg(test)]
            snapshot_builds: std::sync::atomic::AtomicU64::new(0),
        }
    }
}
/// One reserved service storage slot, released after successful worker admission
/// or cancellation. It holds no session and may safely be dropped anywhere.
pub struct DeferredPermit {
    slots: Arc<AtomicUsize>,
}
impl Drop for DeferredPermit {
    fn drop(&mut self) {
        self.slots.fetch_add(1, Ordering::Release);
    }
}
impl ServiceContext {
    #[cfg(feature = "test-support")]
    pub fn plugin_scan_mut(&mut self) -> &mut PluginScanSnapshot {
        &mut self.plugin_scan
    }
    pub(crate) fn with_settings(
        audio_settings: AudioSettings,
        latency_profile: AudioLatencyProfile,
    ) -> Self {
        Self {
            audio_settings,
            latency_profile,
            ..Self::default()
        }
    }

    pub fn restore_plugin_scan(
        &mut self,
        config: PluginScanConfig,
        preferences_path: Option<&std::path::Path>,
    ) {
        self.plugin_cache_path = preferences_path.map(plugin_cache::cache_path_at);
        let library = match &self.plugin_cache_path {
            Some(path) => plugins::restore_library(&config, path),
            None => self.plugins.with_scan_config(&config),
        };
        self.plugin_scan_config = Arc::new(config);
        self.replace_plugins(library);
    }

    #[cfg(any(windows, test))]
    pub(crate) fn restore_assigned_plugins(
        &mut self,
        config: PluginScanConfig,
        preferences_path: &std::path::Path,
    ) {
        self.plugin_cache_path = Some(plugin_cache::cache_path_at(preferences_path));
        let library = plugins::restore_assigned_library(
            &config,
            self.plugin_cache_path.as_deref(),
            self.graph.snapshot_ref().nodes.iter().filter_map(|node| {
                node.plugin
                    .as_ref()
                    .map(|assignment| assignment.id.as_str())
            }),
        );
        self.plugin_scan_config = Arc::new(config);
        self.replace_plugins(library);
    }

    pub(crate) fn set_plugin_scan_config(&mut self, config: PluginScanConfig) -> bool {
        if *self.plugin_scan_config == config {
            return false;
        }
        self.replace_plugins(self.plugins.with_scan_config(&config));
        self.plugin_scan_config = Arc::new(config);
        true
    }

    /// Decode and validate the entire candidate before publishing any part of
    /// it. Project imports never change the machine-local export authorization.
    pub fn load_project(
        &mut self,
        document: moiren_project::ProjectDocument,
    ) -> Result<(), String> {
        let restored_graph = if document.graph.is_some() {
            Some(
                document
                    .restore_graph()
                    .map_err(|error| error.to_string())?,
            )
        } else {
            document.validate().map_err(|error| error.to_string())?;
            None
        };
        let mut audio = self.audio_settings.clone();
        if let Some(processing) = document.processing {
            audio.processing = processing;
        } else if let Some(session) = &document.session {
            // Design 23 §4.3: old documents carry the block size on the
            // session because the deleted UI ledger used to ferry it into a
            // Start request. Explicit project processing stays authoritative
            // when both forms are present; a session without it migrates.
            audio.processing.block_frames = session.max_block_frames as u32;
        }
        audio.validate().map_err(|error| error.to_string())?;
        if let Some((restored, nodes, exports)) = restored_graph {
            // The document layer restores pure values; assembling them into
            // the runtime preparation (revisions, plugin library) stays on
            // the service side of the moiren-project boundary.
            if let Some(graph) = &document.graph {
                debug_assert_eq!(restored.nodes().len(), graph.nodes.len());
            }
            self.graph.replace_with_exports(restored, nodes, exports)?;
        } else if let Some(spec) = document.session_spec().map_err(|error| error.to_string())? {
            let mut candidate = ServiceGraph::default();
            candidate.configure_session(&spec)?;
            let candidate = candidate.snapshot();
            self.graph.replace(candidate.graph, candidate.nodes)?;
        }
        self.audio_settings = audio;
        self.loaded_project = Some(Arc::new(document));
        Ok(())
    }

    /// A complete draft replaces the requested configuration atomically. The
    /// running owner keeps its own snapshot until an explicit Apply or Start.
    pub fn set_audio_settings(&mut self, settings: AudioSettings) -> bool {
        if let Err(error) = settings.validate() {
            self.graph.record_error(error);
            return false;
        }
        self.audio_settings = settings;
        true
    }

    /// Swap in a refreshed device catalog. The snapshot catalog is never
    /// mutated in place, so the content token advances exactly when the
    /// content differs; a content-equal refresh keeps the old Arc and lets
    /// the publish dedup hold UI identity stable.
    pub(crate) fn replace_catalog(&mut self, catalog: DeviceCatalog) {
        if *self.catalog != catalog {
            self.catalog = Arc::new(catalog);
            self.catalog_epoch = self.catalog_epoch.wrapping_add(1);
        }
    }

    /// Swap in a new plugin library; same token discipline as
    /// [`Self::replace_catalog`]. This is the only entry production code
    /// may use to swap the library: assigning `plugins` directly would
    /// leave the graph domain's stamped copy stale, so tests that need a
    /// library must go through here too.
    pub fn replace_plugins(&mut self, library: PluginLibrary) {
        if *self.plugins != library {
            self.plugins = Arc::new(library);
            // Bind edits resolve descriptors against the same library the
            // preparation path will see.
            self.graph.set_plugin_library(self.plugins.clone());
            self.plugins_epoch = self.plugins_epoch.wrapping_add(1);
        }
    }

    /// Stale-observation guard shared by every snapshot projection: a value is
    /// published only while the Running phase is owned by its own generation.
    /// The UI's display-level fallback mirrors this shape without the owner
    /// identity, which is not published.
    pub(super) fn fresh(&self, generation: SessionGeneration) -> bool {
        self.core.phase() == SessionPhase::Running
            && self.core.owner_generation() == Some(generation)
            && self.core.generation() == generation
    }

    /// Test intake for the deferred-job budget: production paths reserve
    /// cleanup storage first (`try_reserve_cleanup`) and submit through the
    /// pool directly. Refusal preserves ownership; callers must retain an
    /// owned session job.
    #[cfg(test)]
    pub fn try_defer(
        &mut self,
        priority: JobPriority,
        job: Job,
    ) -> Result<(), (DispatchError, Job)> {
        let permit = match self.try_reserve_cleanup() {
            Ok(permit) => permit,
            Err(error) => return Err((error, job)),
        };
        self.pending.push_back((priority, job, permit));
        Ok(())
    }
    /// Reserve one service cleanup slot before submitting preparation. The
    /// reservation travels with the prepared result, so a later replacement or
    /// stop cannot require storage that was already consumed by unrelated jobs.
    pub fn try_reserve_cleanup(&self) -> Result<DeferredPermit, DispatchError> {
        self.slots
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
            .map_err(|_| DispatchError::Busy)?;
        Ok(DeferredPermit {
            slots: self.slots.clone(),
        })
    }
    pub fn defer_reserved_cleanup(
        &mut self,
        permit: DeferredPermit,
        job: Job,
    ) -> Result<(), (DispatchError, Job)> {
        if !Arc::ptr_eq(&permit.slots, &self.slots) {
            return Err((DispatchError::InvalidConfig, job));
        }
        self.pending.push_back((JobPriority::Cleanup, job, permit));
        Ok(())
    }
    /// Drain probe for the tests above; production observes idleness through
    /// `JobPool::is_idle` and the driver's `is_drained` instead.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pending_jobs(&self) -> usize {
        self.pending.len()
    }
    pub(super) fn dispatch(&mut self, pool: &mut JobPool) {
        let count = self.pending.len();
        for _ in 0..count {
            let (priority, job, permit) = self.pending.pop_front().expect("bounded count");
            if let Err((_, job)) = pool.try_submit_owned(priority, job) {
                self.pending.push_back((priority, job, permit));
            }
        }
    }
}
