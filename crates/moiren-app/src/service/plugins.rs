//! Plugin availability and the worker that discovers and probes module binaries.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[cfg(test)]
use moiren_plugins::sandbox::SandboxConfig;
use moiren_plugins::{
    sandbox::{
        self, ModuleProbeOutcome, PluginClassIdentity, PluginClassOutcome, PluginProbeResult,
        PluginSupportError, ProbeFailureKind, SandboxDescriptor, SandboxError, SandboxReport,
        ScannerInvocation,
    },
    scan::{self, PluginCandidate},
    spec::{PluginDescriptor, PluginFormat, PluginParameterSpec},
};
use serde::{Deserialize, Serialize};

use super::{
    BackendError, PluginScanConfig, PluginScanProgress,
    plugin_cache::{
        CachedModule, Fingerprint, ModuleReport, ScanCache, binary_key, cache_path_at, path_key,
    },
};

#[derive(Debug, Clone, PartialEq)]
pub struct PluginEntry {
    pub descriptor: PluginDescriptor,
    pub parameters: Vec<PluginParameterSpec>,
    pub latency_frames: u32,
    /// Factory preset names in selection order.
    pub presets: Vec<String>,
}

impl From<&SandboxDescriptor> for PluginEntry {
    fn from(probed: &SandboxDescriptor) -> Self {
        Self {
            descriptor: probed.descriptor.clone(),
            parameters: probed.parameters.clone(),
            latency_frames: probed.latency_frames,
            presets: probed.presets.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginUnsupported {
    pub identity: PluginClassIdentity,
    pub reason: PluginSupportError,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginProbeFailure {
    pub module: PathBuf,
    pub kind: PluginProbeFailureKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginProbeFailureKind {
    Class {
        identity: PluginClassIdentity,
        kind: ProbeFailureKind,
    },
    Process(SandboxError),
    Metadata(io::ErrorKind),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginQuarantine {
    pub module: PathBuf,
    pub error: SandboxError,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PluginAvailability<'a> {
    Available(&'a PluginEntry),
    Unknown,
    OutOfScope,
    /// The worker received `NotFound` for the assigned module binary.
    Missing,
    Quarantined(&'a PluginQuarantine),
    Unsupported(&'a PluginUnsupported),
    ProbeFailed(&'a PluginProbeFailure),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginScanScope {
    configured: bool,
    default_folders: Vec<PathBuf>,
    folders: Vec<PathBuf>,
    /// An explicit input maps to its resolved module or unresolved bundle root.
    files: BTreeMap<PathBuf, Option<PathBuf>>,
    /// Folder scans stop at encountered VST3 bundles. Remember the selected
    /// platform module for scope queries and cache restoration.
    bundles: BTreeMap<PathBuf, Option<PathBuf>>,
    /// Other in-scope spellings of the same canonical module in this scan.
    aliases: BTreeMap<PathBuf, PathBuf>,
}

impl PluginScanScope {
    fn new(config: &PluginScanConfig) -> Self {
        Self {
            configured: true,
            default_folders: if config.use_default_folders {
                scan::default_directories()
            } else {
                Vec::new()
            },
            folders: config.folders.clone(),
            files: config
                .files
                .iter()
                .map(|path| (path_key(path), None))
                .collect(),
            bundles: BTreeMap::new(),
            aliases: BTreeMap::new(),
        }
    }

    fn includes_record(&self, record: &ModuleRecord) -> bool {
        !self.configured
            || self.contains(&record.path, record.format)
            || (matches!(record.state, ModuleState::Missing)
                && self
                    .unresolved_bundle_for(&record.path, record.format)
                    .is_some())
    }

    fn roots(&self) -> Vec<PathBuf> {
        let mut seen = BTreeSet::new();
        self.default_folders
            .iter()
            .chain(&self.folders)
            .filter(|path| seen.insert(path_key(path)))
            .cloned()
            .collect()
    }

    pub fn default_folders(&self) -> &[PathBuf] {
        &self.default_folders
    }

    /// Whether the configured folders or exact imports cover this module.
    /// This query uses the snapshot and does no filesystem work.
    pub fn contains(&self, path: &Path, format: PluginFormat) -> bool {
        let key = path_key(path);
        self.files
            .iter()
            .any(|(input, resolved)| &key == resolved.as_ref().unwrap_or(input))
            || self.folder_covers(&key, format)
    }

    fn folder_covers(&self, path: &Path, format: PluginFormat) -> bool {
        self.folders
            .iter()
            .map(|root| (root, true))
            .chain(self.default_folders.iter().map(|root| (root, false)))
            .any(|(root, allow_vst2)| {
                let root = path_key(root);
                (allow_vst2 || format != PluginFormat::Vst2)
                    && path.starts_with(&root)
                    && self.bundles.iter().all(|(bundle, resolved)| {
                        !bundle.starts_with(&root)
                            || !path.starts_with(bundle)
                            || bundle == path
                            || resolved.as_deref() == Some(path)
                    })
            })
    }

    fn inspect_bundle_ancestors(&mut self, path: &Path) {
        self.inspect_bundle_ancestors_with(path, scan::resolve_candidate);
    }

    fn inspect_bundle_ancestors_with(
        &mut self,
        path: &Path,
        resolve: impl Fn(&Path, bool) -> Option<PluginCandidate>,
    ) {
        for bundle in path.ancestors().filter(|ancestor| is_bundle_path(ancestor)) {
            let key = path_key(bundle);
            if self.bundles.contains_key(&key) || !self.folder_covers(&key, PluginFormat::Vst3) {
                continue;
            }
            if let Ok(metadata) = fs::metadata(bundle)
                && metadata.is_dir()
            {
                let module = resolve(bundle, false)
                    .filter(|candidate| candidate.failure.is_none())
                    .map(|candidate| path_key(&candidate.path));
                self.bundles.insert(key, module);
            }
        }
    }

    fn remember_resolution(&mut self, input: &Path, candidate: &PluginCandidate) {
        if candidate.path != input {
            self.bundles
                .insert(path_key(input), Some(path_key(&candidate.path)));
        } else if candidate.failure.is_some() {
            self.bundles.insert(path_key(input), None);
        }
        self.files
            .insert(path_key(input), Some(path_key(&candidate.path)));
    }

    fn resolve_files(&mut self, config: &PluginScanConfig) -> Vec<PluginCandidate> {
        config
            .files
            .iter()
            .filter_map(|path| {
                let candidate = scan::resolve_candidate(path, true)?;
                self.remember_resolution(path, &candidate);
                Some(candidate)
            })
            .collect()
    }

    /// An assignment may name a formerly resolved binary of a bundle that is
    /// now missing. Only paths from assignments or recorded modules use this.
    fn unresolved_bundle_for(&self, path: &Path, format: PluginFormat) -> Option<PathBuf> {
        if format != PluginFormat::Vst3 {
            return None;
        }
        let key = path_key(path);
        let contents = key.parent()?.parent()?;
        if !contents.file_name()?.eq_ignore_ascii_case("Contents") {
            return None;
        }
        let bundle = contents.parent()?;
        if !is_bundle_path(bundle) {
            return None;
        }
        let imported = self
            .files
            .get(bundle)
            .is_some_and(|resolved| resolved.as_ref().is_none_or(|resolved| resolved == bundle));
        let discovered = self.bundles.get(bundle).is_some_and(Option::is_none)
            && self.folder_covers(bundle, format);
        (imported || discovered).then(|| bundle.to_path_buf())
    }
}

fn is_bundle_path(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("vst3") || extension.eq_ignore_ascii_case("vst")
    })
}

#[derive(Debug, Clone, PartialEq)]
enum ModuleState {
    Report(ModuleReport),
    Metadata(io::ErrorKind),
    Missing,
}

#[derive(Debug, Clone, PartialEq)]
struct ModuleRecord {
    path: PathBuf,
    format: PluginFormat,
    state: ModuleState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Lookup {
    Entry(String),
    Unsupported(usize),
    ProbeFailed(usize),
    Quarantined(usize),
    Missing,
}

/// The plugin library published in the service snapshot.
#[derive(Debug, Clone, Default)]
pub struct PluginLibrary {
    entries: BTreeMap<String, PluginEntry>,
    unsupported: Vec<PluginUnsupported>,
    probe_failures: Vec<PluginProbeFailure>,
    quarantined: Vec<PluginQuarantine>,
    scope: PluginScanScope,
    records: Arc<BTreeMap<PathBuf, ModuleRecord>>,
    classes: BTreeMap<String, Lookup>,
    module_fallbacks: BTreeMap<PathBuf, Lookup>,
    cache: Arc<ScanCache>,
    legacy_failures: Arc<Vec<(PathBuf, String)>>,
    /// Compatibility projection of the structured scan problems.
    pub failures: Vec<(PathBuf, String)>,
    pub roots: Vec<PathBuf>,
}

/// Equality compares the fields every projection is derived from: `project`
/// builds `entries`, `classes`, `module_fallbacks`, `unsupported`,
/// `probe_failures` and `quarantined` out of `scope`, `records`, `cache`
/// and the legacy failures, so equal libraries resolve assignments alike.
/// `ServiceContext::replace_plugins` keeps the old `Arc` on an equal
/// refresh, and the graph page keys its caches on that `Arc`'s identity —
/// a field that steered resolution without taking part here would let a
/// changed library keep its old `Arc`.
impl PartialEq for PluginLibrary {
    fn eq(&self, other: &Self) -> bool {
        self.scope == other.scope
            && (Arc::ptr_eq(&self.records, &other.records) || self.records == other.records)
            && (Arc::ptr_eq(&self.cache, &other.cache) || self.cache == other.cache)
            && self.failures == other.failures
            && self.roots == other.roots
    }
}

impl PluginLibrary {
    pub fn from_sandbox_report(report: SandboxReport) -> Self {
        let mut records = BTreeMap::new();
        for probed in report.descriptors {
            let path = probed.descriptor.path.clone();
            let record = records
                .entry(path_key(&path))
                .or_insert_with(|| ModuleRecord {
                    path: path.clone(),
                    format: probed.descriptor.format,
                    state: ModuleState::Report(ModuleReport::Probed(PluginProbeResult {
                        module: path,
                        classes: Vec::new(),
                    })),
                });
            if let ModuleState::Report(ModuleReport::Probed(result)) = &mut record.state {
                result.classes.push(PluginClassOutcome::Usable(probed));
            }
        }
        Self::project(
            PluginScanScope::default(),
            Arc::new(records),
            Arc::default(),
            Arc::new(
                report
                    .failures
                    .into_iter()
                    .map(|failure| (failure.path, failure.reason))
                    .collect(),
            ),
        )
    }

    pub fn get(&self, id: &str) -> Option<&PluginEntry> {
        match self.resolve_assignment(id) {
            PluginAvailability::Available(entry) => Some(entry),
            _ => None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn entries(&self) -> impl Iterator<Item = (&str, &PluginEntry)> {
        self.entries.iter().map(|(id, entry)| (id.as_str(), entry))
    }

    pub fn unsupported(&self) -> &[PluginUnsupported] {
        &self.unsupported
    }

    pub fn probe_failures(&self) -> &[PluginProbeFailure] {
        &self.probe_failures
    }

    pub fn quarantined(&self) -> &[PluginQuarantine] {
        &self.quarantined
    }

    pub fn scope(&self) -> &PluginScanScope {
        &self.scope
    }

    /// Lookup uses class results first, then module-level evidence from the
    /// worker. Assignments may predate the cache and still carry their path.
    pub fn resolve_assignment(&self, id: &str) -> PluginAvailability<'_> {
        if let Some(entry) = self.entries.get(id) {
            return PluginAvailability::Available(entry);
        }
        let Some((format, class, module)) = assignment_identity(id) else {
            return PluginAvailability::Unknown;
        };
        if self.scope.configured
            && !self.scope.contains(module, format)
            && self.scope.unresolved_bundle_for(module, format).is_none()
        {
            return PluginAvailability::OutOfScope;
        }
        let path = path_key(module);
        let module = self.scope.aliases.get(&path).unwrap_or(&path);
        let lookup = self
            .classes
            .get(&class_key(format, class, module))
            .or_else(|| self.module_fallbacks.get(module));
        match lookup {
            Some(Lookup::Entry(key)) => PluginAvailability::Available(&self.entries[key]),
            Some(Lookup::Unsupported(index)) => {
                PluginAvailability::Unsupported(&self.unsupported[*index])
            }
            Some(Lookup::ProbeFailed(index)) => {
                PluginAvailability::ProbeFailed(&self.probe_failures[*index])
            }
            Some(Lookup::Quarantined(index)) => {
                PluginAvailability::Quarantined(&self.quarantined[*index])
            }
            Some(Lookup::Missing) => PluginAvailability::Missing,
            None => PluginAvailability::Unknown,
        }
    }

    pub fn picker_rows(&self) -> Vec<(String, String)> {
        self.entries
            .iter()
            .map(|(id, entry)| {
                let descriptor = &entry.descriptor;
                (
                    id.clone(),
                    format!(
                        "{} · {} {}",
                        descriptor.name,
                        descriptor.format.label(),
                        descriptor.version
                    ),
                )
            })
            .collect()
    }

    /// Apply a scope change immediately using prior worker resolutions for
    /// retained imports. New imports are resolved by the next worker scan.
    pub(crate) fn with_scan_config(&self, config: &PluginScanConfig) -> Self {
        let mut scope = PluginScanScope::new(config);
        scope.retain_file_resolutions(&self.scope);
        let records = self
            .records
            .iter()
            .filter(|(_, record)| {
                self.scope.includes_record(record) && scope.includes_record(record)
            })
            .map(|(path, record)| (path.clone(), record.clone()))
            .collect();
        Self::project(
            scope,
            Arc::new(records),
            Arc::clone(&self.cache),
            Arc::clone(&self.legacy_failures),
        )
    }

    fn project(
        scope: PluginScanScope,
        records: Arc<BTreeMap<PathBuf, ModuleRecord>>,
        cache: Arc<ScanCache>,
        legacy_failures: Arc<Vec<(PathBuf, String)>>,
    ) -> Self {
        let mut library = Self {
            roots: scope.roots(),
            failures: legacy_failures.as_ref().clone(),
            scope,
            records,
            cache,
            legacy_failures,
            ..Self::default()
        };
        for record in Arc::clone(&library.records).values() {
            if !library.scope.includes_record(record) {
                continue;
            }
            match &record.state {
                ModuleState::Report(ModuleReport::Probed(result)) => {
                    for class in &result.classes {
                        library.project_class(class);
                    }
                }
                ModuleState::Report(ModuleReport::ProcessFailed(failure)) => {
                    let error = failure.error();
                    if failure.quarantines() {
                        library
                            .failures
                            .push((record.path.clone(), error.to_string()));
                        library.module_fallbacks.insert(
                            path_key(&record.path),
                            Lookup::Quarantined(library.quarantined.len()),
                        );
                        library.quarantined.push(PluginQuarantine {
                            module: record.path.clone(),
                            error,
                        });
                    } else {
                        library.project_module_failure(
                            &record.path,
                            PluginProbeFailureKind::Process(error),
                        );
                    }
                }
                ModuleState::Metadata(kind) => library
                    .project_module_failure(&record.path, PluginProbeFailureKind::Metadata(*kind)),
                ModuleState::Missing => {
                    library
                        .module_fallbacks
                        .insert(path_key(&record.path), Lookup::Missing);
                }
            }
        }
        library
    }

    fn project_class(&mut self, class: &PluginClassOutcome) {
        match class {
            PluginClassOutcome::Usable(probed) => {
                let descriptor = &probed.descriptor;
                let id = descriptor.stable_id();
                self.classes
                    .entry(class_key(
                        descriptor.format,
                        &descriptor.id,
                        &descriptor.path,
                    ))
                    .or_insert_with(|| Lookup::Entry(id.clone()));
                self.entries
                    .entry(id)
                    .or_insert_with(|| PluginEntry::from(probed));
            }
            PluginClassOutcome::Unsupported { identity, reason } => {
                self.index_class(identity, Lookup::Unsupported(self.unsupported.len()));
                self.failures
                    .push((identity.module.clone(), reason.to_string()));
                self.unsupported.push(PluginUnsupported {
                    identity: identity.clone(),
                    reason: reason.clone(),
                });
            }
            PluginClassOutcome::ProbeFailed { identity, kind } => {
                self.index_class(identity, Lookup::ProbeFailed(self.probe_failures.len()));
                self.failures
                    .push((identity.module.clone(), kind.to_string()));
                self.probe_failures.push(PluginProbeFailure {
                    module: identity.module.clone(),
                    kind: PluginProbeFailureKind::Class {
                        identity: identity.clone(),
                        kind: kind.clone(),
                    },
                });
            }
        }
    }

    fn index_class(&mut self, identity: &PluginClassIdentity, lookup: Lookup) {
        if let Some(id) = &identity.class_id {
            self.classes
                .entry(class_key(identity.format, id, &identity.module))
                .or_insert(lookup);
        } else {
            self.module_fallbacks
                .entry(path_key(&identity.module))
                .or_insert(lookup);
        }
    }

    fn project_module_failure(&mut self, path: &Path, kind: PluginProbeFailureKind) {
        let reason = match &kind {
            PluginProbeFailureKind::Process(error) => error.to_string(),
            PluginProbeFailureKind::Metadata(error) => io::Error::from(*error).to_string(),
            PluginProbeFailureKind::Class { kind, .. } => kind.to_string(),
        };
        self.failures.push((path.to_path_buf(), reason));
        self.module_fallbacks.insert(
            path_key(path),
            Lookup::ProbeFailed(self.probe_failures.len()),
        );
        self.probe_failures.push(PluginProbeFailure {
            module: path.to_path_buf(),
            kind,
        });
    }
}

fn class_key(format: PluginFormat, class: &str, path: &Path) -> String {
    format!("{}|{class}|{}", format.label(), path_key(path).display())
}

fn assignment_identity(id: &str) -> Option<(PluginFormat, &str, &Path)> {
    let (format, class_and_path) = id.split_once('|')?;
    // A plugin-provided class ID may contain `|`. Windows module paths cannot.
    #[cfg(windows)]
    let (class, path) = class_and_path.rsplit_once('|')?;
    #[cfg(not(windows))]
    let (class, path) = class_and_path.split_once('|')?;
    let format = match format {
        "CLAP" => PluginFormat::Clap,
        "VST3" => PluginFormat::Vst3,
        "VST2" => PluginFormat::Vst2,
        _ => return None,
    };
    if class.is_empty() || path.is_empty() {
        return None;
    }
    Some((format, class, Path::new(path)))
}

/// The project's stable plugin ID and optional saved state or factory preset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginAssignment {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_program: Option<u32>,
}

pub fn empty_library() -> Arc<PluginLibrary> {
    Arc::new(PluginLibrary::default())
}

#[path = "plugins/worker.rs"]
mod worker;
#[cfg(any(windows, test))]
pub(crate) use worker::restore_assigned_library;
pub(crate) use worker::{
    PluginScanMode, PluginScanOutcome, PluginScanRequest, restore_library, scan_plugins,
};
pub use worker::{run_forced_plugin_scan, run_sandbox_scan};

/// Library fixtures for the suites that classify a plugin's extra inputs
/// by bus role — one copy for `ui::ports`, the canvas, the matrix, the
/// inspector and the mixer (design 27 R-8).
#[cfg(test)]
pub(crate) mod test_support {
    use super::PluginLibrary;
    use crate::service::{GraphEdit, PluginAssignment, ServiceContext};
    use moiren_plugins::sandbox::{SandboxDescriptor, SandboxReport};
    use moiren_plugins::spec::{
        PluginAudioBus, PluginBusLayout, PluginBusRole, PluginDescriptor, PluginFormat,
    };

    /// A plugin library with one stereo entry whose extra inputs carry
    /// `roles` in declaration order; returns the library and the entry's
    /// stable id. The classifiers read the role alone — the format is
    /// incidental (real `Aux` inputs come from VST2, design 27 R-8).
    pub(crate) fn role_library(roles: &[PluginBusRole]) -> (PluginLibrary, String) {
        let descriptor = PluginDescriptor {
            format: PluginFormat::Clap,
            path: "/plugins/roles-fixture.clap".into(),
            id: "org.moiren.roles-fixture".into(),
            name: "Roles Fixture".into(),
            vendor: "Moiren".into(),
            version: "1.0".into(),
            input_channels: 2,
            output_channels: 2,
            is_synth: false,
            has_editor: false,
            categories: Vec::new(),
            buses: PluginBusLayout {
                aux_inputs: roles
                    .iter()
                    .enumerate()
                    .map(|(bus, role)| PluginAudioBus {
                        index: bus as u32,
                        name: format!("Aux {bus}"),
                        channels: 2,
                        role: *role,
                        default_active: true,
                    })
                    .collect(),
                aux_outputs: Vec::new(),
            },
        };
        let key = descriptor.stable_id();
        (
            crate::service::PluginLibrary::from_sandbox_report(SandboxReport {
                descriptors: vec![SandboxDescriptor {
                    descriptor,
                    parameters: Vec::new(),
                    latency_frames: 0,
                    presets: Vec::new(),
                }],
                failures: Vec::new(),
            }),
            key,
        )
    }

    /// A service context whose graph holds one Plugin node bound to a
    /// library entry with the given bus roles. `replace_plugins` is the
    /// only entry point that may swap the library: it also installs it
    /// into the graph domain the plugin edits read.
    pub(crate) fn plugin_with_roles(
        roles: &[PluginBusRole],
    ) -> (ServiceContext, moiren_core::graph::NodeId) {
        let (library, key) = role_library(roles);
        let mut context = ServiceContext::default();
        context.replace_plugins(library);
        context
            .graph
            .edit(GraphEdit::AddPluginNode {
                label: "FX".into(),
                channels: 2,
                assignment: PluginAssignment {
                    id: key,
                    preset: None,
                    preset_program: None,
                },
            })
            .unwrap();
        let node = context.graph.snapshot().graph.nodes().last().unwrap().id();
        (context, node)
    }
}

#[cfg(test)]
#[path = "plugins/tests.rs"]
mod tests;
