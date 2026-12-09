use super::*;

#[derive(Debug, Clone)]
pub(crate) enum PluginScanMode {
    Incremental,
    Force,
    Retry(PathBuf),
}

pub(crate) struct PluginScanRequest {
    pub config: PluginScanConfig,
    pub cache_path: Option<PathBuf>,
    pub mode: PluginScanMode,
    pub previous: Arc<PluginLibrary>,
    pub assignments: Vec<String>,
}

#[derive(Debug)]
pub(crate) struct PluginScanOutcome {
    pub library: PluginLibrary,
    pub cache: Arc<ScanCache>,
}

/// Restore matching records in the current scope. This only resolves explicit
/// imports and stats cached binaries, so launch cannot probe or rediscover plugins.
pub(crate) fn restore_library(config: &PluginScanConfig, cache_path: &Path) -> PluginLibrary {
    let cache = Arc::new(ScanCache::load_at(cache_path));
    let mut scope = PluginScanScope::new(config);
    let imports = scope
        .resolve_files(config)
        .into_iter()
        .filter(|candidate| candidate.failure.is_none())
        .filter_map(|candidate| Some((binary_key(&candidate.path).ok()?, candidate)))
        .collect::<BTreeMap<_, _>>();
    for (_, cached) in cache.modules() {
        scope.inspect_bundle_ancestors(&cached.path);
    }
    let mut aliases = BTreeMap::new();
    let records = cache
        .modules()
        .filter_map(|(key, cached)| {
            let candidate = if scope.contains(&cached.path, cached.format) {
                PluginCandidate {
                    path: cached.path.clone(),
                    format: cached.format,
                    failure: None,
                }
            } else {
                imports
                    .get(key)
                    .filter(|candidate| candidate.format == cached.format)?
                    .clone()
            };
            if Fingerprint::read(&candidate).ok()? != cached.fingerprint
                || binary_key(&candidate.path).ok()?.as_path() != key
            {
                return None;
            }
            let path = path_key(&candidate.path);
            if let Some(import) = imports
                .get(key)
                .filter(|import| path_key(&import.path) != path)
            {
                aliases.insert(path_key(&import.path), path.clone());
            }
            let report = cached.report.at(&candidate.path);
            Some((
                path,
                ModuleRecord::with_state(candidate, ModuleState::Report(report)),
            ))
        })
        .collect();
    scope.aliases = aliases;
    PluginLibrary::project(scope, Arc::new(records), cache, Arc::default())
}

/// Restore only the modules the startup graph needs. In particular, a folder
/// with many cached modules or unrelated imports must not delay graph startup.
#[cfg(any(windows, test))]
pub(crate) fn restore_assigned_library<'a>(
    config: &PluginScanConfig,
    cache_path: Option<&Path>,
    assignments: impl Iterator<Item = &'a str>,
) -> PluginLibrary {
    let mut scope = PluginScanScope::new(config);
    let assignments: BTreeMap<_, _> = assignments
        .filter_map(assignment_identity)
        .map(|(format, _, path)| ((format.label(), path_key(path)), (format, path)))
        .collect();
    let cache = Arc::new(match cache_path {
        Some(path) if !assignments.is_empty() => ScanCache::load_at(path),
        _ => ScanCache::default(),
    });
    if cache.modules().next().is_none() {
        return PluginLibrary::project(scope, Arc::default(), cache, Arc::default());
    }
    for input in &config.files {
        let key = path_key(input);
        if assignments.iter().any(|((_, path), (format, _))| {
            path == &key
                || (*format == PluginFormat::Vst3
                    && is_bundle_path(input)
                    && path.starts_with(&key))
        }) && let Some(candidate) = scan::resolve_candidate_without_discovery(input, true)
        {
            scope.remember_resolution(input, &candidate);
        }
    }
    let mut records = BTreeMap::new();
    for ((_, key), (format, path)) in assignments {
        scope.inspect_bundle_ancestors_with(path, scan::resolve_candidate_without_discovery);
        if !scope.contains(path, format) {
            continue;
        }
        let candidate = PluginCandidate {
            path: path.to_path_buf(),
            format,
            failure: None,
        };
        if let Ok(binary) = binary_key(path)
            && let Ok(fingerprint) = Fingerprint::read(&candidate)
            && let Some(report) = cache.matching(&binary, format, fingerprint)
        {
            records.insert(
                key,
                ModuleRecord::with_state(candidate, ModuleState::Report(report.at(path))),
            );
        }
    }
    PluginLibrary::project(scope, Arc::new(records), cache, Arc::default())
}

