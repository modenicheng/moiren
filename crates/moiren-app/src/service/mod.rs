//! Application intent and bounded workers; the service owns the active control
//! endpoint and native session driver, while the UI receives owned snapshots.

mod backend;
mod core;
mod exports;
mod fault_causes;
mod graph;
mod jobs;
#[cfg(test)]
mod jobs_tests;
mod latency;
mod mailbox;
mod managed;
mod model;
mod plugin_cache;
mod plugins;
mod publish;
mod recording;
#[cfg(test)]
mod settings_tests;
mod signals;
mod startup;
#[cfg(any(test, feature = "gpui-test"))]
#[path = "managed/test_backend.rs"]
pub(crate) mod test_backend;
#[cfg(windows)]
mod vad_sessions;
#[cfg(windows)]
mod windows;
pub use crate::plugin_host::PluginLiveStatus;
pub use backend::*;
pub use exports::*;
use graph::primary_node_of;
pub use graph::{
    BuiltinParameter, BuiltinState, CompressorParameter, CompressorState, EqBandEdit, GraphEdit,
    GraphFault, GraphNodeState, GraphPreparation, GraphSnapshot, GraphSubject, MixerModeLabel,
    MixerState, NODE_TINT_COUNT, ServiceGraph, channel_weights, clock_master, default_label,
    validate_node_state,
};
pub use latency::AudioLatencyProfile;
use managed::LevelRegistry;
pub use managed::{LevelLease, LevelSource, ManagedDriver};
pub use moiren_engine::audio_config::*;
pub use plugins::{
    PluginAssignment, PluginAvailability, PluginEntry, PluginLibrary, PluginProbeFailure,
    PluginProbeFailureKind, PluginQuarantine, PluginScanScope, PluginUnsupported, empty_library,
    run_forced_plugin_scan, run_sandbox_scan,
};
pub(crate) use publish::snapshot;
use publish::{small_snapshot_inputs_match, snapshot_revision};
pub use recording::{
    DateTimeParts, RecordingCard, RecordingFormat, RecordingPhase, RecordingService,
    RecordingSnapshot,
};
pub use signals::{SignalTopics, SpectrumTopic, SubscriptionDeliveryError, SubscriptionTicket};
#[cfg(windows)]
pub use windows::WindowsBackend;

