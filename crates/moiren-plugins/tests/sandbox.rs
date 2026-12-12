//! Sandbox acceptance tests: the parent-side out-of-process scan against the
//! real scanner binary. Gated off Miri for the same reason as the runtime
//! plugin suite — spawning processes and (for the fixture test) compiling a
//! native cdylib are outside Miri's process model.
#![cfg(not(miri))]

use std::{
    cell::Cell,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use moiren_plugins::{
    PluginSupportError,
    sandbox::{
        DEFAULT_BATCH_SIZE, ModuleProbeOutcome, PluginClassOutcome, ProbeFailureKind,
        ProbeProgress, SandboxConfig, SandboxError, ScannerInvocation, probe_candidates_sandboxed,
    },
    scan::{DiscoveryFailureKind, PluginCandidate, discover_candidates, resolve_candidate},
};

/// Serializes the tests that flip the scanner's environment hooks: the hooks
/// are process-global and cargo runs #[test]s in parallel threads.
static ENV_HOOK: Mutex<()> = Mutex::new(());

/// SAFETY: every set_var/remove_var on these names happens under
/// `ENV_HOOK`, so no parallel test observes a half-configured hook.
fn set_hook(name: &str, value: Option<&Path>) {
    unsafe {
        match value {
            Some(value) => std::env::set_var(name, value),
            None => std::env::remove_var(name),
        }
    }
}

/// The scanner binary cargo built for this test run.
fn scanner_config() -> SandboxConfig {
    SandboxConfig::new(
        env!("CARGO_BIN_EXE_moiren-plugin-scanner"),
        Duration::from_secs(60),
    )
}

/// A unique-per-test directory root that exists but scans empty.
fn empty_root(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("sandbox-empty-{tag}"));
    std::fs::create_dir_all(&dir).expect("empty root");
    dir
}

/// Build the gain fixture once and expose a dedicated scan root containing
/// only its CLAP alias, so the sandboxed scan reports exactly one candidate.
fn fixture_root() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
        // The shared runner may have cleaned the tmpdir since this process
        // started; recreate it before the fixture lands.
        std::fs::create_dir_all(&tmp).expect("tmpdir must be creatable");
        let binary = tmp.join(format!(
            "moiren_test_gain.{}",
            std::env::consts::DLL_EXTENSION
        ));
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/gain_plugin.rs");
        let status = Command::new("rustc")
            .args(["--edition", "2024", "--crate-type", "cdylib", "-O"])
            .arg(&source)
            .args(["-o", binary.to_str().expect("utf-8 tmpdir")])
            .status()
            .expect("rustc must be available to build the fixture");
        assert!(status.success(), "fixture compilation failed");
        let root = tmp.join("sandbox-fixture-root");
        std::fs::create_dir_all(&root).expect("fixture root");
        std::fs::copy(&binary, root.join("moiren_test_gain.clap")).expect("alias copy");
        root
    })
}

#[test]
fn empty_root_reports_an_empty_report() {
    let candidates = discover_candidates(&[empty_root("empty")], true);
    assert!(candidates.is_empty());
    let outcomes = ScannerInvocation::from(scanner_config()).probe_candidates(
        &candidates,
        DEFAULT_BATCH_SIZE,
        || false,
        |_, _| {},
    );
    assert!(outcomes.is_empty());
}

#[test]
fn fixture_root_reports_its_probed_parameter_table() {
    let candidates = discover_candidates(&[fixture_root().to_path_buf()], true);
    assert_eq!(candidates.len(), 1, "one CLAP candidate");
    let outcomes = ScannerInvocation::from(scanner_config()).probe_candidates(
        &candidates,
        DEFAULT_BATCH_SIZE,
        || false,
        |_, _| {},
    );
    let [ModuleProbeOutcome::Probed(result)] = outcomes.as_slice() else {
        panic!("expected one probed module, got {outcomes:?}");
    };
    let [PluginClassOutcome::Usable(probed)] = result.classes.as_slice() else {
        panic!("expected one usable class, got {:?}", result.classes);
    };
    assert_eq!(probed.descriptor.format.label(), "CLAP");
    assert_eq!(probed.descriptor.id, "org.moiren.test.gain");
    // The probe ran a live instance in the child: the parameter table is
    // present and reports the fixture's gain shape.
    assert_eq!(probed.parameters.len(), 1);
    assert_eq!(probed.parameters[0].name, "Gain");
    assert_eq!(probed.parameters[0].default, 1.0);
}

