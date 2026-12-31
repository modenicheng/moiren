use std::{collections::BTreeSet, path::PathBuf};

use moiren_engine::audio_config::{AudioSettings, ProcessingSettings};
use serde::{Deserialize, Serialize};

use super::{ExportDocument, GraphDocument, PersistenceError};
use moiren_app_model::{
    AudioLatencyProfile, ExportAuthorization, ExportIntent, GraphNodeState, InputSelection,
    PluginScanConfig, RecordingFormat, SessionSpec,
};
use moiren_core::graph::LogicalGraph;
use moiren_i18n::UiLanguage;

pub const PROJECT_VERSION: u32 = 3;
pub const PREFERENCES_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectDocument {
    #[serde(default)]
    pub exports: Vec<ExportDocument>,
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub session: Option<SessionDocument>,
    #[serde(default)]
    pub graph: Option<GraphDocument>,
    /// Processing travels with a project; hardware defaults and device overrides
    /// remain local user preferences so moving a project cannot rebind devices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub processing: Option<ProcessingSettings>,
    #[serde(default)]
    pub layout: ProjectLayout,
}

impl ProjectDocument {
    pub fn new(name: impl Into<String>, session: &SessionSpec) -> Self {
        Self {
            exports: Vec::new(),
            version: PROJECT_VERSION,
            name: name.into(),
            session: Some(session.into()),
            graph: None,
            processing: None,
            layout: ProjectLayout::default(),
        }
    }

    /// A partially configured candidate remains a valid project. Its unbound
    /// resources are checked when starting audio, not when saving the graph.
    /// Document projection of the requested candidate: exports, topology
    /// and node states as pure values. The caller decomposes the service
    /// snapshot; the runtime snapshot type never crosses into this crate.
    pub fn from_parts(
        name: impl Into<String>,
        exports: &[ExportIntent],
        graph: &LogicalGraph,
        states: &[GraphNodeState],
    ) -> Result<Self, PersistenceError> {
        let document = Self {
            exports: ExportDocument::from_parts(exports, graph)?,
            version: PROJECT_VERSION,
            name: name.into(),
            session: None,
            graph: Some(GraphDocument::from_parts_unchecked(graph, states)?),
            processing: None,
            layout: ProjectLayout::default(),
        };
        document.validate()?;
        Ok(document)
    }

    pub fn session_spec(&self) -> Result<Option<SessionSpec>, PersistenceError> {
        let mut session = self
            .session
            .as_ref()
            .map(SessionDocument::to_spec)
            .transpose()?;
        if let (Some(session), Some(processing)) = (&mut session, self.processing) {
            processing
                .validate()
                .map_err(|error| PersistenceError::invalid("processing", error.to_string()))?;
            // Old documents store the block size on the session. Explicit
            // project processing is authoritative when both forms are present.
            session.max_block_frames = processing.block_frames as usize;
        }
        Ok(session)
    }

    pub fn validate(&self) -> Result<(), PersistenceError> {
        self.validate_with_restored().map(|_| ())
    }