/// Run an incremental scan using the effective default roots.
pub fn run_sandbox_scan() -> Result<PluginLibrary, BackendError> {
    run_default_scan(PluginScanMode::Incremental)
}

/// Re-probe the effective default roots.
pub fn run_forced_plugin_scan() -> Result<PluginLibrary, BackendError> {
    run_default_scan(PluginScanMode::Force)
}

fn run_default_scan(mode: PluginScanMode) -> Result<PluginLibrary, BackendError> {
    let preferences = crate::project::preferences_path().map_err(scan_error)?;
    let path = cache_path_at(&preferences);
    let request = PluginScanRequest {
        config: PluginScanConfig::default(),
        cache_path: Some(path.clone()),
        mode,
        previous: empty_library(),
        assignments: Vec::new(),
    };
    let result = scan_plugins(request, &AtomicBool::new(false), |_| {})?
        .expect("the default scan has no cancellation source");
    result.cache.save(&path);
    Ok(result.library)
}

pub(crate) fn scan_plugins(
    request: PluginScanRequest,
    cancelled: &AtomicBool,
    progress: impl FnMut(PluginScanProgress),
) -> Result<Option<PluginScanOutcome>, BackendError> {
    scan_with(request, cancelled, progress, crate::scanner::invocation)
}

fn scan_error(error: impl ToString) -> BackendError {
    BackendError::new("plugin-scan", error)
}

