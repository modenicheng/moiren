use super::*;
use crate::service::plugin_cache::{ProcessFailure, test_support::TempDir};
use worker::scan_with;

fn descriptor(path: &Path, format: PluginFormat, id: &str) -> PluginDescriptor {
    PluginDescriptor {
        format,
        path: path.to_path_buf(),
        id: id.into(),
        name: format!("Plugin {id}"),
        vendor: "Example".into(),
        version: "1.0".into(),
        input_channels: 2,
        output_channels: 2,
        is_synth: false,
        has_editor: false,
    }
}

fn probed(path: &Path, format: PluginFormat, id: &str) -> SandboxDescriptor {
    SandboxDescriptor {
        descriptor: descriptor(path, format, id),
        parameters: Vec::new(),
        latency_frames: 12,
        presets: vec!["Default".into()],
    }
}

fn identity(path: &Path, id: &str) -> PluginClassIdentity {
    PluginClassIdentity {
        module: path.to_path_buf(),
        format: PluginFormat::Clap,
        class_id: Some(id.into()),
        name: id.into(),
        vendor: "Example".into(),
        version: "1.0".into(),
        is_synth: false,
        has_editor: false,
    }
}

fn report(path: &Path) -> ModuleReport {
    ModuleReport::Probed(PluginProbeResult {
        module: path.to_path_buf(),
        classes: vec![
            PluginClassOutcome::Usable(probed(path, PluginFormat::Clap, "gain")),
            PluginClassOutcome::Unsupported {
                identity: identity(path, "instrument"),
                reason: PluginSupportError::NoAudioPorts {
                    input: 0,
                    output: 2,
                },
            },
            PluginClassOutcome::ProbeFailed {
                identity: identity(path, "broken"),
                kind: ProbeFailureKind::Instantiation("invalid state".into()),
            },
        ],
    })
}

fn seed(cache: &mut ScanCache, path: &Path, format: PluginFormat, report: ModuleReport) {
    fs::write(path, b"binary").unwrap();
    let fingerprint = Fingerprint::read(&PluginCandidate {
        path: path.to_path_buf(),
        format,
        failure: None,
    })
    .unwrap();
    cache.record(
        binary_key(path).unwrap(),
        CachedModule {
            path: path.to_path_buf(),
            format,
            fingerprint,
            report,
        },
    );
}

fn custom_root(root: &Path) -> PluginScanConfig {
    PluginScanConfig {
        use_default_folders: false,
        folders: vec![root.to_path_buf()],
        files: Vec::new(),
    }
}

fn assign(path: &Path, class: &str) -> String {
    descriptor(path, PluginFormat::Clap, class).stable_id()
}

fn scan_request(
    config: PluginScanConfig,
    cache: &Path,
    mode: PluginScanMode,
    previous: Arc<PluginLibrary>,
) -> PluginScanRequest {
    PluginScanRequest {
        config,
        cache_path: Some(cache.to_path_buf()),
        mode,
        previous,
        assignments: Vec::new(),
    }
}

fn no_scanner() -> io::Result<SandboxConfig> {
    panic!("this scan must not require a scanner")
}

fn unavailable_scanner(path: &Path) -> SandboxConfig {
    SandboxConfig::new(path.join("nonexistent-scanner"), std::time::Duration::ZERO)
}

#[test]
fn legacy_library_preserves_stable_ids_rows_presets_and_failures() {
    let path = Path::new("fixtures/gain.vst3");
    let class = probed(path, PluginFormat::Vst3, "gain");
    let failure_path = PathBuf::from("fixtures/broken.clap");
    let library = PluginLibrary::from_sandbox_report(SandboxReport {
        descriptors: vec![class.clone(), class.clone()],
        failures: vec![sandbox::SandboxFailure {
            path: failure_path.clone(),
            reason: "failed".into(),
        }],
    });
    let id = class.descriptor.stable_id();
    assert_eq!(library.len(), 1);
    assert_eq!(library.get(&id).unwrap().presets, ["Default"]);
    assert_eq!(
        library.picker_rows(),
        [(id, "Plugin gain · VST3 1.0".into())]
    );
    assert_eq!(library.failures, [(failure_path, "failed".into())]);
    let moved = descriptor(Path::new("moved/gain.vst3"), PluginFormat::Vst3, "gain").stable_id();
    assert_eq!(
        library.resolve_assignment(&moved),
        PluginAvailability::Unknown
    );
}

