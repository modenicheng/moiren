//! Out-of-process plugin scanning.
//!
//! Loading a plugin can crash or hang the process. The candidate API probes
//! batches in the scanner child and splits crashed or timed-out batches until
//! it isolates each failing module. Reports use files so output printed by
//! plugins cannot corrupt the protocol.

use std::{
    collections::HashSet,
    fmt,
    fs::{self, OpenOptions},
    io::{self, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

pub use crate::spec::PluginSupportError;

use crate::{
    PluginInstance, instantiate,
    scan::{DiscoveryFailureKind, PluginCandidate, enumerate_candidate},
    scanner::EXPECTED_FAILURE_EXIT_CODE,
    spec::{PluginDescriptor, PluginError, PluginFormat, PluginParameterSpec, effect_bus_width},
};

/// Identity copied from enumeration before live probing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginClassIdentity {
    pub module: PathBuf,
    pub format: PluginFormat,
    /// `None` when discovery or enumeration failed before any class was known.
    pub class_id: Option<String>,
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub is_synth: bool,
    pub has_editor: bool,
    #[serde(default)]
    pub categories: Vec<String>,
}

/// Where the scan failed before a usable instance could be measured.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
pub enum ProbeFailureKind {
    #[error(transparent)]
    Discovery(DiscoveryFailureKind),
    #[error("{0}")]
    Enumeration(String),
    #[error("{0}")]
    Instantiation(String),
}

/// Result for one class in a plugin module.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PluginClassOutcome {
    Usable(SandboxDescriptor),
    Unsupported {
        identity: PluginClassIdentity,
        reason: PluginSupportError,
    },
    ProbeFailed {
        identity: PluginClassIdentity,
        kind: ProbeFailureKind,
    },
}

/// Structured probe result for one module (which may expose multiple classes).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginProbeResult {
    pub module: PathBuf,
    pub classes: Vec<PluginClassOutcome>,
}

/// A module result or a process-level failure requiring isolation/retry.
#[derive(Debug, Clone, PartialEq)]
pub enum ModuleProbeOutcome {
    Probed(PluginProbeResult),
    ProcessFailed {
        module: PathBuf,
        error: SandboxError,
    },
}

impl ModuleProbeOutcome {
    pub fn module(&self) -> &Path {
        match self {
            Self::Probed(result) => &result.module,
            Self::ProcessFailed { module, .. } => module,
        }
    }
}

fn module_probe_failure(candidate: &PluginCandidate, kind: ProbeFailureKind) -> PluginProbeResult {
    PluginProbeResult {
        module: candidate.path.clone(),
        classes: vec![PluginClassOutcome::ProbeFailed {
            identity: PluginClassIdentity {
                module: candidate.path.clone(),
                format: candidate.format,
                class_id: None,
                name: String::new(),
                vendor: String::new(),
                version: String::new(),
                is_synth: false,
                has_editor: false,
                categories: Vec::new(),
            },
            kind,
        }],
    }
}

/// Probe one candidate in the scanner subprocess. This executes plugin code
/// in the current process. Host callers should use
/// [`ScannerInvocation::probe_candidates`].
#[doc(hidden)]
pub fn probe_candidate(candidate: &PluginCandidate) -> PluginProbeResult {
    if let Some(failure) = &candidate.failure {
        return module_probe_failure(candidate, ProbeFailureKind::Discovery(failure.clone()));
    }
    match enumerate_candidate(candidate) {
        Ok(descriptors) if !descriptors.is_empty() => PluginProbeResult {
            module: candidate.path.clone(),
            classes: descriptors.into_iter().map(probe_class).collect(),
        },
        Ok(_) => module_probe_failure(
            candidate,
            ProbeFailureKind::Enumeration("module exposes no plugin classes".into()),
        ),
        Err(error) => {
            module_probe_failure(candidate, ProbeFailureKind::Enumeration(error.to_string()))
        }
    }
}