pub(super) fn scan_with<S: Into<ScannerInvocation>>(
    request: PluginScanRequest,
    cancelled: &AtomicBool,
    mut publish: impl FnMut(PluginScanProgress),
    sandbox_config: impl FnOnce() -> io::Result<S>,
) -> Result<Option<PluginScanOutcome>, BackendError> {
    let cancelled = || cancelled.load(Ordering::Acquire);
    if cancelled() {
        return Ok(None);
    }
    let PluginScanRequest {
        config,
        cache_path,
        mode,
        previous,
        assignments,
    } = request;
    let mut cache = cache_path
        .as_deref()
        .map_or_else(|| previous.cache.as_ref().clone(), ScanCache::load_at);
    let mut scope = PluginScanScope::new(&config);
    let (candidates, mut records) = match &mode {
        PluginScanMode::Retry(path) => {
            scope.retain_file_resolutions(&previous.scope);
            let mut records = previous.records.as_ref().clone();
            let key = path_key(path);
            let previous_resolution = scope
                .files
                .get(&key)
                .and_then(Option::as_ref)
                .unwrap_or(&key);
            let primary = scope
                .aliases
                .get(previous_resolution)
                .unwrap_or(previous_resolution);
            let recorded = records.remove(primary);
            let candidate = retry_candidate(path, recorded.as_ref(), &mut scope, &config, &cache)?;
            let current = path_key(&candidate.path);
            scope.aliases.remove(&current);
            if let Some(recorded) = recorded {
                let old = path_key(&recorded.path);
                if old != current
                    && binary_key(&recorded.path)
                        .ok()
                        .zip(binary_key(&candidate.path).ok())
                        .is_some_and(|(old, new)| old == new)
                {
                    for target in scope.aliases.values_mut().filter(|target| **target == old) {
                        target.clone_from(&current);
                    }
                    scope.aliases.insert(old, current.clone());
                }
            }
            (vec![candidate], records)
        }
        _ => {
            let mut candidates = Vec::new();
            for (roots, vst2) in [(&scope.default_folders, false), (&scope.folders, true)] {
                for root in roots {
                    if cancelled() {
                        return Ok(None);
                    }
                    candidates.extend(scan::discover_candidates(std::slice::from_ref(root), vst2));
                }
            }
            candidates.extend(scope.resolve_files(&config));
            (candidates, BTreeMap::new())
        }
    };

    let mut seen = BTreeMap::new();
    let mut prepared = Vec::new();
    for candidate in candidates {
        if cancelled() {
            return Ok(None);
        }
        scope.inspect_bundle_ancestors(&candidate.path);
        // The cache identity follows the underlying binary. Keep its discovery
        // spelling for plugin descriptors and established assignment IDs.
        let path = path_key(&candidate.path);
        let key = binary_key(&candidate.path).unwrap_or_else(|_| path.clone());
        match seen.entry(key.clone()) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(path);
                prepared.push((key, candidate));
            }
            std::collections::btree_map::Entry::Occupied(slot) if slot.get() != &path => {
                scope.aliases.insert(path, slot.get().clone());
            }
            std::collections::btree_map::Entry::Occupied(_) => {}
        }
    }
    let mut progress = PluginScanProgress {
        total_files: prepared.len(),
        ..PluginScanProgress::default()
    };
    publish(progress.clone());
    if cancelled() {
        return Ok(None);
    }

    let mut fingerprints = Vec::new();
    let mut probe = Vec::new();
    let mut checked_paths = BTreeSet::new();
    for (key, candidate) in prepared {
        if cancelled() {
            return Ok(None);
        }
        let path = path_key(&candidate.path);
        checked_paths.insert((candidate.format.label(), path.clone()));
        let state = if let Some(failure) = &candidate.failure {
            ModuleState::Report(ModuleReport::Probed(discovery_failure(
                &candidate,
                ProbeFailureKind::Discovery(failure.clone()),
            )))
        } else {
            match Fingerprint::read(&candidate) {
                Ok(fingerprint) => {
                    if matches!(mode, PluginScanMode::Incremental)
                        && let Some(report) = cache
                            .matching(&key, candidate.format, fingerprint)
                            .filter(|report| report.reusable())
                    {
                        progress.cache_hits += 1;
                        ModuleState::Report(report.at(&candidate.path))
                    } else {
                        fingerprints.push((key, fingerprint));
                        probe.push(candidate);
                        continue;
                    }
                }
                Err(error) => {
                    if error.kind() == io::ErrorKind::NotFound {
                        cache.remove(&key);
                    }
                    ModuleState::from_io(error)
                }
            }
        };
        records.insert(path, ModuleRecord::with_state(candidate, state));
        progress.settled_files += 1;
        publish(progress.clone());
    }
    if cancelled() {
        return Ok(None);
    }

    if !probe.is_empty() {
        let scanner: ScannerInvocation = sandbox_config().map_err(scan_error)?.into();
        let already_settled = progress.settled_files;
        let outcomes = scanner.probe_candidates_with_activity(
            &probe,
            sandbox::DEFAULT_BATCH_SIZE,
            cancelled,
            |update| {
                match update {
                    sandbox::ProbeProgress::Settled { count, .. } => {
                        progress.settled_files = already_settled + count;
                    }
                    sandbox::ProbeProgress::Probing(path) => {
                        progress.current_module = path
                            .and_then(Path::file_stem)
                            .map(|name| name.to_string_lossy().into_owned());
                    }
                }
                publish(progress.clone());
            },
        );
        if cancelled() {
            return Ok(None);
        }

        if outcomes.len() != probe.len() {
            return Err(scan_error("scanner did not settle every submitted module"));
        }
        for ((candidate, (key, fingerprint)), outcome) in
            probe.into_iter().zip(fingerprints).zip(outcomes)
        {
            let path = path_key(&candidate.path);
            let state = match Fingerprint::read(&candidate) {
                Ok(after)
                    if after == fingerprint
                        && binary_key(&candidate.path).is_ok_and(|after| after == key) =>
                {
                    let report = match outcome {
                        ModuleProbeOutcome::Probed(result) => ModuleReport::Probed(result),
                        ModuleProbeOutcome::ProcessFailed { error, .. } => {
                            ModuleReport::ProcessFailed(error.into())
                        }
                    };
                    cache.record(
                        key,
                        CachedModule {
                            path: candidate.path.clone(),
                            format: candidate.format,
                            fingerprint,
                            report: report.clone(),
                        },
                    );
                    ModuleState::Report(report)
                }
                Ok(_) => {
                    cache.remove(&key);
                    ModuleState::Metadata(io::ErrorKind::WouldBlock)
                }
                Err(error) => {
                    cache.remove(&key);
                    ModuleState::from_io(error)
                }
            };
            records.insert(path, ModuleRecord::with_state(candidate, state));
        }
    }

    if !matches!(mode, PluginScanMode::Retry(_)) {
        // Discovery can omit a path for many reasons. Check known modules and
        // assignment paths individually before calling any of them missing.
        let known_paths = assignments
            .iter()
            .filter_map(|id| {
                let (format, _, path) = assignment_identity(id)?;
                Some((format, path))
            })
            .chain(
                previous
                    .records
                    .values()
                    .map(|record| (record.format, record.path.as_path())),
            )
            .chain(
                cache
                    .modules()
                    .map(|(_, cached)| (cached.format, cached.path.as_path())),
            );
        for (format, path) in known_paths {
            if cancelled() {
                return Ok(None);
            }
            scope.inspect_bundle_ancestors(path);
            let key = path_key(path);
            if (scope.contains(path, format) || scope.unresolved_bundle_for(path, format).is_some())
                && checked_paths.insert((format.label(), key.clone()))
                && let Err(error) = fs::metadata(path)
                && error.kind() == io::ErrorKind::NotFound
            {
                records.insert(
                    key,
                    ModuleRecord {
                        path: path.to_path_buf(),
                        format,
                        state: ModuleState::Missing,
                    },
                );
            }
        }
    }
    if cancelled() {
        return Ok(None);
    }
    let cache = Arc::new(cache);
    let library = PluginLibrary::project(
        scope,
        Arc::new(records),
        Arc::clone(&cache),
        Arc::clone(&previous.legacy_failures),
    );
    Ok(Some(PluginScanOutcome { library, cache }))
}