#[test]
fn assignment_state_and_factory_program_round_trip() {
    for (preset, preset_program) in [(None, None), (Some(vec![1, 2, 3]), None), (None, Some(2))] {
        let assignment = PluginAssignment {
            id: "VST3|AA|/a/gain.vst3".into(),
            preset,
            preset_program,
        };
        let json = serde_json::to_string(&assignment).unwrap();
        assert_eq!(
            serde_json::from_str::<PluginAssignment>(&json).unwrap(),
            assignment
        );
    }
    let old = serde_json::from_str::<PluginAssignment>(r#"{"id":"x"}"#).unwrap();
    assert_eq!(
        old,
        PluginAssignment {
            id: "x".into(),
            preset: None,
            preset_program: None
        }
    );
}

#[test]
fn desktop_startup_restores_only_verified_assigned_modules() {
    let dir = TempDir::new("assigned-startup");
    let cache_path = cache_path_at(&dir.path().join("preferences.json"));
    let assigned = dir.path().join("assigned.clap");
    let unused = dir.path().join("unused.clap");
    let stale = dir.path().join("stale.clap");
    let config = custom_root(dir.path());
    let mut cache = ScanCache::default();
    for path in [&assigned, &unused, &stale] {
        seed(&mut cache, path, PluginFormat::Clap, report(path));
    }
    cache.save(&cache_path);
    fs::write(&stale, b"updated binary").unwrap();

    let empty = restore_assigned_library(&config, Some(&cache_path), std::iter::empty());
    assert!(empty.is_empty());
    assert!(empty.cache.modules().next().is_none());

    let assigned = assign(&assigned, "gain");
    let stale = assign(&stale, "gain");
    let library = restore_assigned_library(
        &config,
        Some(&cache_path),
        [assigned.as_str(), stale.as_str()].into_iter(),
    );
    assert_eq!(library.len(), 1);
    assert!(library.get(&assigned).is_some());
    assert_eq!(
        library.resolve_assignment(&stale),
        PluginAvailability::Unknown
    );
    assert_eq!(
        library.resolve_assignment(&assign(&unused, "gain")),
        PluginAvailability::Unknown
    );
}

#[test]
fn disk_startup_restores_only_in_scope_matching_binaries_without_probing() {
    let dir = TempDir::new("startup");
    let preferences_path = dir.path().join("preferences.json");
    let cache_path = cache_path_at(&preferences_path);
    let scope_root = dir.path().join("plugins");
    fs::create_dir(&scope_root).unwrap();
    let healthy = scope_root.join("healthy.clap");
    let stale = scope_root.join("stale.clap");
    let missing = scope_root.join("missing.clap");
    let excluded = dir.path().join("excluded.clap");
    let mut cache = ScanCache::default();
    for path in [&healthy, &stale, &missing, &excluded] {
        seed(&mut cache, path, PluginFormat::Clap, report(path));
    }
    cache.save(&cache_path);
    fs::write(&stale, b"updated binary").unwrap();
    fs::remove_file(&missing).unwrap();
    let config = custom_root(&scope_root);
    let mut preferences = crate::project::AppPreferences::default();
    preferences.set_plugin_scan_config(&config);
    crate::project::save_preferences_at(&preferences_path, &preferences).unwrap();
    let context = crate::project::StartupDocuments::load_at(preferences_path)
        .unwrap()
        .into_context()
        .unwrap();
    let library = context.plugins;
    assert_eq!(library.len(), 1);
    assert!(matches!(
        library.resolve_assignment(&assign(&healthy, "gain")),
        PluginAvailability::Available(_)
    ));
    assert!(matches!(
        library.resolve_assignment(&assign(&healthy, "instrument")),
        PluginAvailability::Unsupported(_)
    ));
    assert!(matches!(
        library.resolve_assignment(&assign(&healthy, "broken")),
        PluginAvailability::ProbeFailed(_)
    ));
    assert_eq!(
        library.resolve_assignment(&assign(&stale, "gain")),
        PluginAvailability::Unknown
    );
    assert_eq!(
        library.resolve_assignment(&assign(&missing, "gain")),
        PluginAvailability::Unknown
    );
    assert_eq!(
        library.resolve_assignment(&assign(&excluded, "gain")),
        PluginAvailability::OutOfScope
    );
    assert_eq!(library, Arc::new(restore_library(&config, &cache_path)));
}

#[test]
fn incremental_reuses_multiclass_reports_and_quarantine_then_retry_and_force_probe() {
    let dir = TempDir::new("reuse");
    let healthy = dir.path().join("healthy.clap");
    let timed_out = dir.path().join("timeout.clap");
    let crashed = dir.path().join("crash.clap");
    let prefs = dir.path().join("preferences.json");
    let cache_path = cache_path_at(&prefs);
    let mut cache = ScanCache::default();
    let format = PluginFormat::Clap;
    seed(&mut cache, &healthy, format, report(&healthy));
    seed(
        &mut cache,
        &timed_out,
        format,
        ModuleReport::ProcessFailed(ProcessFailure::Timeout),
    );
    seed(
        &mut cache,
        &crashed,
        format,
        ModuleReport::ProcessFailed(ProcessFailure::Crashed(Some(1))),
    );
    cache.save(&cache_path);

    let config = custom_root(dir.path());
    let mut updates = Vec::new();
    let incremental = scan_with(
        scan_request(
            config.clone(),
            &cache_path,
            PluginScanMode::Incremental,
            empty_library(),
        ),
        &AtomicBool::new(false),
        |progress| updates.push(progress),
        no_scanner,
    )
    .unwrap()
    .unwrap();
    assert_eq!(updates.first().unwrap().total_files, 3);
    assert_eq!(updates.first().unwrap().settled_files, 0);
    assert_eq!(
        *updates.last().unwrap(),
        PluginScanProgress {
            total_files: 3,
            settled_files: 3,
            cache_hits: 3,
            current_module: None,
        }
    );
    assert_eq!(incremental.library.len(), 1);
    assert_eq!(incremental.library.unsupported().len(), 1);
    assert_eq!(incremental.library.probe_failures().len(), 1);
    assert_eq!(incremental.library.quarantined().len(), 2);
    let id = assign(&timed_out, "gain");
    assert!(matches!(
        incremental.library.resolve_assignment(&id),
        PluginAvailability::Quarantined(_)
    ));

    let previous = Arc::new(incremental.library);
    updates.clear();
    let retry = scan_with(
        scan_request(
            config.clone(),
            &cache_path,
            PluginScanMode::Retry(timed_out.clone()),
            Arc::clone(&previous),
        ),
        &AtomicBool::new(false),
        |progress| updates.push(progress),
        || Ok(unavailable_scanner(dir.path())),
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        *updates.last().unwrap(),
        PluginScanProgress {
            total_files: 1,
            settled_files: 1,
            cache_hits: 0,
            current_module: None,
        }
    );
    assert!(matches!(
        retry.library.resolve_assignment(&id),
        PluginAvailability::ProbeFailed(_)
    ));
    assert_eq!(retry.library.len(), 1);
    assert_eq!(retry.library.quarantined()[0].module, crashed);
    assert!(matches!(
        restore_library(&config, &cache_path).resolve_assignment(&id),
        PluginAvailability::Quarantined(_)
    ));
    retry.cache.save(&cache_path);
    assert!(matches!(
        restore_library(&config, &cache_path).resolve_assignment(&id),
        PluginAvailability::ProbeFailed(_)
    ));

    updates.clear();
    let force = scan_with(
        scan_request(config, &cache_path, PluginScanMode::Force, previous),
        &AtomicBool::new(false),
        |progress| updates.push(progress),
        || Ok(unavailable_scanner(dir.path())),
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        *updates.last().unwrap(),
        PluginScanProgress {
            total_files: 3,
            settled_files: 3,
            cache_hits: 0,
            current_module: None,
        }
    );
    assert_eq!(force.library.len(), 0);
    assert_eq!(force.library.probe_failures().len(), 3);
    assert!(force.library.quarantined().is_empty());
}

#[test]
fn incremental_scan_recurses_and_settles_more_than_512_modules() {
    let dir = TempDir::new("large-library");
    let cache_path = cache_path_at(&dir.path().join("preferences.json"));
    let mut cache = ScanCache::default();
    let total = 530;
    let base = dir.path().join("Vendor A").join("Suite");
    let nested = base.join("Effects").join("Dynamics");
    fs::create_dir_all(&nested).unwrap();
    for index in 0..total {
        let folder = if index < 512 { &base } else { &nested };
        let path = folder.join(format!("plugin-{index}.clap"));
        let result = ModuleReport::Probed(PluginProbeResult {
            module: path.clone(),
            classes: vec![PluginClassOutcome::Usable(probed(
                &path,
                PluginFormat::Clap,
                "gain",
            ))],
        });
        seed(&mut cache, &path, PluginFormat::Clap, result);
    }
    cache.save(&cache_path);
    let mut last = PluginScanProgress::default();
    let outcome = scan_with(
        scan_request(
            custom_root(dir.path()),
            &cache_path,
            PluginScanMode::Incremental,
            empty_library(),
        ),
        &AtomicBool::new(false),
        |progress| last = progress,
        no_scanner,
    )
    .unwrap()
    .unwrap();
    assert_eq!(outcome.library.len(), total);
    assert_eq!(
        last,
        PluginScanProgress {
            total_files: total,
            settled_files: total,
            cache_hits: total,
            current_module: None,
        }
    );
}

#[test]
fn v2_reports_keep_working_effects_and_reprobe_vst3_failures() {
    let dir = TempDir::new("old-vst3-reports");
    let cache_path = cache_path_at(&dir.path().join("preferences.json"));
    let good = dir.path().join("good.vst3");
    let crash = dir.path().join("crash.vst3");
    let failed = dir.path().join("failed.vst3");
    let clap = dir.path().join("crash.clap");
    let mut cache = ScanCache::default();
    seed(
        &mut cache,
        &good,
        PluginFormat::Vst3,
        ModuleReport::Probed(PluginProbeResult {
            module: good.clone(),
            classes: vec![PluginClassOutcome::Usable(probed(
                &good,
                PluginFormat::Vst3,
                "gain",
            ))],
        }),
    );
    seed(
        &mut cache,
        &crash,
        PluginFormat::Vst3,
        ModuleReport::ProcessFailed(ProcessFailure::Crashed(Some(1))),
    );
    let mut class = identity(&failed, "fx");
    class.format = PluginFormat::Vst3;
    seed(
        &mut cache,
        &failed,
        PluginFormat::Vst3,
        ModuleReport::Probed(PluginProbeResult {
            module: failed.clone(),
            classes: vec![PluginClassOutcome::ProbeFailed {
                identity: class,
                kind: ProbeFailureKind::Instantiation("refused".into()),
            }],
        }),
    );
    seed(
        &mut cache,
        &clap,
        PluginFormat::Clap,
        ModuleReport::ProcessFailed(ProcessFailure::Timeout),
    );
    cache.save(&cache_path);
    let mut raw: serde_json::Value = crate::project::read_json(&cache_path).unwrap();
    raw["version"] = 2.into();
    crate::project::write_json(&cache_path, &raw).unwrap();

    let mut last = PluginScanProgress::default();
    let result = scan_with(
        scan_request(
            custom_root(dir.path()),
            &cache_path,
            PluginScanMode::Incremental,
            empty_library(),
        ),
        &AtomicBool::new(false),
        |progress| last = progress,
        || Ok(unavailable_scanner(dir.path())),
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        last,
        PluginScanProgress {
            total_files: 4,
            settled_files: 4,
            cache_hits: 2,
            current_module: None,
        }
    );
    assert_eq!(result.library.len(), 1);
    assert_eq!(result.library.quarantined()[0].module, clap);
    assert_eq!(result.library.probe_failures().len(), 2);
}

#[test]
fn cancellation_keeps_staged_cache_and_library_unpublished() {
    let dir = TempDir::new("cancellation");
    let module = dir.path().join("gain.clap");
    let cache_path = cache_path_at(&dir.path().join("preferences.json"));
    let mut cache = ScanCache::default();
    seed(&mut cache, &module, PluginFormat::Clap, report(&module));
    cache.save(&cache_path);
    let cancelled = AtomicBool::new(false);
    let config = custom_root(dir.path());
    let result = scan_with(
        scan_request(
            config.clone(),
            &cache_path,
            PluginScanMode::Force,
            empty_library(),
        ),
        &cancelled,
        |_| cancelled.store(true, Ordering::Release),
        no_scanner,
    )
    .unwrap();
    assert!(result.is_none());
    assert!(
        restore_library(&config, &cache_path)
            .get(&assign(&module, "gain"))
            .is_some()
    );
}

#[test]
fn only_missing_assigned_or_recorded_binaries_are_reported_missing() {
    let dir = TempDir::new("missing");
    let assigned = dir.path().join("assigned.clap");
    let unassigned = dir.path().join("unassigned.clap");
    let recorded = dir.path().join("recorded.clap");
    let cache_path = cache_path_at(&dir.path().join("preferences.json"));
    let mut cache = ScanCache::default();
    seed(&mut cache, &recorded, PluginFormat::Clap, report(&recorded));
    cache.save(&cache_path);
    fs::remove_file(&recorded).unwrap();
    let config = custom_root(dir.path());
    let mut request = scan_request(
        config.clone(),
        &cache_path,
        PluginScanMode::Incremental,
        empty_library(),
    );
    request.assignments = vec![assign(&assigned, "gain")];
    let result = scan_with(request, &AtomicBool::new(false), |_| {}, no_scanner)
        .unwrap()
        .unwrap();
    assert_eq!(
        result
            .library
            .resolve_assignment(&assign(&assigned, "gain")),
        PluginAvailability::Missing
    );
    assert_eq!(
        result
            .library
            .resolve_assignment(&assign(&recorded, "gain")),
        PluginAvailability::Missing
    );
    assert_eq!(
        result
            .library
            .resolve_assignment(&assign(&unassigned, "gain")),
        PluginAvailability::Unknown
    );
    fs::write(&assigned, b"now back on disk").unwrap();
    assert_eq!(
        result
            .library
            .resolve_assignment(&assign(&assigned, "gain")),
        PluginAvailability::Missing
    );
    let pruned = result.library.with_scan_config(&PluginScanConfig {
        folders: Vec::new(),
        ..config
    });
    assert_eq!(
        pruned.resolve_assignment(&assign(&assigned, "gain")),
        PluginAvailability::OutOfScope
    );
}

#[test]
fn explicit_bundle_and_file_do_not_expand_scope_to_neighboring_modules() {
    let dir = TempDir::new("exact-import");
    let bundle = dir.path().join("fixture.vst3");
    let (platform, file) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => ("x86_64-win", "fixture.vst3"),
        ("windows", "x86") => ("x86-win", "fixture.vst3"),
        ("windows", "aarch64") => ("arm64-win", "fixture.vst3"),
        ("linux", "x86_64") => ("x86_64-linux", "fixture.so"),
        ("linux", "x86") => ("i386-linux", "fixture.so"),
        ("linux", "aarch64") => ("aarch64-linux", "fixture.so"),
        ("macos", _) => ("MacOS", "fixture"),
        _ => return,
    };
    let binary = bundle.join("Contents").join(platform).join(file);
    let imported = dir.path().join("explicit.clap");
    let neighboring = binary.with_file_name("neighbor.vst3");
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    for path in [&binary, &imported, &neighboring] {
        fs::write(path, b"fixture").unwrap();
    }
    let cache_path = cache_path_at(&dir.path().join("preferences.json"));
    let config = PluginScanConfig {
        use_default_folders: false,
        folders: Vec::new(),
        files: vec![bundle, imported.clone()],
    };
    let mut progress = None;
    let result = scan_with(
        scan_request(
            config,
            &cache_path,
            PluginScanMode::Incremental,
            empty_library(),
        ),
        &AtomicBool::new(false),
        |update| progress = Some(update),
        || Ok(unavailable_scanner(dir.path())),
    )
    .unwrap()
    .unwrap();
    assert_eq!(progress.unwrap().total_files, 2);
    assert!(result.library.scope().contains(&binary, PluginFormat::Vst3));
    assert!(
        result
            .library
            .scope()
            .contains(&imported, PluginFormat::Clap)
    );
    assert!(
        !result
            .library
            .scope()
            .contains(&neighboring, PluginFormat::Vst3)
    );
}

#[test]
fn default_folders_exclude_vst2_and_custom_folders_include_it() {
    let dir = TempDir::new("vst2-scope");
    let legacy = dir.path().join("plugin.dll");
    let config = PluginScanConfig {
        use_default_folders: false,
        folders: Vec::new(),
        files: Vec::new(),
    };
    let mut scope = PluginScanScope::new(&config);
    scope.default_folders.push(dir.path().to_path_buf());
    assert!(!scope.contains(&legacy, PluginFormat::Vst2));
    assert!(scope.contains(&legacy.with_extension("clap"), PluginFormat::Clap));
    scope.folders.push(dir.path().to_path_buf());
    assert!(scope.contains(&legacy, PluginFormat::Vst2));
}