fn probe_class(descriptor: PluginDescriptor) -> PluginClassOutcome {
    let unsupported = |reason, descriptor: PluginDescriptor| PluginClassOutcome::Unsupported {
        identity: class_identity(descriptor),
        reason,
    };
    match instantiate(&descriptor, PROBE_SAMPLE_RATE, PROBE_MAX_BLOCK_FRAMES) {
        Ok(instance) => {
            let probed = merge_probe(descriptor, instance.as_ref());
            match probed.descriptor.effect_bus_width() {
                Ok(_) => PluginClassOutcome::Usable(probed),
                Err(reason) => unsupported(reason, probed.descriptor),
            }
        }
        Err(PluginError::NoAudioPorts { input, output }) => {
            let reason = effect_bus_width(input, output)
                .err()
                .unwrap_or(PluginSupportError::NoAudioPorts { input, output });
            unsupported(reason, descriptor)
        }
        Err(error) => PluginClassOutcome::ProbeFailed {
            identity: class_identity(descriptor),
            kind: ProbeFailureKind::Instantiation(error.to_string()),
        },
    }
}

fn class_identity(descriptor: PluginDescriptor) -> PluginClassIdentity {
    PluginClassIdentity {
        module: descriptor.path,
        format: descriptor.format,
        class_id: Some(descriptor.id),
        name: descriptor.name,
        vendor: descriptor.vendor,
        version: descriptor.version,
        is_synth: descriptor.is_synth,
        has_editor: descriptor.has_editor,
        categories: descriptor.categories,
    }
}

fn merge_probe(
    mut enumerated: PluginDescriptor,
    instance: &dyn PluginInstance,
) -> SandboxDescriptor {
    let live = instance.descriptor();
    enumerated.input_channels = live.input_channels;
    enumerated.output_channels = live.output_channels;
    enumerated.has_editor = live.has_editor;
    enumerated.buses = live.buses.clone();
    SandboxDescriptor {
        descriptor: enumerated,
        parameters: instance.parameters().to_vec(),
        latency_frames: instance.latency_frames(),
        presets: instance.preset_names(),
    }
}

/// The standalone scanner executable name used by sibling discovery.
pub fn scanner_binary_name() -> String {
    format!("moiren-plugin-scanner{}", std::env::consts::EXE_SUFFIX)
}

/// How long one scan root may take before the parent kills the child. A
/// healthy root enumerates and probes every plugin in well under this; a
/// plugin that deadlocks its factory or instantiation is the target.
pub const DEFAULT_ROOT_TIMEOUT: Duration = Duration::from_secs(30);
/// Default time budget for probing one candidate module.
pub const DEFAULT_FILE_TIMEOUT: Duration = Duration::from_secs(15);
/// Maximum module count sent to one scanner process before isolation fallback.
pub const DEFAULT_BATCH_SIZE: usize = 8;

/// The sample-rate/block-size pair the scanner probes instances at. The
/// collected parameter tables do not depend on either value; they only need
/// to match what a fresh instance reports, which they do by construction.
pub const PROBE_SAMPLE_RATE: f64 = 48_000.0;
pub const PROBE_MAX_BLOCK_FRAMES: u32 = 256;

/// One probed plugin: the scanned descriptor plus the tables only a live
/// instance can report. The probe ran in the scanner subprocess, so these
/// are guaranteed to match a fresh instance of the same binary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SandboxDescriptor {
    pub descriptor: PluginDescriptor,
    pub parameters: Vec<PluginParameterSpec>,
    pub latency_frames: u32,
    /// Factory preset names in selection order, as the live instance
    /// reports them. `default` keeps caches and reports written before
    /// preset collection loadable: an absent list reads as "none reported".
    #[serde(default)]
    pub presets: Vec<String>,
}

/// A per-path scan or probe failure, in the same shape the in-process
/// scanner's `ScanOutcome` collects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxFailure {
    pub path: PathBuf,
    pub reason: String,
}

/// Everything one sandboxed scan produced.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SandboxReport {
    pub descriptors: Vec<SandboxDescriptor>,
    pub failures: Vec<SandboxFailure>,
}

