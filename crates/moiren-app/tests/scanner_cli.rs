use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "moiren-app-scanner-cli-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn app_command() -> Command {
    Command::new(env!("CARGO_BIN_EXE_moiren-app"))
}

fn isolated_profile(command: &mut Command, profile: &Path) {
    command.env("APPDATA", profile);
    command.env("XDG_CONFIG_HOME", profile);
}

#[test]
fn internal_scanner_mode_dispatches_before_app_startup_and_keeps_os_paths() {
    let scratch = Scratch::new();
    let profile = scratch.path().join("profile");
    // The batch protocol takes a JSON manifest; an empty one keeps the test
    // hermetic while the OS-path shapes still flow through every argument.
    let manifest = scratch.path().join("测试插件清单.json");
    fs::write(&manifest, b"[]").unwrap();
    #[cfg(unix)]
    let report = {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt};
        scratch
            .path()
            .join(OsString::from_vec(b"scan report-\xff.json".to_vec()))
    };
    #[cfg(not(unix))]
    let report = scratch.path().join("扫描结果.json");

    let mut command = app_command();
    isolated_profile(&mut command, &profile);
    let output = command
        .arg(moiren_plugins::scanner::HOST_MODE_ARG)
        .arg("--probe-files")
        .arg(&manifest)
        .arg(&report)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "scanner failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Vec<moiren_plugins::sandbox::PluginProbeResult> =
        serde_json::from_slice(&fs::read(report).unwrap()).unwrap();
    assert!(report.is_empty());
    assert!(
        !profile.exists(),
        "scanner mode must not initialize app logging/preferences"
    );
}

#[test]
fn hosted_scanner_probes_candidates_without_the_standalone_binary() {
    use moiren_plugins::{
        PluginFormat,
        sandbox::{ModuleProbeOutcome, PluginClassOutcome, ProbeFailureKind, ScannerInvocation},
        scan::PluginCandidate,
    };

    let scratch = Scratch::new();
    let module = scratch.path().join("无效的插件 module.clap");
    fs::write(&module, b"this fixture is not a dynamic library").unwrap();
    let candidate = PluginCandidate {
        path: module.clone(),
        format: PluginFormat::Clap,
        failure: None,
    };
    let scanner =
        ScannerInvocation::hosted(env!("CARGO_BIN_EXE_moiren-app"), Duration::from_secs(10));
    let mut progress = Vec::new();
    let outcomes = scanner.probe_candidates(
        &[candidate],
        1,
        || false,
        |seen, total| {
            progress.push((seen, total));
        },
    );

    let [ModuleProbeOutcome::Probed(result)] = outcomes.as_slice() else {
        panic!("expected one module result, got {outcomes:?}");
    };
    assert_eq!(result.module, module);
    assert!(matches!(
        result.classes.as_slice(),
        [PluginClassOutcome::ProbeFailed {
            kind: ProbeFailureKind::Enumeration(_),
            ..
        }]
    ));
    assert_eq!(progress, [(1, 1)]);
}

#[test]
fn internal_scanner_usage_error_does_not_fall_through_to_application_cli() {
    let scratch = Scratch::new();
    let profile = scratch.path().join("profile");

    let mut command = app_command();
    isolated_profile(&mut command, &profile);
    let output = command
        .arg(moiren_plugins::scanner::HOST_MODE_ARG)
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    assert!(
        !profile.exists(),
        "scanner mode must exit before app startup"
    );
}
