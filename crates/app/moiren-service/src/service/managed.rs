//! Desktop adapter for the engine's lifecycle owner. The service only projects
//! receipts and snapshots; compilation, swaps and native ownership stay in host.
use super::*;
use moiren_core::{graph::NodeId, protocol::ParamValue};
use moiren_engine::host::{
    self, EditOutcome, EditReceipt, EngineBackend, EngineControl, EngineHost, EngineObserver,
    ExecutionState, HostConfig, ParameterOutcome, ParameterReceipt, ParameterTarget,
    ParameterTiming, StripParameter, UpdateState,
};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize},
    },
    time::{Duration, Instant},
};
mod analysis;
mod driver;
mod imports;
mod lifecycle;
mod meters;
mod parameters;
mod playback;
mod recordings;
#[cfg(any(test, feature = "test-support"))]
pub mod rig;
#[cfg(test)]
mod tests;

pub(crate) use self::meters::LevelRegistry;
pub use self::meters::{LevelLease, LevelSource};

type Factory<S> = dyn Fn(AudioLatencyProfile, &AudioSettings) -> Result<Box<dyn EngineBackend<S>>, host::BackendError>
    + Send
    + Sync;
/// Only the lifecycle owner is sample-typed; control and observations are shared
/// across precisions. Dropping either variant still happens on the cleanup worker.
enum AudioHost {
    F32(EngineHost<f32>),
    F64(EngineHost<f64>),
}
impl AudioHost {
    fn control(&self) -> EngineControl {
        match self {
            Self::F32(host) => host.control(),
            Self::F64(host) => host.control(),
        }
    }
    fn observer(&self) -> EngineObserver {
        match self {
            Self::F32(host) => host.observer(),
            Self::F64(host) => host.observer(),
        }
    }
}
struct Owner {
    host: AudioHost,
    control: EngineControl,
    observer: EngineObserver,
    generation: SessionGeneration,
    document: u64,
    profile: AudioLatencyProfile,
    audio_settings: AudioSettings,
    exports: Vec<ExportIntent>,
    requested_exports: Vec<ExportIntent>,
    active_revision: (u64, u64),
    /// The Apply whose matching ACKs established `active_revision`.
    active_apply_id: u64,
    /// App revision of the latest admitted Apply in this document. Host edits
    /// can finish out of order when a same-structure edit overtakes preparation.
    latest_apply_revision: u64,
    /// Distinguishes repeated Apply calls for the same candidate revision.
    latest_apply_id: u64,
    /// Plugin instance revisions active (or last activated) on this owner.
    /// Dirty GUI checkpoints must match this map and the candidate map so
    /// stale plugin A bytes cannot overwrite a newly bound plugin B.
    plugin_revisions: BTreeMap<NodeId, u64>,
    cleanup: DeferredPermit,
    completion: CompletionPermit<Completion>,
    started: Option<Instant>,
}
struct PendingEdit {
    apply_id: u64,
    revision: u64,
    plugin_revisions: BTreeMap<NodeId, u64>,
    receipt: EditReceipt,
    values: Vec<(ParameterTarget, ParamValue)>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ApplyConfirmation {
    id: u64,
    revision: u64,
    host_revision: u64,
}
struct PendingParameter {
    target: ParameterTarget,
    receipt: ParameterReceipt,
    /// Only this Apply's own target/value request can satisfy its barrier.
    confirmation: Option<ApplyConfirmation>,
}
enum Completion {
    Reaped(SessionGeneration),
    Catalog(Result<DeviceCatalog, BackendError>),
    PluginScan {
        token: PluginScanToken,
        result: Result<Option<plugins::PluginScanOutcome>, BackendError>,
    },
    PluginImport {
        token: PluginScanToken,
        result: Result<PluginScanConfig, BackendError>,
    },
    MediaImport {
        token: u64,
        node: NodeId,
        playlist: usize,
        outcome: ScanOutcome<Track>,
    },
    MediaAnalysis {
        outcome: AnalysisOutcome,
    },
    Exports(Result<super::exports::runtime::Batch, String>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PluginScanToken {
    id: PluginScanId,
    config_generation: u64,
}

#[derive(Clone)]
enum PluginScanWork {
    Scan(plugins::PluginScanMode),
    Import {
        kind: PluginImportKind,
        paths: Vec<PathBuf>,
    },
}

struct QueuedPluginScan {
    token: PluginScanToken,
    work: PluginScanWork,
}

struct ActivePluginScan {
    token: PluginScanToken,
    cancelled: Arc<AtomicBool>,
    progress: Arc<Mutex<Option<PluginScanProgress>>>,
    last_progress: Option<Instant>,
    error_cause: &'static str,
}

#[cfg(test)]
type TestPluginScan = dyn Fn(
        plugins::PluginScanRequest,
        &AtomicBool,
        &mut dyn FnMut(PluginScanProgress),
    ) -> Result<Option<plugins::PluginScanOutcome>, BackendError>
    + Send
    + Sync;

#[derive(Default)]
struct PluginScanState {
    #[cfg(test)]
    scan: Option<Arc<TestPluginScan>>,
    next_id: u64,
    config_generation: u64,
    queued: Option<QueuedPluginScan>,
    active: Option<ActivePluginScan>,
    cache_to_save: Option<Arc<plugin_cache::ScanCache>>,
}

/// Media import bookkeeping: at most one in-flight scan at a time; requests
/// that arrive while the single-slot scan lane is busy queue in arrival
/// order, and a completion whose token no longer matches the active entry
/// is dropped without touching context or graph (`imports`).
#[derive(Default)]
struct MediaImportState {
    next_token: u64,
    active: Option<ActiveMediaImport>,
    /// Requests waiting for the scan lane, oldest first. Plain data only —
    /// no job, permit, or completion credit is held, so draining and exit
    /// never wait on these.
    pending: VecDeque<(NodeId, Vec<PathBuf>)>,
}

struct ActiveMediaImport {
    token: u64,
    node: NodeId,
    playlist: usize,
    /// `(scanned, found)` progress written by the scan worker and read once
    /// per service tick (`imports::poll_media_imports`).
    progress: Arc<(AtomicUsize, AtomicUsize)>,
}
/// Delay before a structure edit automatically applies; consecutive edits
/// within the window coalesce into one rebuild.
const AUTO_APPLY_DELAY: Duration = Duration::from_millis(200);

pub struct ManagedDriver {
    #[cfg(windows)]
    pub(super) vad_session_worker: Option<moiren_windows_audio::session_mixer::SessionMixer>,
    exports_runtime: super::exports::runtime::Runtime,
    factory: Arc<Factory<f32>>,
    f64_factory: Option<Arc<Factory<f64>>>,
    catalog_backend: Option<Arc<dyn CatalogBackend>>,
    plugin_ui_host: Option<Arc<crate::plugin_host::PluginUiHost>>,
    host_config: HostConfig,
    owner: Option<Owner>,
    /// Live recording sessions, one per recorder node at most; each reserves
    /// its cleanup slot upfront (see `recordings::OwnedRecording`).
    recording_sessions: BTreeMap<NodeId, recordings::OwnedRecording>,
    /// Live media playback sessions, one per media playlist node at most;
    /// each reserves its cleanup slot upfront (see `playback::OwnedPlayback`).
    playback_sessions: BTreeMap<NodeId, playback::OwnedPlayback>,
    /// Round-robin cursor of the per-tick missing-file probe
    /// (`playback::MissingProbe`).
    playback_probe: playback::MissingProbe,
    completions: Option<CompletionQueue<Completion>>,
    edits: Vec<PendingEdit>,
    parameters: Vec<PendingParameter>,
    unsent: Vec<(ParameterTarget, ParamValue)>,
    confirm_parameters: Option<ApplyConfirmation>,
    confirmation_values: VecDeque<(ParameterTarget, ParamValue)>,
    document: u64,
    cleaning: usize,
    catalog: CatalogRefresher,
    plugin_scan: PluginScanState,
    media_imports: MediaImportState,
    /// The one in-flight console-analysis job's track path; `None` when the
    /// single-slot analysis lane is free. Never queued: the poll re-decides
    /// every tick which console track is worth analyzing, so a queue could
    /// only hold stale work (`analysis`).
    media_analysis: Option<PathBuf>,
    automatic_startup: bool,
    /// Startup with a restored project: once the first catalog arrives the
    /// restored graph starts as saved. IO nodes whose devices are absent
    /// stay in the graph and run as silent null streams until the device
    /// returns (the driver's resume path).
    automatic_resume: bool,
    exiting: bool,
    apply: bool,
    retry_failed_streams: bool,
    apply_configuration: Option<(AudioSettings, AudioLatencyProfile)>,
    /// Last submitted effective strip values (dim-folded gain, solo-audible
    /// mute) per node; diffs against the candidate drive live submissions.
    strip_live: BTreeMap<NodeId, (f64, bool)>,
    /// Dirty GUI plugin checkpoints held while their node was still preparing;
    /// applied once the engine confirms the same plugin revision.
    pending_plugin_checkpoints: BTreeMap<NodeId, Vec<u8>>,
    /// Trailing-edge debounce for the automatic apply of structure edits.
    /// Always armed on a structural change: the session is always-on, so a
    /// graph without a running owner re-opens through the same path.
    auto_apply_deadline: Option<Instant>,
    /// The spectrum relay. Levels are not relayed since decision D-4
    /// route B: the level subscription registry lives on the
    /// [`ServiceContext`](super::ServiceContext) and the UI reads its
    /// leases directly.
    spectra: Option<meters::SpectrumBridge>,
    #[cfg(windows)]
    professional_observations: Option<
        Arc<
            std::sync::Mutex<
                Option<moiren_windows_audio::engine_backend::ProfessionalObservations>,
            >,
        >,
    >,
    /// Tick-batch gate for [`driver::poll_observations`]: raw stream counters
    /// advance with every audio block, so the displayed snapshot refreshes at
    /// 1 Hz instead of per service poll.
    #[cfg(windows)]
    observation_refresh: Option<((u64, ExecutionState), Instant)>,
}
impl ManagedDriver {
    pub fn new(
        factory: impl Fn(AudioLatencyProfile) -> Result<Box<dyn EngineBackend<f32>>, host::BackendError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            #[cfg(windows)]
            vad_session_worker: None,
            exports_runtime: Default::default(),
            factory: Arc::new(move |profile, _| factory(profile)),
            f64_factory: None,
            catalog_backend: None,
            plugin_ui_host: None,
            host_config: HostConfig {
                max_nodes: 4096,
                max_edges: 16384,
                max_parameters: 65536,
                signal_bindings: 8192,
                signals: moiren_signal::BusConfig {
                    max_topics: 8192,
                    ..Default::default()
                },
                ..Default::default()
            },
            owner: None,
            recording_sessions: BTreeMap::new(),
            playback_sessions: BTreeMap::new(),
            playback_probe: playback::MissingProbe::default(),
            completions: None,
            edits: Vec::with_capacity(16),
            parameters: Vec::with_capacity(64),
            unsent: Vec::with_capacity(64),
            strip_live: BTreeMap::new(),
            pending_plugin_checkpoints: BTreeMap::new(),
            auto_apply_deadline: None,
            confirm_parameters: None,
            confirmation_values: VecDeque::new(),
            document: 0,
            cleaning: 0,
            catalog: CatalogRefresher::new(false),
            plugin_scan: PluginScanState::default(),
            media_imports: MediaImportState::default(),
            media_analysis: None,
            automatic_startup: false,
            automatic_resume: false,
            exiting: false,
            apply: false,
            retry_failed_streams: false,
            apply_configuration: None,
            spectra: None,
            #[cfg(windows)]
            professional_observations: None,
            #[cfg(windows)]
            observation_refresh: None,
        }
    }
    /// The original constructor remains an f32 factory for native observation
    /// and lifecycle tests; an f64 request requires an actual typed backend.
    pub fn with_f64_factory(
        mut self,
        factory: impl Fn(AudioLatencyProfile) -> Result<Box<dyn EngineBackend<f64>>, host::BackendError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.f64_factory = Some(Arc::new(move |profile, _| factory(profile)));
        self
    }
    pub fn with_catalog(mut self, backend: Arc<dyn CatalogBackend>) -> Self {
        self.catalog_backend = Some(backend);
        self.catalog.request();
        self
    }
    pub fn with_automatic_startup(mut self) -> Self {
        self.automatic_startup = true;
        self
    }
    /// Startup with a restored project resumes it instead of binding the
    /// catalog defaults, which would overwrite the restored devices.
    pub fn with_automatic_resume(mut self) -> Self {
        self.automatic_resume = true;
        self
    }
    pub fn with_plugin_ui_host(mut self, host: Arc<crate::plugin_host::PluginUiHost>) -> Self {
        self.host_config.plugin_host = Some(Arc::clone(&host) as _);
        self.plugin_ui_host = Some(host);
        self
    }
    #[cfg(windows)]
    pub fn windows() -> Self {
        Self::windows_with_playback(true)
    }

    #[cfg(windows)]
    pub(super) fn windows_with_playback(usbip: bool) -> Self {
        use crate::service::exports::runtime::{UsbipAdapter, WindowsAdapter};
        use moiren_windows_audio::{
            usbip_playback::PlaybackProvider, virtual_owner::VirtualBoundaryProvider,
        };
        let professional_observations = Arc::new(std::sync::Mutex::new(None));
        let professional_publisher = professional_observations.clone();
        let f64_publisher = professional_observations.clone();
        let native = if usbip {
            None
        } else {
            moiren_windows_audio::vad::WindowsVadProvider::discover().ok()
        };
        let playback = usbip.then(|| Arc::new(PlaybackProvider::default()));
        let virtual_provider: Option<Arc<dyn VirtualBoundaryProvider>> = match &playback {
            Some(provider) => Some(provider.clone()),
            None => native.as_ref().map(|provider| provider.clone() as _),
        };
        let provider_for_factory = virtual_provider.clone();
        let provider_for_f64 = virtual_provider.clone();
        let mut driver = Self::new(|_| unreachable!("Windows factory replaced before use"))
            .with_catalog(Arc::new(WindowsBackend::default()));
        driver.factory = Arc::new(move |_, _| {
            let backend = moiren_windows_audio::engine_backend::ProfessionalBackend::<f32>::new()?;
            let backend = if let Some(provider) = provider_for_factory.as_ref() {
                backend.with_virtual_provider(provider.clone())
            } else {
                backend
            };
            *professional_publisher
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = Some(backend.observations());
            Ok(Box::new(backend))
        });
        driver.f64_factory = Some(Arc::new(move |_, _| {
            let backend = moiren_windows_audio::engine_backend::ProfessionalBackend::<f64>::new()?;
            let backend = if let Some(provider) = provider_for_f64.as_ref() {
                backend.with_virtual_provider(provider.clone())
            } else {
                backend
            };
            *f64_publisher.lock().unwrap_or_else(|p| p.into_inner()) = Some(backend.observations());
            Ok(Box::new(backend))
        }));
        driver.professional_observations = Some(professional_observations);
        driver.vad_session_worker = moiren_windows_audio::session_mixer::SessionMixer::start()
            .map_err(|error| log::warn!("Could not start VAD audio session worker: {error}"))
            .ok();
        driver.exports_runtime.adapter = match playback {
            Some(provider) => Some(Arc::new(UsbipAdapter(provider))),
            None => native.map(|provider| Arc::new(WindowsAdapter(provider)) as _),
        };
        match crate::plugin_host::PluginUiHost::new() {
            Ok(ui_host) => {
                driver = driver.with_plugin_ui_host(ui_host);
            }
            Err(error) => {
                log::warn!("Could not start plugin UI host: {error}");
            }
        }
        driver
    }
    fn queue(&mut self) -> &CompletionQueue<Completion> {
        self.completions
            .get_or_insert_with(|| CompletionQueue::new(thread::current()))
    }
}

impl Drop for ManagedDriver {
    fn drop(&mut self) {
        if let Some(host) = self.plugin_ui_host.take() {
            host.shutdown();
        }
    }
}
