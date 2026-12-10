use moiren_core::protocol::ControlReply;
use moiren_engine::node::VirtualEndpointId;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SessionGeneration(pub u64);
#[derive(Debug, Clone, PartialEq)]
pub enum InputSelection {
    Physical { endpoint_id: String },
    Tone { frequency_hz: f64 },
}
impl InputSelection {
    /// The source-domain half of [`SessionSpec::validate`]; graph candidates
    /// use it directly instead of constructing a throwaway spec.
    pub fn validate(&self) -> Result<(), DispatchError> {
        let source_valid = match self {
            InputSelection::Physical { endpoint_id } => endpoint_valid(endpoint_id),
            InputSelection::Tone { frequency_hz } => {
                frequency_hz.is_finite() && *frequency_hz > 0.0 && *frequency_hz < 24000.0
            }
        };
        source_valid
            .then_some(())
            .ok_or(DispatchError::InvalidConfig)
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct SessionSpec {
    pub source: InputSelection,
    pub output_endpoint_id: String,
    pub gain: f64,
    pub pan: f64,
    pub max_block_frames: usize,
}
impl SessionSpec {
    pub fn validate(&self) -> Result<(), DispatchError> {
        self.source.validate()?;
        if !endpoint_valid(&self.output_endpoint_id)
            || !valid_gain_pan(self.gain, self.pan)
            || !(1..=4096).contains(&self.max_block_frames)
        {
            return Err(DispatchError::InvalidConfig);
        }
        Ok(())
    }
}
/// Backend is part of the persisted endpoint identity, not a global preference.
/// A missing ASIO registration must still resolve as ASIO, never as WASAPI.
pub(crate) fn physical_device_backend(id: &str) -> super::AudioBackend {
    if id.starts_with("asio:") {
        super::AudioBackend::Asio
    } else {
        super::AudioBackend::Wasapi
    }
}

fn endpoint_valid(id: &str) -> bool {
    !id.is_empty() && !id.contains('\0')
}
pub(crate) fn valid_gain_pan(gain: f64, pan: f64) -> bool {
    gain.is_finite()
        && pan.is_finite()
        && (0.0..=1.0).contains(&gain)
        && (-1.0..=1.0).contains(&pan)
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionPhase {
    Idle,
    Starting,
    Running,
    Stopping,
    Failed,
    Exiting,
    Exited,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchError {
    Busy,
    Exiting,
    Disconnected,
    InvalidConfig,
    GenerationExhausted,
    RequestIdExhausted,
}
/// One scalar write to a complete virtual-input application row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VadApplicationValue {
    /// Master volume in `0..=1`.
    Volume(f32),
    /// Session mute.
    Mute(bool),
}

#[derive(Debug, Clone, PartialEq)]
pub struct VadApplicationWrite {
    pub device: VirtualEndpointId,
    pub endpoint: String,
    pub generation: u64,
    pub instances: Vec<String>,
    pub value: VadApplicationValue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VadApplicationMove {
    pub source: VirtualEndpointId,
    pub target: VirtualEndpointId,
    pub endpoint: String,
    pub generation: u64,
    pub instances: Vec<String>,
    pub row_key: String,
    pub target_endpoint: String,
    pub target_identity: [u64; 3],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VadApplicationMoveResult {
    pub target: VirtualEndpointId,
    pub status: VadApplicationMoveStatus,
}

pub use moiren_windows_audio::session_mixer::{
    MoveFailure as VadApplicationMoveFailure, MoveStatus as VadApplicationMoveStatus,
};

pub type VadApplicationMoves = BTreeMap<(VirtualEndpointId, String), VadApplicationMoveResult>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginScanConfig {
    pub use_default_folders: bool,
    pub folders: Vec<PathBuf>,
    /// Explicit files or VST3 bundle roots. Each resolves to at most one module.
    pub files: Vec<PathBuf>,
}

impl PluginScanConfig {
    pub(crate) fn valid(&self) -> bool {
        self.folders
            .iter()
            .chain(&self.files)
            .all(|path| valid_plugin_path(path))
    }
}

impl Default for PluginScanConfig {
    fn default() -> Self {
        Self {
            use_default_folders: true,
            folders: Vec::new(),
            files: Vec::new(),
        }
    }
}

pub(crate) fn valid_plugin_path(path: &Path) -> bool {
    !path.as_os_str().is_empty() && !path.as_os_str().as_encoded_bytes().contains(&0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginImportKind {
    File,
    Vst3Bundle,
    Directory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluginScanId(pub u64);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PluginScanPhase {
    #[default]
    Idle,
    Discovering,
    Scanning,
    Cancelling,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginScanProgress {
    pub total_files: usize,
    pub settled_files: usize,
    pub cache_hits: usize,
    pub current_module: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginScanSummary {
    Completed {
        usable_plugins: usize,
        unsupported_plugins: usize,
        probe_failures: usize,
        quarantined_modules: usize,
    },
    Cancelled,
    Error {
        cause: &'static str,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginScanSnapshot {
    pub id: Option<PluginScanId>,
    pub phase: PluginScanPhase,
    pub progress: Option<PluginScanProgress>,
    pub result: Option<PluginScanSummary>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AppRequest {
    LoadProject(crate::project::ProjectDocument),
    SetExportAuthorizations(Vec<super::ExportAuthorization>),
    SetLatencyProfile(super::AudioLatencyProfile),
    SetAudioSettings(super::AudioSettings),
    SetAudioConfiguration {
        settings: super::AudioSettings,
        profile: super::AudioLatencyProfile,
    },
    EditGraph(super::GraphEdit),
    CreateVirtualDevice(super::ExportIntent),
    RetryVirtualDevice(moiren_engine::node::VirtualEndpointId),
    WriteVadApplication(VadApplicationWrite),
    MoveVadApplication(VadApplicationMove),
    SetVadApplicationMonitoring(Vec<VirtualEndpointId>),
    ResetVadApplicationClip {
        device: VirtualEndpointId,
        endpoint: String,
        generation: u64,
        instances: Vec<String>,
    },
    /// Restore the candidate content recorded before the last user edit.
    UndoGraph,
    /// Re-apply an undone edit; invalidated by any new edit.
    RedoGraph,
    ReplaceGraph {
        graph: moiren_core::graph::LogicalGraph,
        nodes: Vec<super::GraphNodeState>,
    },
    ApplyGraph,
    Start(SessionSpec),
    SetPluginScanConfig(PluginScanConfig),
    ImportPluginPaths {
        kind: PluginImportKind,
        paths: Vec<PathBuf>,
    },
    CancelPluginScan,
    RetryPluginModule {
        module: PathBuf,
    },
    /// Refresh the effective scope. Force bypasses both cache hits and quarantine.
    ScanPlugins {
        force: bool,
    },
    SetGainPan {
        gain: f64,
        pan: f64,
    },
    /// Sample capacity for the currently configured recording destination.
    SetRecordingPreviewDirectory(std::path::PathBuf),
    /// Begin recording `node` into `directory` in `format`; the file name is
    /// derived from the start time, never chosen by the caller.
    StartRecording {
        node: moiren_core::graph::NodeId,
        directory: std::path::PathBuf,
        format: super::RecordingFormat,
        /// MP3 knobs, read when `format` is `Mp3`; ignored otherwise.
        mp3: moiren_engine::recorder::Mp3Encoding,
        /// FLAC knobs, read when `format` is `Flac`; ignored otherwise.
        flac: moiren_engine::recorder::FlacEncoding,
    },
    PauseRecording {
        node: moiren_core::graph::NodeId,
    },
    ResumeRecording {
        node: moiren_core::graph::NodeId,
    },
    StopRecording {
        node: moiren_core::graph::NodeId,
    },
    OpenPluginEditor(moiren_core::graph::NodeId),
    ClosePluginEditor(moiren_core::graph::NodeId),
    CloseAllPluginEditors,
    FlushPluginStates,
    /// Import audio files and directories into `node`'s active playlist.
    /// Files and folders may be mixed; the scan runs off the service thread
    /// (managed driver) and lands as one reversible `AddTracks` edit.
    ImportMedia {
        node: moiren_core::graph::NodeId,
        paths: Vec<PathBuf>,
    },
    /// One transport gesture on a media node. The driver's media wiring
    /// executes the command the playback state machine returns; without a
    /// live engine the request degrades to a recorded failure instead.
    MediaTransport {
        node: moiren_core::graph::NodeId,
        action: crate::service::MediaAction,
    },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRow {
    pub endpoint_id: String,
    pub name: String,
}
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceCatalog {
    pub inputs: Vec<DeviceRow>,
    pub outputs: Vec<DeviceRow>,
    /// Exact MMDevice IDs indexed by VAD export identity; ownership is never
    /// inferred from a display name, and uncertain retirements stay excluded.
    pub vad_endpoints: std::collections::BTreeMap<moiren_engine::node::VirtualEndpointId, String>,
    /// Native ASIO drivers use stable IDs accepted by the professional backend.
    pub asio_drivers: Vec<DeviceRow>,
    /// ASIO discovery can fail independently of usable WASAPI endpoints.
    pub asio_error: Option<String>,
    pub default_input_endpoint_id: Option<String>,
    pub default_output_endpoint_id: Option<String>,
    pub default_roles: Vec<DefaultEndpointRow>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultEndpointRow {
    pub flow: &'static str,
    pub role: &'static str,
    pub endpoint_id: Option<String>,
}
/// The UI keeps only the latest pending pair and latest reply, never a reply history.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ControlSummary {
    pub pending_node_parameters: usize,
    pub accepted_pending: usize,
    pub pending_gain_pan: Option<(f64, f64)>,
    pub last_result: Option<ControlReply>,
    /// Cumulative live-parameter submissions dropped because the bounded
    /// 64-slot queue was full. A factual degradation count, never reset:
    /// the UI surfaces it so the bounded queue's silent fallback becomes
    /// visible (audit 2026-11-20 observation 10).
    pub dropped_parameters: u64,
    /// Cumulative requests rejected because the 64-deep service queue was
    /// full, counted at the enqueue failure and published with the next
    /// snapshot. Ordinary requests and topic subscriptions share the queue,
    /// so either kind's rejection lands here.
    pub rejected_requests: u64,
}
/// Live progress of a starting session's native device opens (issue #105):
/// how many device groups settled out of how many, plus one endpoint still
/// opening. Published only while the matching owner is actually preparing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartingProgress {
    pub opened: usize,
    pub total: usize,
    /// Service-side endpoint id of one group still opening, when any remain.
    pub endpoint: Option<String>,
}
/// Successful mailbox enqueue order; zero means no ordinary request consumed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct RequestId(pub u64);
#[derive(Debug, Clone)]
pub struct AppSnapshot {
    #[cfg(windows)]
    pub vad_sessions: Option<super::vad_sessions::SessionSnapshot>,
    pub vad_application_moves: Arc<VadApplicationMoves>,
    pub loaded_project: Option<Arc<crate::project::ProjectDocument>>,
    pub exports: Vec<super::ExportStatus>,
    pub export_plan: super::ExportReconcilePlan,
    #[cfg(windows)]
    pub professional_observations: Option<ProfessionalSessionObservations>,
    pub latency_profile: super::AudioLatencyProfile,
    pub active_latency_profile: Option<super::AudioLatencyProfile>,
    pub audio_settings: super::AudioSettings,
    pub active_audio_settings: Option<super::AudioSettings>,
    pub stream_open_failures: Arc<[moiren_engine::host::StreamOpenFailure]>,
    pub graph: Arc<super::GraphSnapshot>,
    /// Consumption is published with the phase produced by those requests.
    pub consumed_request_id: RequestId,
    pub generation: SessionGeneration,
    pub phase: SessionPhase,
    pub desired: Option<SessionSpec>,
    pub error: Option<String>,
    /// The live owner is waiting for audio resources: not a failure — the
    /// session stays intended and resumes when the devices return.
    pub waiting: bool,
    /// Live native-open progress while the session phase is Starting; the
    /// status bar renders "Starting audio (2/3): <device>" from it.
    pub starting_progress: Option<StartingProgress>,
    /// Per-recorder worker state and disk estimate. Clocks use whole seconds.
    pub recordings: Vec<super::RecordingSnapshot>,
    pub(crate) recording_preview: Option<super::recording::RecordingPreview>,
    /// Slow media playback readings (quantized to 250 ms), one entry per
    /// media node with a playback line. Hot-layer data, out of the cache key.
    pub media: Vec<super::MediaSnapshot>,
    /// Import scans in progress; each entry is removed on completion.
    pub media_imports: Vec<super::MediaImport>,
    /// One-shot result of the last completed import; cleared by the next
    /// import or a project load.
    pub media_import_summary: Option<super::MediaImportSummary>,
    pub catalog: Arc<DeviceCatalog>,
    /// Refresh failure retains the last successful rows without changing the
    /// session phase/error. A successful refresh clears this owned diagnostic.
    pub catalog_error: Option<String>,
    /// Validated cache entries on startup, followed by completed scans.
    pub plugins: Arc<super::PluginLibrary>,
    pub plugin_scan_config: Arc<PluginScanConfig>,
    pub plugin_scan: PluginScanSnapshot,
    pub plugin_live: BTreeMap<moiren_core::graph::NodeId, super::PluginLiveStatus>,
    pub control: ControlSummary,
    pub signal_topics: super::SignalTopics,
    /// Whether the active session feeds its levels into the tone topic
    /// instead of the physical monitor pair. The meter bridge resolves this
    /// from the running host graph and publishes it as a fact, so every
    /// consumer (meter subscriptions today) reads one answer instead of
    /// re-deriving "is this a software source" from its own input.
    pub tone_session: bool,
    pub elapsed: Duration,
}
/// Publish-side change detection: while a session runs the only fields that
/// advance on their own are the quantized clock and the tick-batched
/// observations, so equality holds between real events. The loaded project
/// Arc is swapped only on load, so pointer equality short-circuits a
/// potentially large deep comparison; a same-content reload at worst costs
/// one redundant publish. The graph Arc is rebuilt per snapshot, so it
/// compares by value (small fixed topology).
impl PartialEq for AppSnapshot {
    fn eq(&self, other: &Self) -> bool {
        #[cfg(windows)]
        {
            if self.professional_observations != other.professional_observations
                || !same_arc(&self.vad_sessions, &other.vad_sessions)
            {
                return false;
            }
        }
        fn same_arc<T>(left: &Option<Arc<T>>, right: &Option<Arc<T>>) -> bool {
            match (left, right) {
                (None, None) => true,
                (Some(left), Some(right)) => Arc::ptr_eq(left, right),
                _ => false,
            }
        }
        Arc::ptr_eq(&self.vad_application_moves, &other.vad_application_moves)
            && same_arc(&self.loaded_project, &other.loaded_project)
            && (Arc::ptr_eq(&self.catalog, &other.catalog) || self.catalog == other.catalog)
            && (Arc::ptr_eq(&self.plugins, &other.plugins) || self.plugins == other.plugins)
            && self.plugin_scan_config == other.plugin_scan_config
            && self.plugin_scan == other.plugin_scan
            && self.plugin_live == other.plugin_live
            && self.exports == other.exports
            && self.export_plan == other.export_plan
            && self.latency_profile == other.latency_profile
            && self.active_latency_profile == other.active_latency_profile
            && self.audio_settings == other.audio_settings
            && self.active_audio_settings == other.active_audio_settings
            && self.graph == other.graph
            && self.consumed_request_id == other.consumed_request_id
            && self.generation == other.generation
            && self.phase == other.phase
            && self.desired == other.desired
            && self.error == other.error
            && self.waiting == other.waiting
            && self.stream_open_failures == other.stream_open_failures
            && self.starting_progress == other.starting_progress
            && self.recordings == other.recordings
            && self.recording_preview == other.recording_preview
            && self.media == other.media
            && self.media_imports == other.media_imports
            && self.media_import_summary == other.media_import_summary
            && self.catalog_error == other.catalog_error
            && self.control == other.control
            && self.signal_topics == other.signal_topics
            && self.tone_session == other.tone_session
            && self.elapsed == other.elapsed
    }
}

impl AppSnapshot {
    pub(crate) fn vad_session_device(
        &self,
        node: moiren_core::graph::NodeId,
    ) -> Option<moiren_engine::node::VirtualEndpointId> {
        self.graph.exports.iter().find_map(|export| {
            (export.enabled
                && export.direction == super::ExportDirection::Playback
                && export.binding == Some(node))
            .then_some(export.endpoint_id)
        })
    }
}
#[cfg(windows)]
#[derive(Debug, Clone, PartialEq)]
pub struct ProfessionalSessionObservations {
    pub generation: SessionGeneration,
    pub observation: moiren_windows_audio::engine_backend::ProfessionalObservationSnapshot,
}