/// Why one sandboxed scanner run did not produce a report. Typed so callers
/// can distinguish "this plugin is broken" (per-path outcomes inside a
/// report) from "the sandbox itself failed" (this error).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxError {
    /// The scanner process could not be spawned.
    Spawn(String),
    /// The scanner exceeded its deadline and was killed.
    Timeout,
    /// The scanner exited non-zero without reporting a failure: it crashed,
    /// or one of the plugins it loaded took the process down with it. A
    /// diagnosed child failure maps to [`SandboxError::Failed`] instead.
    Crashed(Option<i32>),
    /// The scanner ran, diagnosed its own failure (a manifest, heartbeat or
    /// report file error), persisted the reason in the report path and
    /// exited with [`EXPECTED_FAILURE_EXIT_CODE`]. Distinct from
    /// [`SandboxError::Crashed`], where the child reports nothing.
    Failed(String),
    /// The scanner exited zero but its report could not be read or parsed.
    InvalidReport(String),
}

impl fmt::Display for SandboxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(error) => write!(f, "scanner process failed to start: {error}"),
            Self::Timeout => write!(f, "scanner exceeded its deadline and was killed"),
            Self::Crashed(code) => match code {
                Some(code) => write!(f, "scanner crashed (exit code {code})"),
                None => write!(f, "scanner crashed (no exit code)"),
            },
            Self::Failed(reason) => write!(f, "scanner failed: {reason}"),
            Self::InvalidReport(error) => write!(f, "scanner report unreadable: {error}"),
        }
    }
}

impl std::error::Error for SandboxError {}

/// How the parent runs the scanner: which executable, and one root's
/// deadline.
#[derive(Debug, Clone)]
pub struct SandboxConfig {
    pub scanner: PathBuf,
    pub timeout: Duration,
}

impl SandboxConfig {
    pub fn new(scanner: impl Into<PathBuf>, timeout: Duration) -> Self {
        Self {
            scanner: scanner.into(),
            timeout,
        }
    }

    /// Use the standalone scanner beside the running host binary. A missing
    /// scanner surfaces as a typed spawn failure when the caller starts it.
    pub fn discover() -> io::Result<Self> {
        let executable = std::env::current_exe()?;
        let scanner = executable
            .parent()
            .ok_or_else(|| io::Error::other("the host executable has no parent directory"))?
            .join(scanner_binary_name());
        Ok(Self::new(scanner, DEFAULT_ROOT_TIMEOUT))
    }
}

/// Live events from candidate probing, reported on the caller's thread.
pub enum ProbeProgress<'a> {
    Settled { count: usize, total: usize },
    Probing(Option<&'a Path>),
}

/// A scanner executable and its invocation mode for candidate probing.
#[derive(Debug, Clone)]
pub struct ScannerInvocation {
    config: SandboxConfig,
    hosted: bool,
}

impl ScannerInvocation {
    /// Launch an executable that handles the shared scanner mode argument
    /// before its normal startup.
    pub fn hosted(executable: impl Into<PathBuf>, timeout: Duration) -> Self {
        Self {
            config: SandboxConfig::new(executable, timeout),
            hosted: true,
        }
    }

    /// Probe candidates in input order, retaining the first spelling of each
    /// canonical module path. The deadline is capped at [`DEFAULT_FILE_TIMEOUT`]
    /// for each module. The batch size is clamped to `1..=DEFAULT_BATCH_SIZE`.
    /// Callbacks run on the caller's thread. Progress receives `(settled, total)`
    /// once per unique candidate. On cancellation the active child is killed and
    /// reaped, and only outcomes already settled are returned.
    pub fn probe_candidates(
        &self,
        candidates: &[PluginCandidate],
        batch_size: usize,
        cancelled: impl Fn() -> bool,
        mut progress: impl FnMut(usize, usize),
    ) -> Vec<ModuleProbeOutcome> {
        self.probe_candidates_with_activity(candidates, batch_size, cancelled, |update| {
            if let ProbeProgress::Settled { count, total } = update {
                progress(count, total);
            }
        })
    }