#[test]
fn hung_scanner_is_killed_and_mapped_to_the_timeout_error() {
    let _guard = ENV_HOOK.lock().unwrap_or_else(|p| p.into_inner());
    let root = CandidateRoot::new("hang");
    let bad = fixture_candidate(&root.0, "hanging.clap");
    set_hook("MOIREN_SCANNER_TEST_HANG", Some(&bad.path));
    let config = SandboxConfig::new(
        env!("CARGO_BIN_EXE_moiren-plugin-scanner"),
        Duration::from_millis(300),
    );
    let outcomes = ScannerInvocation::from(config).probe_candidates(
        std::slice::from_ref(&bad),
        DEFAULT_BATCH_SIZE,
        || false,
        |_, _| {},
    );
    set_hook("MOIREN_SCANNER_TEST_HANG", None);
    assert_eq!(
        outcomes,
        [ModuleProbeOutcome::ProcessFailed {
            module: bad.path,
            error: SandboxError::Timeout,
        }],
        "the hung scanner must time out"
    );
}

#[test]
fn crashed_scanner_maps_to_the_typed_crash_error() {
    let _guard = ENV_HOOK.lock().unwrap_or_else(|p| p.into_inner());
    let root = CandidateRoot::new("crash");
    let bad = fixture_candidate(&root.0, "broken.clap");
    set_hook("MOIREN_SCANNER_TEST_CRASH", Some(&bad.path));
    let outcomes = ScannerInvocation::from(scanner_config()).probe_candidates(
        std::slice::from_ref(&bad),
        DEFAULT_BATCH_SIZE,
        || false,
        |_, _| {},
    );
    set_hook("MOIREN_SCANNER_TEST_CRASH", None);
    // One-byte code: POSIX truncates exit statuses to the low 8 bits, so
    // the constant reads identically on every platform.
    assert_eq!(
        outcomes,
        [ModuleProbeOutcome::ProcessFailed {
            module: bad.path,
            error: SandboxError::Crashed(Some(0x5C)),
        }],
        "the crashing scanner must not report"
    );
}

/// Keep candidate artifacts out of the shared Cargo fixture scan root.
struct CandidateRoot(PathBuf);