    pub(super) fn validate_with_restored(
        &self,
    ) -> Result<Option<(super::RestoredGraph, Vec<ExportIntent>)>, PersistenceError> {
        if self.version != PROJECT_VERSION {
            return Err(PersistenceError::UnsupportedVersion {
                document: "project",
                version: self.version,
            });
        }
        if self.name.trim().is_empty() || self.name.len() > 256 || self.name.contains('\0') {
            return Err(PersistenceError::invalid(
                "name",
                "must contain 1 to 256 bytes without NUL",
            ));
        }
        if self.session.is_none() && self.graph.is_none() {
            return Err(PersistenceError::invalid(
                "project",
                "must contain a candidate graph or session configuration",
            ));
        }
        if let Some(session) = &self.session {
            session.validate()?;
        }
        let restored_graph = if let Some(graph) = &self.graph {
            let restored = graph.to_graph()?;
            let exports = self.restore_exports(&restored.graph, &restored.node_ids)?;
            Some((restored, exports))
        } else if !self.exports.is_empty() {
            return Err(PersistenceError::invalid(
                "exports",
                "virtual exports require an explicit graph",
            ));
        } else {
            None
        };
        if let Some(processing) = self.processing {
            processing
                .validate()
                .map_err(|error| PersistenceError::invalid("processing", error.to_string()))?;
        }
        self.layout.validate()?;
        if let Some(graph) = &self.graph {
            let node_ids: BTreeSet<_> = graph.nodes.iter().map(|node| node.id).collect();
            if self
                .layout
                .mixer_order
                .iter()
                .any(|id| !node_ids.contains(id))
            {
                return Err(PersistenceError::invalid(
                    "layout.mixer_order",
                    "missing graph node",
                ));
            }
            for layout in &self.layout.nodes {
                if !node_ids.contains(&layout.node_id) {
                    return Err(PersistenceError::invalid(
                        "layout.nodes",
                        "position references a missing graph node",
                    ));
                }
            }
        }
        Ok(restored_graph)
    }