    /// Also report the module the child is currently probing. `None` means
    /// the child is between batches or writing its report. A retry can revisit
    /// a module without advancing the settled count.
    pub fn probe_candidates_with_activity(
        &self,
        candidates: &[PluginCandidate],
        batch_size: usize,
        cancelled: impl Fn() -> bool,
        mut progress: impl FnMut(ProbeProgress<'_>),
    ) -> Vec<ModuleProbeOutcome> {
        probe_candidates(candidates, self, batch_size, cancelled, &mut progress)
    }
}

impl From<SandboxConfig> for ScannerInvocation {
    fn from(config: SandboxConfig) -> Self {
        Self {
            config,
            hosted: false,
        }
    }
}

/// Test convenience surface for [`ScannerInvocation::probe_candidates`]:
/// integration tests drive the standalone scanner through this free
/// function. Hosts and new callers must use
/// [`ScannerInvocation::probe_candidates`] directly.
#[doc(hidden)]
pub fn probe_candidates_sandboxed(
    candidates: &[PluginCandidate],
    config: &SandboxConfig,
    batch_size: usize,
    cancelled: impl Fn() -> bool,
    progress: impl FnMut(usize, usize),
) -> Vec<ModuleProbeOutcome> {
    ScannerInvocation::from(config.clone())
        .probe_candidates(candidates, batch_size, cancelled, progress)
}

fn probe_candidates(
    candidates: &[PluginCandidate],
    scanner: &ScannerInvocation,
    batch_size: usize,
    cancelled: impl Fn() -> bool,
    progress: &mut impl FnMut(ProbeProgress<'_>),
) -> Vec<ModuleProbeOutcome> {
    let mut seen = HashSet::new();
    let mut unique = Vec::new();
    for candidate in candidates {
        if cancelled() {
            return Vec::new();
        }
        let key = fs::canonicalize(&candidate.path).unwrap_or_else(|_| candidate.path.clone());
        if seen.insert(key) {
            unique.push(candidate.clone());
        }
    }
    let total = unique.len();
    let mut outcomes = Vec::with_capacity(total);
    let batch_size = batch_size.clamp(1, DEFAULT_BATCH_SIZE);
    // Keep discovery failures in input order and settle them without launching
    // a scanner. Push the right half first so the left half is probed first.
    for initial in unique.chunks(batch_size) {
        let mut pending = vec![initial];
        while let Some(batch) = pending.pop() {
            if cancelled() {
                return outcomes;
            }
            if let Some(index) = batch
                .iter()
                .position(|candidate| candidate.failure.is_some())
            {
                let (before, rest) = batch.split_at(index);
                let (failed, after) = rest.split_at(1);
                if !after.is_empty() {
                    pending.push(after);
                }
                if !before.is_empty() {
                    pending.push(failed);
                    pending.push(before);
                    continue;
                }
                let candidate = &failed[0];
                let failure = candidate.failure.clone().expect("discovery failure");
                outcomes.push(ModuleProbeOutcome::Probed(module_probe_failure(
                    candidate,
                    ProbeFailureKind::Discovery(failure),
                )));
                progress(ProbeProgress::Settled {
                    count: outcomes.len(),
                    total,
                });
                continue;
            }
            let result = run_batch(batch, scanner, &cancelled, |index| {
                progress(ProbeProgress::Probing(
                    index
                        .and_then(|index| batch.get(index))
                        .map(|candidate| candidate.path.as_path()),
                ));
            });
            progress(ProbeProgress::Probing(None));
            let settled = match result {
                Ok(Some(results)) => results
                    .into_iter()
                    .map(ModuleProbeOutcome::Probed)
                    .collect::<Vec<_>>(),
                Ok(None) => return outcomes,
                Err(SandboxError::Timeout | SandboxError::Crashed(_)) if batch.len() > 1 => {
                    let (left, right) = batch.split_at(batch.len() / 2);
                    pending.push(right);
                    pending.push(left);
                    continue;
                }
                Err(error) => batch
                    .iter()
                    .map(|candidate| ModuleProbeOutcome::ProcessFailed {
                        module: candidate.path.clone(),
                        error: error.clone(),
                    })
                    .collect(),
            };
            for outcome in settled {
                if cancelled() {
                    return outcomes;
                }
                outcomes.push(outcome);
                progress(ProbeProgress::Settled {
                    count: outcomes.len(),
                    total,
                });
            }
        }
    }
    outcomes
}

fn run_batch(
    candidates: &[PluginCandidate],
    scanner: &ScannerInvocation,
    cancelled: impl Fn() -> bool,
    mut activity: impl FnMut(Option<usize>),
) -> Result<Option<Vec<PluginProbeResult>>, SandboxError> {
    let manifest = TempPath(unique_report_path());
    let report = TempPath(unique_report_path());
    let progress = TempPath(unique_report_path());
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&manifest.0)
        .map_err(|error| SandboxError::Spawn(error.to_string()))?;
    serde_json::to_writer(file, candidates)
        .map_err(|error| SandboxError::Spawn(error.to_string()))?;
    let mut command = scanner_command(&scanner.config);
    if scanner.hosted {
        command.arg(crate::scanner::HOST_MODE_ARG);
    }
    command
        .arg("--probe-files")
        .arg(&manifest.0)
        .arg(&report.0)
        .arg(&progress.0);
    let timeout = scanner.config.timeout.min(DEFAULT_FILE_TIMEOUT);
    if !run_scanner(
        &mut command,
        timeout,
        cancelled,
        Some(&progress.0),
        &report.0,
        |started| {
            activity(
                usize::try_from(started - 1)
                    .ok()
                    .filter(|&index| index < candidates.len()),
            );
        },
    )? {
        return Ok(None);
    }
    let results: Vec<PluginProbeResult> = read_report(&report.0)?;
    if results.len() != candidates.len()
        || results
            .iter()
            .zip(candidates)
            .any(|(result, candidate)| result.module != candidate.path)
    {
        return Err(SandboxError::InvalidReport(
            "module results do not match the manifest".into(),
        ));
    }
    Ok(Some(results))
}

fn scanner_command(config: &SandboxConfig) -> Command {
    let mut command = Command::new(&config.scanner);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn run_scanner(
    command: &mut Command,
    timeout: Duration,
    cancelled: impl Fn() -> bool,
    progress: Option<&Path>,
    report: &Path,
    mut heartbeat: impl FnMut(u64),
) -> Result<bool, SandboxError> {
    if cancelled() {
        return Ok(false);
    }
    let mut child = command
        .spawn()
        .map_err(|error| SandboxError::Spawn(error.to_string()))?;
    let mut last_progress = Instant::now();
    let mut observed = 0;
    let outcome = loop {
        if cancelled() {
            break Ok(false);
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(true),
            Ok(Some(status)) => return Err(child_exit_error(status.code(), report)),
            Ok(None) => {}
            Err(error) => break Err(SandboxError::Spawn(error.to_string())),
        }
        if let Some(path) = progress
            && let Ok(metadata) = fs::metadata(path)
            && metadata.len() > observed
        {
            observed = metadata.len();
            heartbeat(observed);
            last_progress = Instant::now();
        }
        let remaining = timeout.saturating_sub(last_progress.elapsed());
        if remaining.is_zero() {
            break Err(SandboxError::Timeout);
        }
        std::thread::sleep(remaining.min(Duration::from_millis(10)));
    };
    let _ = child.kill();
    let _ = child.wait();
    outcome
}

/// Map a scanner exit to its sandbox error. An exit with
/// [`EXPECTED_FAILURE_EXIT_CODE`] is a diagnosed failure whose reason the
/// child persisted in the report path, so it maps to [`SandboxError::Failed`]
/// and never bisects. Any other non-zero exit stays a crash; a missing or
/// unparsable diagnostic falls back to the crash mapping so a lost record
/// cannot soften a dead child.
fn child_exit_error(code: Option<i32>, report: &Path) -> SandboxError {
    if code == Some(EXPECTED_FAILURE_EXIT_CODE)
        && let Some(error) = read_scanner_failure(report)
    {
        return error;
    }
    SandboxError::Crashed(code)
}

/// The failure record a scanner child persists in the report path when it
/// exits with [`EXPECTED_FAILURE_EXIT_CODE`]. Kept apart from the probe
/// results so a success report can never be mistaken for a failure.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ScannerFailure {
    pub(crate) error: String,
}

/// Read the failure record a child persisted in the report path. `None` when
/// the file is missing or is not a failure record.
fn read_scanner_failure(report: &Path) -> Option<SandboxError> {
    let file = fs::File::open(report).ok()?;
    let failure: ScannerFailure = serde_json::from_reader(BufReader::new(file)).ok()?;
    Some(SandboxError::Failed(failure.error))
}

fn read_report<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, SandboxError> {
    let file =
        fs::File::open(path).map_err(|error| SandboxError::InvalidReport(error.to_string()))?;
    serde_json::from_reader(BufReader::new(file))
        .map_err(|error| SandboxError::InvalidReport(error.to_string()))
}

struct TempPath(PathBuf);

impl Drop for TempPath {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// A collision-free report path in the system temp directory. The parent
/// owns the name and deletes the file after reading; a leftover from a
/// killed run is inert garbage the OS temp policy reaps.
fn unique_report_path() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let serial = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "moiren-plugin-scan-{}-{serial}.json",
        std::process::id()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_merges_only_live_capability_fields() {
        use crate::PluginProcessAudio;
        use crate::spec::{
            PluginAudioBus, PluginBusLayout, PluginBusRole, PluginParamEvent, PluginProcessError,
        };

        struct LiveInstance(PluginDescriptor);
        impl PluginInstance for LiveInstance {
            fn descriptor(&self) -> &PluginDescriptor {
                &self.0
            }
            fn parameters(&self) -> &[PluginParameterSpec] {
                &[]
            }
            fn latency_frames(&self) -> u32 {
                12
            }
            fn preset_names(&self) -> Vec<String> {
                vec!["Live preset".into()]
            }
            fn process(
                &mut self,
                _: PluginProcessAudio<'_, '_>,
                _: &[PluginParamEvent],
            ) -> Result<(), PluginProcessError> {
                unreachable!("probe must never run the audio callback")
            }
        }

        let enumerated = PluginDescriptor {
            format: PluginFormat::Vst3,
            path: PathBuf::from("enumerated.vst3"),
            id: "class-id".into(),
            name: "Factory name".into(),
            vendor: "Factory vendor".into(),
            version: "1".into(),
            input_channels: 2,
            output_channels: 2,
            is_synth: true,
            has_editor: false,
            categories: vec!["Fx".into(), "EQ".into()],
            buses: PluginBusLayout {
                aux_inputs: vec![PluginAudioBus {
                    index: 9,
                    name: "Enumerated sidechain".into(),
                    channels: 2,
                    role: PluginBusRole::Sidechain,
                    default_active: false,
                }],
                aux_outputs: Vec::new(),
            },
        };
        let live_buses = PluginBusLayout {
            aux_inputs: vec![PluginAudioBus {
                index: 1,
                name: "Live sidechain".into(),
                channels: 1,
                role: PluginBusRole::Sidechain,
                default_active: true,
            }],
            aux_outputs: Vec::new(),
        };
        let live = LiveInstance(PluginDescriptor {
            format: PluginFormat::Clap,
            path: PathBuf::from("live.clap"),
            id: "live".into(),
            name: "Live".into(),
            vendor: String::new(),
            version: String::new(),
            input_channels: 4,
            output_channels: 4,
            is_synth: false,
            has_editor: true,
            categories: vec!["Other".into()],
            buses: live_buses.clone(),
        });
        let probed = merge_probe(enumerated.clone(), &live);
        assert_eq!(
            probed.descriptor,
            PluginDescriptor {
                input_channels: 4,
                output_channels: 4,
                has_editor: true,
                buses: live_buses,
                ..enumerated
            }
        );
        assert_eq!(probed.latency_frames, 12);
        assert_eq!(probed.presets, ["Live preset"]);
    }