#[derive(Debug, thiserror::Error)]
pub enum ServiceStartError {
    #[error(transparent)]
    Persistence(#[from] crate::project::PersistenceError),
    #[error("invalid startup intent: {0}")]
    InvalidStartup(String),
    #[error("service or worker spawn failed: {0}")]
    WorkerSpawn(std::io::Error),
    #[error("native application service is only supported on Windows")]
    UnsupportedPlatform,
}
pub fn start_service() -> Result<ServiceRuntime, ServiceStartError> {
    start_desktop_service().map(|(runtime, _)| runtime)
}

pub(crate) fn start_desktop_service()
-> Result<(ServiceRuntime, crate::project::DesktopPreferences), ServiceStartError> {
    #[cfg(windows)]
    {
        let (context, startup) =
            crate::project::DesktopPreferences::load(crate::project::preferences_path());
        let runtime = spawn_desktop_runtime(
            ManagedDriver::windows(),
            context,
            startup.recovery.as_deref(),
        )
        .map_err(ServiceStartError::WorkerSpawn)?;
        Ok((runtime, startup))
    }
    #[cfg(not(windows))]
    {
        Err(ServiceStartError::UnsupportedPlatform)
    }
}

#[cfg(any(windows, test))]
fn spawn_desktop_runtime(
    driver: ManagedDriver,
    mut context: ServiceContext,
    recovery: Option<&str>,
) -> io::Result<ServiceRuntime> {
    let mut driver = if let Some(problem) = recovery {
        log::warn!(target: "moiren::app", "startup recovery: {problem}");
        // Keep the workspace usable without admitting any audio owner
        // until the user has seen the failure and starts explicitly.
        driver
    } else if context.loaded_project.is_some() {
        driver.with_automatic_resume()
    } else {
        driver.with_automatic_startup()
    };
    driver.queue_startup_plugin_scan(&mut context);
    ServiceRuntime::spawn_with_context(driver, context)
}

pub use core::*;
pub use jobs::*;
pub use mailbox::*;
pub use model::*;

use std::{
    collections::VecDeque,
    io,
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
pub const MAX_PENDING_JOBS: usize = 16;
/// Fixed management budgets. A4 drains its completion/control/retire channels
/// through these limits; the UI never polls or owns backend objects.
#[derive(Clone, Copy, Debug)]
pub struct RoundBudget {
    pub completions: usize,
    pub applied: usize,
    pub retire: usize,
}
impl Default for RoundBudget {
    fn default() -> Self {
        Self {
            completions: 8,
            applied: 32,
            retire: 8,
        }
    }
}
pub struct ServiceContext {
    #[cfg(windows)]
    vad_sessions: Option<vad_sessions::SessionSnapshot>,
    vad_application_moves: Arc<VadApplicationMoves>,
    #[cfg(windows)]
    vad_route_control: vad_sessions::RouteControl,
    pub exports: ExportService,
    pub loaded_project: Option<Arc<crate::project::ProjectDocument>>,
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
    pub catalog: Arc<DeviceCatalog>,
    pub catalog_error: Option<String>,
    /// Content token for the snapshot publisher: bumped whenever the catalog
    /// Arc is swapped for different content (see [`Self::replace_catalog`]).
    catalog_epoch: u64,
    /// The validated startup cache or the latest committed scan.
    pub plugins: Arc<PluginLibrary>,
    plugins_epoch: u64,
    pub(crate) plugin_scan_config: Arc<PluginScanConfig>,
    pub(crate) plugin_scan: PluginScanSnapshot,
    pub(crate) plugin_live:
        std::collections::BTreeMap<moiren_core::graph::NodeId, PluginLiveStatus>,
    plugin_cache_path: Option<std::path::PathBuf>,
    pub control: ControlSummary,
    signals: signals::SignalService,
    /// The level subscription registry (decision D-4 route B): holds the
    /// engine's level subscriptions directly against the leases the UI
    /// holds, replacing the relay's copy machinery.
    levels: LevelRegistry,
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
    pending: VecDeque<(JobPriority, Job, DeferredPermit)>,
    slots: Arc<AtomicUsize>,
    /// Test observability for the snapshot publisher: counts every
    /// `snapshot(&c)` build so tests can assert the loop skips rebuilds
    /// while no input changes.
    #[cfg(test)]
    snapshot_builds: std::sync::atomic::AtomicU64,
}
impl ServiceContext {
    fn record_vad_move_failure(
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

    fn record_vad_move(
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

    pub(crate) fn restore_plugin_scan(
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
        document: crate::project::ProjectDocument,
    ) -> Result<(), String> {
        document.validate().map_err(|error| error.to_string())?;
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
        if let Some(graph) = &document.graph {
            let restored = document
                .restore_graph()
                .map_err(|error| error.to_string())?;
            debug_assert_eq!(restored.graph.nodes().len(), graph.nodes.len());
            self.graph
                .replace_with_exports(restored.graph, restored.nodes, restored.exports)?;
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
    pub(crate) fn set_audio_settings(&mut self, settings: AudioSettings) -> bool {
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
    /// [`Self::replace_catalog`].
    pub fn replace_plugins(&mut self, library: PluginLibrary) {
        if *self.plugins != library {
            self.plugins = Arc::new(library);
            self.plugins_epoch = self.plugins_epoch.wrapping_add(1);
        }
    }

    /// Stale-observation guard shared by every snapshot projection: a value is
    /// published only while the Running phase is owned by its own generation.
    /// The UI's display-level fallback mirrors this shape without the owner
    /// identity, which is not published.
    fn fresh(&self, generation: SessionGeneration) -> bool {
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
    #[cfg(test)]
    pub fn pending_jobs(&self) -> usize {
        self.pending.len()
    }
    fn dispatch(&mut self, pool: &mut JobPool) {
        let count = self.pending.len();
        for _ in 0..count {
            let (priority, job, permit) = self.pending.pop_front().expect("bounded count");
            if let Err((_, job)) = pool.try_submit_owned(priority, job) {
                self.pending.push_back((priority, job, permit));
            }
        }
    }
}
/// Backend hooks belong to A4. Implementations reserve completion credits before
/// preparing, dispose failed handoffs on the worker, and report drained only
/// after every completion and owned resource has moved to cleanup/reaping.
pub trait ServiceDriver: Send + 'static {
    fn on_service_thread(&mut self, _thread: &thread::Thread) {}
    fn request(&mut self, context: &mut ServiceContext, pool: &mut JobPool, request: AppRequest);
    fn poll(&mut self, _context: &mut ServiceContext, _pool: &mut JobPool, _budget: RoundBudget) {}
    fn begin_exit(&mut self, _context: &mut ServiceContext, _pool: &mut JobPool) {}
    /// True only when no owned completion, preparation or session remains.
    fn is_drained(&self) -> bool;
}
pub(crate) struct CoreDriver;
impl ServiceDriver for CoreDriver {
    fn is_drained(&self) -> bool {
        true
    }
    fn request(&mut self, c: &mut ServiceContext, _: &mut JobPool, r: AppRequest) {
        match r {
            AppRequest::LoadProject(document) => {
                if let Err(error) = c.load_project(document) {
                    c.graph.record_error(error);
                }
            }
            AppRequest::SetExportAuthorizations(values) => {
                if let Err(error) = c.exports.set_authorizations(&values) {
                    c.graph.record_error(error);
                }
            }
            AppRequest::Start(s) => {
                let _ = c.core.start(s);
            }
            AppRequest::SetGainPan { gain, pan } => c.control.pending_gain_pan = Some((gain, pan)),
            // The core driver owns no workers; only the managed driver runs
            // sandboxed scans.
            AppRequest::SetPluginScanConfig(config) => {
                if config.valid() {
                    c.set_plugin_scan_config(config);
                } else {
                    c.plugin_scan.result = Some(PluginScanSummary::Error {
                        cause: fault_causes::PLUGIN_SCAN_INVALID_CONFIG,
                    });
                }
            }
            AppRequest::ScanPlugins { .. }
            | AppRequest::ImportPluginPaths { .. }
            | AppRequest::RetryPluginModule { .. } => {
                c.plugin_scan.result = Some(PluginScanSummary::Error {
                    cause: fault_causes::PLUGIN_SCAN_UNAVAILABLE,
                });
            }
            AppRequest::CancelPluginScan => {}
            AppRequest::SetAudioConfiguration { settings, profile } => {
                if c.set_audio_settings(settings) {
                    c.latency_profile = profile;
                }
            }
            AppRequest::SetLatencyProfile(profile) => c.latency_profile = profile,
            AppRequest::SetAudioSettings(settings) => {
                c.set_audio_settings(settings);
            }
            AppRequest::EditGraph(edit) => {
                let _ = c.graph.edit(edit);
            }
            AppRequest::CreateVirtualDevice(intent) => {
                let mut exports = c.graph.snapshot_ref().exports.clone();
                exports.push(intent);
                let _ = c.graph.edit(GraphEdit::SetExports(exports));
            }
            AppRequest::MoveVadApplication(request) => {
                c.record_vad_move_failure(request, VadApplicationMoveFailure::Unavailable);
            }
            AppRequest::RetryVirtualDevice(_)
            | AppRequest::SetVadApplicationVolume(_)
            | AppRequest::SetVadApplicationMonitoring(_)
            | AppRequest::ResetVadApplicationClip { .. } => {}
            AppRequest::UndoGraph => {
                c.graph.undo();
            }
            AppRequest::RedoGraph => {
                c.graph.redo();
            }
            AppRequest::ReplaceGraph { graph, nodes } => {
                if let Err(error) = c.graph.replace(graph, nodes) {
                    c.graph.record_error(error);
                }
            }
            AppRequest::ApplyGraph => {
                c.graph
                    .record_error("No native audio backend is configured");
            }
            AppRequest::SetRecordingPreviewDirectory(_)
            | AppRequest::OpenPluginEditor(_)
            | AppRequest::ClosePluginEditor(_)
            | AppRequest::CloseAllPluginEditors
            | AppRequest::FlushPluginStates => {}
            AppRequest::StartRecording { .. }
            | AppRequest::PauseRecording { .. }
            | AppRequest::ResumeRecording { .. }
            | AppRequest::StopRecording { .. } => {
                c.graph
                    .record_error("No native audio backend is configured");
            }
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceJoinError {
    ThreadPanicked,
}
pub struct ServiceRuntime {
    handle: AppHandle,
    thread: JoinHandle<()>,
}
/// Cheap `app-service` loop probes for the status bar's per-thread panel:
/// one wake counter (one fetch_add per round, relaxed) and the last round's
/// work duration (dispatch through snapshot publish, park time excluded).
/// Plain statics on purpose: the UI's 1 Hz sampler reads them directly while
/// the panel is open, so they never ride `AppSnapshot` and add nothing to
/// the snapshot tax (#177).
static SERVICE_WAKES: AtomicU64 = AtomicU64::new(0);
static SERVICE_ROUND_US: AtomicU64 = AtomicU64::new(0);

/// Service-loop wake count since process start.
pub(crate) fn service_wakes() -> u64 {
    SERVICE_WAKES.load(Ordering::Relaxed)
}

/// The last completed round's work duration in microseconds.
pub(crate) fn service_round_us() -> u64 {
    SERVICE_ROUND_US.load(Ordering::Relaxed)
}

impl ServiceRuntime {
    pub fn spawn() -> io::Result<Self> {
        Self::spawn_with_driver(CoreDriver)
    }
    pub fn spawn_with_driver(driver: impl ServiceDriver) -> io::Result<Self> {
        Self::spawn_with_settings(
            driver,
            AudioSettings::default(),
            AudioLatencyProfile::default(),
        )
    }
    fn spawn_with_settings(
        driver: impl ServiceDriver,
        audio_settings: AudioSettings,
        latency_profile: AudioLatencyProfile,
    ) -> io::Result<Self> {
        Self::spawn_with_context(
            driver,
            ServiceContext {
                audio_settings,
                latency_profile,
                ..Default::default()
            },
        )
    }

    pub fn spawn_with_startup(
        driver: impl ServiceDriver,
        startup: crate::project::StartupDocuments,
    ) -> io::Result<Self> {
        let context = startup
            .into_context()
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        Self::spawn_with_context(driver, context)
    }

    pub(crate) fn spawn_with_context(
        mut driver: impl ServiceDriver,
        mut c: ServiceContext,
    ) -> io::Result<Self> {
        c.audio_settings
            .validate()
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        let mut pool = JobPool::new()?;
        let (hand_tx, hand_rx) = mpsc::sync_channel(1);
        let thread_guard = moiren_engine::threads::register_thread(
            "app-service",
            moiren_engine::threads::ThreadClass::Control,
        );
        let thread = thread::Builder::new()
            .name("app-service".into())
            .spawn(move || {
                thread_guard.enter();
                driver.on_service_thread(&thread::current());
                let (handle, mailbox) =
                    ServiceMailbox::with_snapshot(thread::current(), snapshot(&c));
                // Snapshot publishing is token-gated: `snapshot(&c)` deep-copies
                // the graph and rebuilds the export projections, so it runs only
                // when a content token moved, a directly compared input changed,
                // or a request was consumed (its receipt id is published). The
                // mailbox's own equality dedup stays as the backstop for token
                // bumps whose content turns out equivalent.
                let mut published_revision = snapshot_revision(&c);
                if hand_tx.send(handle).is_err() {
                    return;
                }
                let mut exiting = false;
                loop {
                    // Panel probe: one relaxed add per wake, and the round's
                    // work duration measured to the publish decision below.
                    // Control thread only; park time stays out of the figure.
                    SERVICE_WAKES.fetch_add(1, Ordering::Relaxed);
                    let round_began = Instant::now();
                    let mut handled = 0;
                    if !exiting {
                        for _ in 0..16 {
                            if mailbox.exit_requested() {
                                break;
                            }
                            let Some(request) = mailbox.try_dispatch(&mut c.signals) else {
                                break;
                            };
                            if let Some(request) = request {
                                driver.request(&mut c, &mut pool, request);
                            }
                            handled += 1;
                        }
                    }
                    // A request hook may have yielded while UI exit was set.
                    // Revoke activation before the next backend poll, including
                    // when the draining loop already observed the exit flag.
                    if mailbox.exit_requested() && !exiting {
                        exiting = true;
                        c.core.begin_exit();
                        driver.begin_exit(&mut c, &mut pool);
                    }
                    driver.poll(&mut c, &mut pool, RoundBudget::default());
                    c.dispatch(&mut pool);
                    pool.reap_finished();
                    if exiting
                        && driver.is_drained()
                        && pool.is_idle()
                        && c.pending.is_empty()
                        && c.core.finish_exit()
                    {
                        pool.shutdown();
                    }
                    c.signals.pump_if_due(std::time::Instant::now());
                    let revision = snapshot_revision(&c);
                    if handled > 0
                        || revision != published_revision
                        || !small_snapshot_inputs_match(&c, &mailbox.last_published())
                    {
                        mailbox.publish(snapshot(&c));
                        published_revision = revision;
                    }
                    SERVICE_ROUND_US.store(
                        u64::try_from(round_began.elapsed().as_micros()).unwrap_or(u64::MAX),
                        Ordering::Relaxed,
                    );
                    if c.core.phase() == SessionPhase::Exited {
                        break;
                    }
                    if handled == 16 {
                        continue;
                    }
                    let signal_wait = c.signals.wait_duration(std::time::Instant::now());
                    if !driver.is_drained()
                        || c.core.owner_generation().is_some()
                        || !pool.is_idle()
                        || !c.pending.is_empty()
                        || exiting
                        || signal_wait.is_some()
                    {
                        thread::park_timeout(
                            signal_wait
                                .unwrap_or(Duration::from_millis(10))
                                .min(Duration::from_millis(10)),
                        );
                    } else {
                        thread::park();
                    }
                }
            })?;
        let handle = hand_rx
            .recv()
            .map_err(|_| io::Error::other("service failed to initialize"))?;
        Ok(Self { handle, thread })
    }
    pub fn handle(&self) -> AppHandle {
        self.handle.clone()
    }
    /// Call after an Exited snapshot; this is the only UI-side service join.
    pub fn join(self) -> Result<(), ServiceJoinError> {
        self.thread
            .join()
            .map_err(|_| ServiceJoinError::ThreadPanicked)
    }
}