impl CandidateRoot {
    fn new(tag: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("moiren-sandbox-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for CandidateRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fixture_candidate(root: &Path, name: &str) -> PluginCandidate {
    let path = root.join(name);
    std::fs::copy(fixture_root().join("moiren_test_gain.clap"), &path).unwrap();
    resolve_candidate(&path, false).unwrap()
}

fn assert_usable(outcome: &ModuleProbeOutcome, module: &Path) {
    let ModuleProbeOutcome::Probed(result) = outcome else {
        panic!("expected a healthy module, got {outcome:?}");
    };
    assert_eq!(result.module, module);
    assert!(matches!(
        result.classes.as_slice(),
        [PluginClassOutcome::Usable(_)]
    ));
}

#[test]
fn candidate_probe_bisects_crashed_file_and_keeps_healthy_modules() {
    assert_bisects(
        "bisect-crash",
        "MOIREN_SCANNER_TEST_CRASH",
        SandboxError::Crashed(Some(0x5C)),
    );
}

#[test]
fn candidate_probe_bisects_timed_out_file_and_keeps_healthy_modules() {
    assert_bisects(
        "bisect-timeout",
        "MOIREN_SCANNER_TEST_HANG",
        SandboxError::Timeout,
    );
}

fn assert_bisects(tag: &str, hook: &str, error: SandboxError) {
    let _guard = ENV_HOOK.lock().unwrap_or_else(|p| p.into_inner());
    let root = CandidateRoot::new(tag);
    let first = fixture_candidate(&root.0, "first.clap");
    let bad = fixture_candidate(&root.0, "broken.clap");
    let last = fixture_candidate(&root.0, "last.clap");
    let mut progress = Vec::new();
    set_hook(hook, Some(&bad.path));
    let config = SandboxConfig::new(
        env!("CARGO_BIN_EXE_moiren-plugin-scanner"),
        Duration::from_millis(500),
    );
    let report = probe_candidates_sandboxed(
        &[first.clone(), bad.clone(), first.clone(), last.clone()],
        &config,
        DEFAULT_BATCH_SIZE,
        || false,
        |done, total| progress.push((done, total)),
    );
    set_hook(hook, None);
    assert_eq!(report.len(), 3);
    assert_eq!(progress, [(1, 3), (2, 3), (3, 3)]);
    assert_usable(&report[0], &first.path);
    assert_eq!(
        report[1],
        ModuleProbeOutcome::ProcessFailed {
            module: bad.path,
            error
        }
    );
    assert_usable(&report[2], &last.path);
}

#[test]
fn candidate_probe_scans_all_batches_beyond_512_modules() {
    let root = CandidateRoot::new("large-library");
    let nested = root.0.join("vendor").join("effects").join("dynamics");
    std::fs::create_dir_all(&nested).unwrap();
    let total = 513;
    for index in 0..total {
        let directory = if index < 512 { &root.0 } else { &nested };
        let path = directory.join(format!("module-{index}.clap"));
        std::fs::write(path, b"not a plugin binary").unwrap();
    }
    let candidates = discover_candidates(std::slice::from_ref(&root.0), false);
    assert_eq!(candidates.len(), total);
    let mut progress = Vec::new();
    let outcomes = probe_candidates_sandboxed(
        &candidates,
        &scanner_config(),
        DEFAULT_BATCH_SIZE,
        || false,
        |done, total| progress.push((done, total)),
    );
    assert_eq!(
        progress,
        (1..=total).map(|done| (done, total)).collect::<Vec<_>>()
    );
    assert_eq!(outcomes.len(), total);
    for (outcome, candidate) in outcomes.into_iter().zip(candidates) {
        let ModuleProbeOutcome::Probed(report) = outcome else {
            panic!(
                "the scanner did not report on {}: {outcome:?}",
                candidate.path.display()
            );
        };
        assert_eq!(report.module, candidate.path);
        assert!(matches!(
            report.classes.as_slice(),
            [PluginClassOutcome::ProbeFailed {
                kind: ProbeFailureKind::Enumeration(_),
                ..
            }]
        ));
    }
}

#[test]
fn candidate_probe_stops_settling_after_progress_cancels() {
    let root = CandidateRoot::new("cancel-progress");
    let candidates = [
        fixture_candidate(&root.0, "first.clap"),
        fixture_candidate(&root.0, "second.clap"),
    ];
    let cancelled = AtomicBool::new(false);
    let mut progress = Vec::new();
    let outcomes = probe_candidates_sandboxed(
        &candidates,
        &scanner_config(),
        DEFAULT_BATCH_SIZE,
        || cancelled.load(Ordering::Relaxed),
        |done, total| {
            progress.push((done, total));
            cancelled.store(true, Ordering::Relaxed);
        },
    );
    assert_eq!(outcomes.len(), 1);
    assert_eq!(progress, [(1, 2)]);
}

#[test]
fn candidate_probe_cancels_while_scanner_is_running() {
    let _guard = ENV_HOOK.lock().unwrap_or_else(|p| p.into_inner());
    let root = CandidateRoot::new("cancel-wait");
    let bad = fixture_candidate(&root.0, "hanging.clap");
    set_hook("MOIREN_SCANNER_TEST_HANG", Some(&bad.path));

    let seen = Cell::new(false);
    let started = Instant::now();
    let outcomes = ScannerInvocation::from(scanner_config()).probe_candidates_with_activity(
        std::slice::from_ref(&bad),
        DEFAULT_BATCH_SIZE,
        || seen.get() || started.elapsed() > Duration::from_secs(5),
        |event| match event {
            ProbeProgress::Probing(Some(path)) => {
                assert_eq!(path, bad.path);
                seen.set(true);
            }
            ProbeProgress::Probing(None) => {}
            ProbeProgress::Settled { .. } => panic!("cancelled module cannot be settled"),
        },
    );
    assert!(
        seen.get(),
        "the hung module should be visible before settling"
    );
    set_hook("MOIREN_SCANNER_TEST_HANG", None);
    assert!(outcomes.is_empty());
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn candidate_probe_reports_each_class_with_measured_width() {
    let root = CandidateRoot::new("multi-class");
    let binary = root.0.join("multi.clap");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/gain_plugin.rs");
    let status = Command::new("rustc")
        .args([
            "--edition",
            "2024",
            "--crate-type",
            "cdylib",
            "-O",
            "--cfg",
            "scanner_multi_class",
        ])
        .arg(source)
        .arg("-o")
        .arg(&binary)
        .status()
        .unwrap();
    assert!(status.success());
    let candidate = resolve_candidate(&binary, false).unwrap();
    let outcomes = probe_candidates_sandboxed(
        &[candidate],
        &scanner_config(),
        DEFAULT_BATCH_SIZE,
        || false,
        |_, _| {},
    );
    let [ModuleProbeOutcome::Probed(result)] = outcomes.as_slice() else {
        panic!("expected one module result, got {outcomes:?}");
    };
    assert_eq!(result.module, binary);
    let [
        PluginClassOutcome::Usable(gain),
        PluginClassOutcome::Unsupported {
            identity: unsupported,
            reason,
        },
        PluginClassOutcome::ProbeFailed {
            identity: failed,
            kind: ProbeFailureKind::Instantiation(_),
        },
    ] = result.classes.as_slice()
    else {
        panic!(
            "expected three independent class outcomes, got {:?}",
            result.classes
        );
    };
    assert_eq!(gain.descriptor.id, "org.moiren.test.gain");
    assert_eq!(gain.descriptor.effect_bus_width().unwrap().get(), 1);
    assert_eq!(gain.parameters[0].name, "Gain");
    assert_eq!(gain.latency_frames, 3);
    assert_eq!(
        unsupported.class_id.as_deref(),
        Some("org.moiren.test.no-input")
    );
    assert!(unsupported.is_synth);
    assert_eq!(
        *reason,
        PluginSupportError::NoAudioPorts {
            input: 0,
            output: 1
        }
    );
    assert_eq!(
        failed.class_id.as_deref(),
        Some("org.moiren.test.init-failure")
    );
}

#[test]
fn discovery_failure_settles_without_a_scanner() {
    let root = CandidateRoot::new("discovery-failure");
    let bundle = root.0.join("missing.vst3");
    std::fs::create_dir_all(&bundle).unwrap();
    let candidate = resolve_candidate(&bundle, false).unwrap();
    let config = SandboxConfig::new(bundle.join("missing-scanner"), Duration::ZERO);
    let outcomes = probe_candidates_sandboxed(
        &[candidate],
        &config,
        DEFAULT_BATCH_SIZE,
        || false,
        |_, _| {},
    );
    let [ModuleProbeOutcome::Probed(result)] = outcomes.as_slice() else {
        panic!("expected discovery failure, got {outcomes:?}");
    };
    assert_eq!(result.module, bundle);
    assert!(
        matches!(result.classes.as_slice(), [PluginClassOutcome::ProbeFailed {
        identity,
        kind: ProbeFailureKind::Discovery(DiscoveryFailureKind::MissingPlatformBinary),
    }] if identity.class_id.is_none())
    );
}

#[test]
fn scanner_reports_expected_failures_with_a_dedicated_exit_code() {
    // A diagnosed failure (unreadable manifest) persists its reason in the
    // report path and exits with the dedicated code; the parent can then
    // tell it apart from any crash without trusting stderr, which the
    // sandbox keeps muted so plugin output cannot corrupt the protocol.
    let report = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("sandbox-expected-failure.json");
    // The shared runner may have cleaned the tmpdir since this process
    // started; recreate it before the report lands.
    std::fs::create_dir_all(report.parent().expect("tmpdir has a parent"))
        .expect("tmpdir must be creatable");
    let _ = std::fs::remove_file(&report);
    let status = Command::new(env!("CARGO_BIN_EXE_moiren-plugin-scanner"))
        .arg("--probe-files")
        .arg("missing-manifest.json")
        .arg(&report)
        .status()
        .unwrap();
    assert_eq!(
        status.code(),
        Some(moiren_plugins::scanner::EXPECTED_FAILURE_EXIT_CODE),
        "a diagnosed failure exits with the expected-failure code"
    );
    let failure: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&report).unwrap()).unwrap();
    assert!(
        failure["error"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty()),
        "the child persists the failure reason: {failure}"
    );
}

#[test]
fn scanner_crashes_are_distinct_from_expected_failures() {
    let _guard = ENV_HOOK.lock().unwrap_or_else(|p| p.into_inner());
    let root = CandidateRoot::new("exit-code-distinct");
    let bad = fixture_candidate(&root.0, "broken.clap");
    let manifest = root.0.join("manifest.json");
    serde_json::to_writer(
        std::fs::File::create(&manifest).unwrap(),
        std::slice::from_ref(&bad),
    )
    .unwrap();
    let report = root.0.join("crash-report.json");
    set_hook("MOIREN_SCANNER_TEST_CRASH", Some(&bad.path));
    let status = Command::new(env!("CARGO_BIN_EXE_moiren-plugin-scanner"))
        .arg("--probe-files")
        .arg(&manifest)
        .arg(&report)
        .status()
        .unwrap();
    set_hook("MOIREN_SCANNER_TEST_CRASH", None);
    // One-byte code: POSIX truncates exit statuses to the low 8 bits.
    assert_eq!(status.code(), Some(0x5C));
    assert_ne!(
        status.code(),
        Some(moiren_plugins::scanner::EXPECTED_FAILURE_EXIT_CODE),
        "a crash is not an expected failure"
    );
    assert!(!report.exists(), "a crash persists no failure record");
}

#[test]
fn candidate_probe_continues_past_a_crashed_root() {
    let _guard = ENV_HOOK.lock().unwrap_or_else(|p| p.into_inner());
    let dead = CandidateRoot::new("aggregate-crash");
    let alive = CandidateRoot::new("aggregate-alive");
    let bad = fixture_candidate(&dead.0, "broken.clap");
    let good = fixture_candidate(&alive.0, "kept.clap");
    set_hook("MOIREN_SCANNER_TEST_CRASH", Some(&bad.path));
    let outcomes = ScannerInvocation::from(scanner_config()).probe_candidates(
        &[bad.clone(), good.clone()],
        DEFAULT_BATCH_SIZE,
        || false,
        |_, _| {},
    );
    set_hook("MOIREN_SCANNER_TEST_CRASH", None);
    // The isolation contract: the crashed root costs exactly its own module;
    // the healthy root's module still settles.
    assert_eq!(outcomes.len(), 2);
    assert_eq!(
        outcomes[0],
        ModuleProbeOutcome::ProcessFailed {
            module: bad.path,
            error: SandboxError::Crashed(Some(0x5C)),
        }
    );
    assert_usable(&outcomes[1], &good.path);
}