    #[test]
    fn report_round_trips_through_json() {
        let report = SandboxReport {
            descriptors: vec![SandboxDescriptor {
                descriptor: PluginDescriptor {
                    format: crate::spec::PluginFormat::Clap,
                    path: PathBuf::from("/plugins/gain.clap"),
                    id: "org.example.gain".into(),
                    name: "Gain".into(),
                    vendor: "Example".into(),
                    version: "1.0".into(),
                    input_channels: 2,
                    output_channels: 2,
                    is_synth: false,
                    has_editor: false,
                    categories: Vec::new(),
                    buses: crate::spec::PluginBusLayout::default(),
                },
                parameters: vec![PluginParameterSpec {
                    id: 7,
                    name: "Gain".into(),
                    min: 0.0,
                    max: 1.0,
                    default: 0.5,
                    automatable: true,
                    stepped: false,
                }],
                latency_frames: 0,
                presets: vec!["Default".into(), "Loud".into()],
            }],
            failures: vec![SandboxFailure {
                path: PathBuf::from("/plugins/broken.clap"),
                reason: "plugin module failed to load".into(),
            }],
        };
        let bytes = serde_json::to_vec(&report).unwrap();
        assert_eq!(
            serde_json::from_slice::<SandboxReport>(&bytes).unwrap(),
            report
        );
    }