    /// V1 physical and tone selectors keep their meaning. New export intent is
    /// never inferred from names, graph nodes, or opaque device IDs.
    pub fn migrate(mut self) -> Result<Self, PersistenceError> {
        if self.version == 1 && !self.exports.is_empty() {
            return Err(PersistenceError::invalid(
                "exports",
                "v1 cannot declare virtual exports",
            ));
        }
        if self.version == 1 || self.version == 2 {
            // v2 wrote plugin presets as JSON byte arrays; v3 writes base64
            // strings. The shared PluginAssignment deserializer accepts both,
            // so the migration only advances the version marker.
            self.version = PROJECT_VERSION;
        }
        self.validate()?;
        Ok(self)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionDocument {
    pub source: SourceDocument,
    pub output_endpoint_id: String,
    /// Legacy run limit, retired with the always-on run model: any value is
    /// accepted on load and dropped; new documents never serialize it.
    #[serde(default, skip_serializing, deserialize_with = "ignore_legacy")]
    pub limit: (),
    pub gain: f64,
    pub pan: f64,
    pub max_block_frames: usize,
}

/// Consume any legacy value so `deny_unknown_fields` still accepts old
/// documents carrying the retired run-limit field.
fn ignore_legacy<'de, D>(deserializer: D) -> Result<(), D::Error>
where
    D: serde::Deserializer<'de>,
{
    serde::de::IgnoredAny::deserialize(deserializer)?;
    Ok(())
}

impl From<&SessionSpec> for SessionDocument {
    fn from(spec: &SessionSpec) -> Self {
        Self {
            source: (&spec.source).into(),
            output_endpoint_id: spec.output_endpoint_id.clone(),
            limit: (),
            gain: spec.gain,
            pan: spec.pan,
            max_block_frames: spec.max_block_frames,
        }
    }
}

impl SessionDocument {
    pub fn validate(&self) -> Result<(), PersistenceError> {
        self.source.validate()?;
        validate_identity(&self.output_endpoint_id, "session.output_endpoint_id")?;
        validate_gain_pan(self.gain, self.pan, "session")?;
        if !(1..=4096).contains(&self.max_block_frames) {
            return Err(PersistenceError::invalid(
                "session.max_block_frames",
                "must be in 1..=4096",
            ));
        }
        Ok(())
    }

    pub fn to_spec(&self) -> Result<SessionSpec, PersistenceError> {
        self.validate()?;
        Ok(SessionSpec {
            source: self.source.to_selection(),
            output_endpoint_id: self.output_endpoint_id.clone(),
            gain: self.gain,
            pan: self.pan,
            max_block_frames: self.max_block_frames,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceDocument {
    Physical { endpoint_id: String },
    Tone { frequency_hz: f64 },
}

impl From<&InputSelection> for SourceDocument {
    fn from(source: &InputSelection) -> Self {
        match source {
            InputSelection::Physical { endpoint_id } => Self::Physical {
                endpoint_id: endpoint_id.clone(),
            },
            InputSelection::Tone { frequency_hz } => Self::Tone {
                frequency_hz: *frequency_hz,
            },
        }
    }
}

impl SourceDocument {
    pub fn validate(&self) -> Result<(), PersistenceError> {
        match self {
            Self::Physical { endpoint_id } => validate_identity(endpoint_id, "source.endpoint_id"),
            Self::Tone { frequency_hz }
                if !frequency_hz.is_finite()
                    || *frequency_hz <= 0.0
                    || *frequency_hz >= 24000.0 =>
            {
                Err(PersistenceError::invalid(
                    "source.frequency_hz",
                    "must be finite and between 0 and 24000 Hz",
                ))
            }
            _ => Ok(()),
        }
    }

    pub fn to_selection(&self) -> InputSelection {
        match self {
            Self::Physical { endpoint_id } => InputSelection::Physical {
                endpoint_id: endpoint_id.clone(),
            },
            Self::Tone { frequency_hz } => InputSelection::Tone {
                frequency_hz: *frequency_hz,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProjectLayout {
    pub mixer_order: Vec<u64>,
    /// Strip and dock widths are fixed in the UI; these fields survive only
    /// so older documents still parse under `deny_unknown_fields`. Ignored
    /// on load and rewritten with the defaults on save.
    pub mixer_width: f32,
    pub mixer_dock_width: f32,
    pub library_width: f32,
    pub workspace: WorkspaceDocument,
    pub camera_x: f32,
    pub camera_y: f32,
    pub zoom: f32,
    pub nodes: Vec<NodeLayout>,
}

impl Default for ProjectLayout {
    fn default() -> Self {
        Self {
            workspace: WorkspaceDocument::Graph,
            mixer_order: Vec::new(),
            mixer_width: 160.0,
            mixer_dock_width: 360.0,
            library_width: 248.0,
            camera_x: 0.0,
            camera_y: 0.0,
            zoom: 1.0,
            nodes: Vec::new(),
        }
    }
}

impl ProjectLayout {
    pub fn validate(&self) -> Result<(), PersistenceError> {
        if !self.mixer_width.is_finite()
            || !(136.0..=280.0).contains(&self.mixer_width)
            || !self.mixer_dock_width.is_finite()
            || !(160.0..=640.0).contains(&self.mixer_dock_width)
            || !self.library_width.is_finite()
            || !(200.0..=420.0).contains(&self.library_width)
            || self.mixer_order.iter().collect::<BTreeSet<_>>().len() != self.mixer_order.len()
        {
            return Err(PersistenceError::invalid(
                "layout.mixer",
                "invalid widths or duplicate node IDs",
            ));
        }
        if !self.camera_x.is_finite()
            || !self.camera_y.is_finite()
            || !self.zoom.is_finite()
            || !(f32::EPSILON..=4.0).contains(&self.zoom)
        {
            return Err(PersistenceError::invalid(
                "layout.camera",
                "coordinates must be finite and zoom must be in f32::EPSILON..=4.0",
            ));
        }
        let mut ids = BTreeSet::new();
        for node in &self.nodes {
            if !node.x.is_finite() || !node.y.is_finite() || !ids.insert(node.node_id) {
                return Err(PersistenceError::invalid(
                    "layout.nodes",
                    "positions must be finite with unique node IDs",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceDocument {
    #[default]
    Graph,
    Mixer,
    Matrix,
    Devices,
}

/// The persisted form of the presentation-tier source class (OBS-style
/// split): which resource class a Source node was created under. Tone and
/// unbound nodes need it stored; bound nodes re-derive their class from the
/// live binding, and older documents without the field read as unclassified.
/// The UI-side mapping lives with [`SourceClass`] in the node catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceClassDocument {
    Physical,
    Virtual,
    Tone,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeLayout {
    /// Document-local node ordinal, remapped to a LogicalGraph identity on load.
    pub node_id: u64,
    pub x: f32,
    pub y: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_class: Option<SourceClassDocument>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
/// Legacy preference: the workstation has one density since design
/// decision 2026-12-27, and nothing reads this any more. The enum and the
/// field below stay declared (never written) so older preferences files
/// still parse under `deny_unknown_fields`; the field drops out of the file
/// on the next save, and removing it entirely then needs no migration.
pub enum UiDensity {
    #[default]
    Comfortable,
    Compact,
}

/// Legacy preference: the workstation is dark-only and nothing reads this
/// any more. The field stays declared (never written) so older preferences
/// files still parse under `deny_unknown_fields`; it drops out of the file
/// on the next save, and removing the field entirely then needs no
/// migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Appearance {
    #[default]
    Dark,
    System,
}

/// The session menu's quick-switch list stays a list: at most this many
/// recently opened project files are remembered.
pub const RECENT_PROJECT_LIMIT: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppPreferences {
    pub meters: super::MeterDisplayPreferences,
    pub export_authorizations: Vec<ExportAuthorization>,
    pub version: u32,
    /// Legacy, read-only: see [`UiDensity`]. Never serialized.
    #[serde(skip_serializing)]
    pub density: UiDensity,
    #[serde(skip_serializing)]
    pub appearance: Appearance,
    pub language: UiLanguage,
    /// Requested for the next audio apply/start, not a measured device result.
    pub latency_profile: AudioLatencyProfile,
    pub audio: AudioSettings,
    pub restore_last_project: bool,
    pub last_project_path: Option<std::path::PathBuf>,
    /// Default recording output directory; `None` resolves to the user's
    /// Music folder at start time.
    pub recording_directory: Option<std::path::PathBuf>,
    pub recording_format: RecordingFormat,
    pub recording_mp3: moiren_recorder::Mp3Encoding,
    pub recording_flac: moiren_recorder::FlacEncoding,
    /// Recently opened project files, most recent first, for the session
    /// menu's quick switch.
    pub recent_projects: Vec<std::path::PathBuf>,
    pub plugin_folders: Vec<PathBuf>,
    pub plugin_files: Vec<PathBuf>,
    pub use_default_plugin_folders: bool,
}

impl Default for AppPreferences {
    fn default() -> Self {
        Self {
            meters: super::MeterDisplayPreferences::default(),
            export_authorizations: Vec::new(),
            version: PREFERENCES_VERSION,
            density: UiDensity::Comfortable,
            appearance: Appearance::Dark,
            language: UiLanguage::default(),
            latency_profile: AudioLatencyProfile::Compatible,
            audio: AudioSettings::default(),
            restore_last_project: false,
            last_project_path: None,
            recording_directory: None,
            recording_format: Default::default(),
            recording_mp3: Default::default(),
            recording_flac: Default::default(),
            recent_projects: Vec::new(),
            plugin_folders: Vec::new(),
            plugin_files: Vec::new(),
            use_default_plugin_folders: true,
        }
    }
}

impl AppPreferences {
    pub fn plugin_scan_config(&self) -> PluginScanConfig {
        PluginScanConfig {
            use_default_folders: self.use_default_plugin_folders,
            folders: self.plugin_folders.clone(),
            files: self.plugin_files.clone(),
        }
    }

    pub fn set_plugin_scan_config(&mut self, config: &PluginScanConfig) {
        self.use_default_plugin_folders = config.use_default_folders;
        self.plugin_folders.clone_from(&config.folders);
        self.plugin_files.clone_from(&config.files);
    }

    pub fn migrate(mut self) -> Result<Self, PersistenceError> {
        if self.version == 1 {
            if !self.export_authorizations.is_empty() {
                return Err(PersistenceError::invalid(
                    "export_authorizations",
                    "v1 cannot grant virtual default authorization",
                ));
            }
            self.version = PREFERENCES_VERSION;
        }
        self.validate()?;
        Ok(self)
    }

    pub fn validate(&self) -> Result<(), PersistenceError> {
        if self.version != PREFERENCES_VERSION {
            return Err(PersistenceError::UnsupportedVersion {
                document: "preferences",
                version: self.version,
            });
        }
        moiren_app_model::validate_export_authorizations(&self.export_authorizations)
            .map_err(|error| PersistenceError::invalid("export_authorizations", error))?;
        self.audio
            .validate()
            .map_err(|error| PersistenceError::invalid("audio", error.to_string()))?;
        if let Some(path) = &self.last_project_path
            && (path.as_os_str().is_empty() || path.to_string_lossy().contains('\0'))
        {
            return Err(PersistenceError::invalid(
                "last_project_path",
                "must be a nonempty path without NUL",
            ));
        }
        if let Some(path) = &self.recording_directory
            && (path.as_os_str().is_empty() || path.to_string_lossy().contains('\0'))
        {
            return Err(PersistenceError::invalid(
                "recording_directory",
                "must be a nonempty path without NUL",
            ));
        }
        if !self.recording_mp3.valid() {
            return Err(PersistenceError::invalid(
                "recording_mp3",
                "bitrate must sit on the LAME ladder and VBR quality within 0..=9",
            ));
        }
        if !self.recording_flac.valid() {
            return Err(PersistenceError::invalid(
                "recording_flac",
                "compression level must be 0 through 8",
            ));
        }
        if self.recent_projects.len() > RECENT_PROJECT_LIMIT {
            return Err(PersistenceError::invalid(
                "recent_projects",
                "must hold at most RECENT_PROJECT_LIMIT entries",
            ));
        }
        for (field, paths) in [
            ("plugin_folders", &self.plugin_folders),
            ("plugin_files", &self.plugin_files),
        ] {
            if paths
                .iter()
                .any(|path| !moiren_app_model::valid_plugin_path(path))
            {
                return Err(PersistenceError::invalid(
                    field,
                    "entries must be nonempty paths without NUL",
                ));
            }
        }
        for path in &self.recent_projects {
            if path.as_os_str().is_empty() || path.to_string_lossy().contains('\0') {
                return Err(PersistenceError::invalid(
                    "recent_projects",
                    "entries must be nonempty paths without NUL",
                ));
            }
        }
        Ok(())
    }

    /// Front-inserts the path into the quick-switch list, dropping earlier
    /// duplicates and capping the length. Returns whether the list changed,
    /// so callers skip the preference write when the file was already the
    /// most recent.
    pub fn remember_recent_project(&mut self, path: std::path::PathBuf) -> bool {
        if self.recent_projects.first() == Some(&path) {
            return false;
        }
        self.recent_projects.retain(|recent| recent != &path);
        self.recent_projects.insert(0, path);
        self.recent_projects.truncate(RECENT_PROJECT_LIMIT);
        true
    }
}

pub(super) fn validate_identity(value: &str, field: &str) -> Result<(), PersistenceError> {
    if value.is_empty() || value.contains('\0') || value.len() > 32768 {
        return Err(PersistenceError::invalid(
            field,
            "must contain 1 to 32768 bytes without NUL",
        ));
    }
    Ok(())
}

pub(super) fn validate_gain_pan(gain: f64, pan: f64, field: &str) -> Result<(), PersistenceError> {
    if !gain.is_finite()
        || !(0.0..=1.0).contains(&gain)
        || !pan.is_finite()
        || !(-1.0..=1.0).contains(&pan)
    {
        return Err(PersistenceError::invalid(
            field,
            "gain must be in 0..=1 and pan in -1..=1",
        ));
    }
    Ok(())
}