fn retry_candidate(
    path: &Path,
    recorded: Option<&ModuleRecord>,
    scope: &mut PluginScanScope,
    config: &PluginScanConfig,
    cache: &ScanCache,
) -> Result<PluginCandidate, BackendError> {
    let key = path_key(path);
    let cached = cache
        .modules()
        .map(|(_, cached)| cached)
        .find(|cached| path_key(&cached.path) == key);
    let prior_format = recorded
        .map(|record| record.format)
        .or_else(|| cached.map(|cached| cached.format));
    let path = recorded
        .map(|record| record.path.as_path())
        .or_else(|| cached.map(|cached| cached.path.as_path()))
        .unwrap_or(path);
    let candidate = if let Some(import) = config.files.iter().find(|input| {
        let input = path_key(input);
        input == key || scope.files.get(&input).and_then(Option::as_ref) == Some(&key)
    }) {
        scan::resolve_candidate(import, true).inspect(|candidate| {
            scope.remember_resolution(import, candidate);
        })
    } else if let Some(format) = prior_format {
        Some(PluginCandidate {
            path: path.to_path_buf(),
            format,
            failure: None,
        })
    } else {
        scan::resolve_candidate(path, true)
    };
    let candidate = candidate
        .or_else(|| {
            Some(PluginCandidate {
                path: path.to_path_buf(),
                format: prior_format?,
                failure: None,
            })
        })
        .filter(|candidate| {
            scope.contains(&candidate.path, candidate.format)
                || scope
                    .unresolved_bundle_for(&candidate.path, candidate.format)
                    .is_some()
        });
    candidate.ok_or_else(|| scan_error("retry target is outside the effective plugin scan scope"))
}

fn discovery_failure(candidate: &PluginCandidate, kind: ProbeFailureKind) -> PluginProbeResult {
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

impl PluginScanScope {
    pub(super) fn retain_file_resolutions(&mut self, previous: &Self) {
        for (input, resolved) in &mut self.files {
            *resolved = previous.files.get(input).cloned().flatten();
        }
        self.bundles.clone_from(&previous.bundles);
        self.aliases.clone_from(&previous.aliases);
    }
}

impl ModuleRecord {
    fn with_state(candidate: PluginCandidate, state: ModuleState) -> Self {
        Self {
            path: candidate.path,
            format: candidate.format,
            state,
        }
    }
}

impl ModuleState {
    fn from_io(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Self::Missing,
            kind => Self::Metadata(kind),
        }
    }
}

impl ModuleReport {
    /// The same binary can be found via a different spelling or import. The
    /// cache key is canonical, while the result carries the scoped path.
    fn at(&self, path: &Path) -> Self {
        let mut report = self.clone();
        if let Self::Probed(result) = &mut report
            && result.module != path
        {
            result.module = path.to_path_buf();
            for class in &mut result.classes {
                match class {
                    PluginClassOutcome::Usable(descriptor) => {
                        descriptor.descriptor.path = result.module.clone()
                    }
                    PluginClassOutcome::Unsupported { identity, .. }
                    | PluginClassOutcome::ProbeFailed { identity, .. } => {
                        identity.module = result.module.clone();
                    }
                }
            }
        }
        report
    }
}