    #[test]
    fn report_paths_are_unique_per_call() {
        assert_ne!(unique_report_path(), unique_report_path());
    }

    #[test]
    fn scanner_exit_four_maps_to_the_structured_failure_only_with_a_record() {
        let record = TempPath(unique_report_path());
        fs::write(&record.0, br#"{"error":"manifest unreadable"}"#).unwrap();
        let four = Some(EXPECTED_FAILURE_EXIT_CODE);
        assert_eq!(
            child_exit_error(four, &record.0),
            SandboxError::Failed("manifest unreadable".into())
        );
        // A lost diagnostic must not read as a structured failure.
        assert_eq!(
            child_exit_error(four, &unique_report_path()),
            SandboxError::Crashed(Some(4))
        );
        // Crashes keep the crash mapping regardless of any persisted record.
        assert_eq!(
            child_exit_error(Some(0x5C), &record.0),
            SandboxError::Crashed(Some(0x5C))
        );
        assert_eq!(
            child_exit_error(None, &record.0),
            SandboxError::Crashed(None)
        );
    }

    #[test]
    fn reports_written_before_preset_collection_load_with_an_empty_list() {
        // A cache or report predating the presets field carries no `presets`
        // key; it must read as "none reported", not fail the load.
        let mut entry = serde_json::to_value(SandboxDescriptor {
            descriptor: PluginDescriptor {
                format: crate::spec::PluginFormat::Clap,
                path: PathBuf::from("/plugins/gain.clap"),
                id: "org.example.gain".into(),
                name: "Gain".into(),
                vendor: "Example".into(),
                version: "1.0".into(),
                input_channels: 2,
                output_channels: 2,
                is_synth: false,
                has_editor: false,
                categories: Vec::new(),
                buses: crate::spec::PluginBusLayout::default(),
            },
            parameters: Vec::new(),
            latency_frames: 0,
            presets: Vec::new(),
        })
        .unwrap();
        entry
            .as_object_mut()
            .expect("object entry")
            .remove("presets");
        let report: SandboxReport = serde_json::from_value(serde_json::json!({
            "descriptors": [entry],
            "failures": [],
        }))
        .expect("old report loads");
        assert!(report.descriptors[0].presets.is_empty());
    }
}
