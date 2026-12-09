//! Catalog refresh, sandboxed plugin scans, and the VAD endpoint catalog
//! reconciliation that closes every poll round.
use super::super::*;

#[cfg(test)]
#[path = "vad_catalog_tests.rs"]
mod vad_catalog_tests;

pub(super) fn update_vad_catalog(context: &mut ServiceContext) {
    // The export projection reads only the export list and the active
    // revision, so borrow the graph snapshot instead of deep-copying it
    // into `statuses(&GraphSnapshot)`.
    let statuses = {
        let graph = context.graph.snapshot_ref();
        context
            .exports
            .statuses_for(&graph.exports, graph.active_revision)
    };
    let live_exports = statuses
        .iter()
        .filter(|status| status.resource != super::super::ExportResourceState::Absent)
        .map(|status| status.intent.endpoint_id)
        .collect::<std::collections::BTreeSet<_>>();
    let mut owned = context.catalog.vad_endpoints.clone();
    owned.retain(|endpoint_id, _| live_exports.contains(endpoint_id));
    for status in statuses {
        if !matches!(
            status.resource,
            super::super::ExportResourceState::Present
                | super::super::ExportResourceState::Removing
        ) {
            continue;
        }
        if let Some(mmdevice_id) = status.windows_name.and_then(|name| name.mmdevice_id) {
            owned.insert(status.intent.endpoint_id, mmdevice_id);
        }
    }
    if owned != context.catalog.vad_endpoints {
        let mut catalog = (*context.catalog).clone();
        catalog.vad_endpoints = owned;
        context.replace_catalog(catalog);
    }
}

impl ManagedDriver {
    /// Run pending device discovery on the prepare lane.
    pub(super) fn poll_catalog(&mut self, pool: &mut JobPool) {
        let completions = self
            .completions
            .get_or_insert_with(|| CompletionQueue::new(thread::current()));
        self.catalog.poll(
            self.exiting,
            self.catalog_backend.as_ref(),
            completions,
            pool,
            Completion::Catalog,
        );
    }
    pub(super) fn set_scan_config(&mut self, c: &mut ServiceContext, config: PluginScanConfig) {
        if !config.valid() {
            if c.plugin_scan.phase == PluginScanPhase::Idle {
                c.plugin_scan.result = Some(PluginScanSummary::Error {
                    cause: fault_causes::PLUGIN_SCAN_INVALID_CONFIG,
                });
            }
            return;
        }
        if *c.plugin_scan_config != config {
            self.cancel_plugin_scan(c);
            self.plugin_scan.config_generation = self.plugin_scan.config_generation.wrapping_add(1);
            let previous = c.plugins.clone();
            c.set_plugin_scan_config(config);
            self.plugin_library_changed(c, &previous, false);
        }
    }

    #[cfg(any(windows, test))]
    pub(in crate::service) fn queue_startup_plugin_scan(&mut self, c: &mut ServiceContext) {
        self.queue_plugin_scan(
            c,
            PluginScanWork::Scan(plugins::PluginScanMode::Incremental),
        );
    }

    pub(super) fn queue_plugin_scan(&mut self, c: &mut ServiceContext, work: PluginScanWork) {
        let Some(next_id) = self.plugin_scan.next_id.checked_add(1) else {
            c.plugin_scan.result = Some(PluginScanSummary::Error {
                cause: fault_causes::PLUGIN_SCAN_FAILED,
            });
            return;
        };
        self.plugin_scan.next_id = next_id;
        self.plugin_scan.cancel_active();
        let token = PluginScanToken {
            id: PluginScanId(next_id),
            config_generation: self.plugin_scan.config_generation,
        };
        self.plugin_scan.queued = Some(QueuedPluginScan { token, work });
        c.plugin_scan = PluginScanSnapshot {
            id: Some(token.id),
            phase: PluginScanPhase::Discovering,
            ..Default::default()
        };
    }

    pub(super) fn cancel_plugin_scan(&mut self, c: &mut ServiceContext) {
        self.plugin_scan.cancel_active();
        if self.plugin_scan.queued.take().is_some() {
            finish_scan(c, PluginScanSummary::Cancelled);
        } else if c.plugin_scan.phase != PluginScanPhase::Idle {
            c.plugin_scan.phase = PluginScanPhase::Cancelling;
        }
    }

    pub(super) fn poll_plugin_scan(&mut self, c: &mut ServiceContext, pool: &mut JobPool) {
        // Let the worker write only a cache whose scan the service accepted.
        // This shares the scan lane, so the next scan cannot load an old file.
        if let Some(cache) = &self.plugin_scan.cache_to_save {
            if let Some(path) = &c.plugin_cache_path {
                let cache = cache.clone();
                let path = path.clone();
                if pool
                    .try_submit(JobPriority::PluginScan, Box::new(move || cache.save(&path)))
                    .is_err()
                {
                    return;
                }
            }
            self.plugin_scan.cache_to_save = None;
        }
        if let Some(active) = &mut self.plugin_scan.active {
            if c.plugin_scan.id == Some(active.token.id)
                && c.plugin_scan.phase != PluginScanPhase::Cancelling
            {
                active.publish_progress(c);
            }
            return;
        }
        if self.exiting {
            return;
        }
        let Some(queued) = self.plugin_scan.queued.as_ref() else {
            return;
        };
        let (token, work) = (queued.token, queued.work.clone());
        let Ok(credit) = self.queue().port().try_reserve() else {
            return;
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new(None));
        let config = c.plugin_scan_config.clone();
        let worker_cancelled = cancelled.clone();
        let worker_progress = progress.clone();
        let (error_cause, job): (&str, Job) = match work {
            PluginScanWork::Import { kind, paths } => (
                fault_causes::PLUGIN_SCAN_INVALID_IMPORT,
                Box::new(move || {
                    let result = run_plugin_job(|| {
                        validate_plugin_import(&config, kind, paths, &worker_cancelled)
                    });
                    credit.send_or_dispose(Completion::PluginImport { token, result }, drop);
                }),
            ),
            PluginScanWork::Scan(mode) => {
                let error = if matches!(mode, plugins::PluginScanMode::Retry(_)) {
                    fault_causes::PLUGIN_SCAN_RETRY_FAILED
                } else {
                    fault_causes::PLUGIN_SCAN_FAILED
                };
                let request = plugins::PluginScanRequest {
                    config: (*config).clone(),
                    cache_path: c.plugin_cache_path.clone(),
                    mode,
                    previous: c.plugins.clone(),
                    assignments: c
                        .graph
                        .snapshot_ref()
                        .nodes
                        .iter()
                        .filter_map(|node| {
                            node.plugin.as_ref().map(|assignment| assignment.id.clone())
                        })
                        .collect(),
                };
                #[cfg(test)]
                let test_scan = self.plugin_scan.scan.clone();
                (
                    error,
                    Box::new(move || {
                        let result = run_plugin_job(|| {
                            let mut publish = |update| {
                                *worker_progress
                                    .lock()
                                    .unwrap_or_else(|error| error.into_inner()) = Some(update);
                            };
                            #[cfg(test)]
                            if let Some(scan) = test_scan {
                                return scan(request, &worker_cancelled, &mut publish);
                            }
                            plugins::scan_plugins(request, &worker_cancelled, &mut publish)
                        });
                        credit.send_or_dispose(Completion::PluginScan { token, result }, drop);
                    }),
                )
            }
        };
        if pool.try_submit(JobPriority::PluginScan, job).is_ok() {
            self.plugin_scan.queued = None;
            self.plugin_scan.active = Some(ActivePluginScan {
                token,
                cancelled,
                progress,
                last_progress: None,
                error_cause,
            });
        }
    }

    pub(super) fn complete_plugin_scan(
        &mut self,
        c: &mut ServiceContext,
        token: PluginScanToken,
        result: Result<Option<plugins::PluginScanOutcome>, BackendError>,
    ) {
        let Some(active) = self.plugin_scan.accept(c, token) else {
            return;
        };
        c.plugin_scan.progress = active.progress();
        let summary = match result {
            Ok(Some(outcome)) => {
                let library = outcome.library;
                let summary = PluginScanSummary::Completed {
                    usable_plugins: library.len(),
                    unsupported_plugins: library.unsupported().len(),
                    probe_failures: library.probe_failures().len(),
                    quarantined_modules: library.quarantined().len(),
                };
                if c.plugin_cache_path.is_some() {
                    self.plugin_scan.cache_to_save = Some(outcome.cache);
                }
                let previous = c.plugins.clone();
                c.replace_plugins(library);
                self.plugin_library_changed(c, &previous, true);
                summary
            }
            Ok(None) => PluginScanSummary::Cancelled,
            Err(error) => scan_error(active.error_cause, &error),
        };
        finish_scan(c, summary);
    }

    pub(super) fn complete_plugin_import(
        &mut self,
        c: &mut ServiceContext,
        token: PluginScanToken,
        result: Result<PluginScanConfig, BackendError>,
    ) {
        let Some(active) = self.plugin_scan.accept(c, token) else {
            return;
        };
        match result {
            Ok(config) => {
                let previous = c.plugins.clone();
                if c.set_plugin_scan_config(config) {
                    self.plugin_scan.config_generation =
                        self.plugin_scan.config_generation.wrapping_add(1);
                    self.plugin_library_changed(c, &previous, false);
                }
                self.plugin_scan.queued = Some(QueuedPluginScan {
                    token: PluginScanToken {
                        config_generation: self.plugin_scan.config_generation,
                        ..token
                    },
                    work: PluginScanWork::Scan(plugins::PluginScanMode::Incremental),
                });
            }
            Err(error) => finish_scan(c, scan_error(active.error_cause, &error)),
        }
    }

    fn plugin_library_changed(
        &mut self,
        c: &mut ServiceContext,
        previous: &PluginLibrary,
        scan_completed: bool,
    ) {
        let Some(owner) = self
            .owner
            .as_ref()
            .filter(|owner| owner.document == self.document)
        else {
            return;
        };
        let snapshot = c.graph.snapshot_ref();
        let changed = snapshot.nodes.iter().any(|state| {
            let Ok(node) = snapshot.graph.get_node(state.id) else {
                return false;
            };
            node.kind() == moiren_core::graph::NodeKind::Plugin
                && graph::plugin_entry(previous, state, node.channels())
                    != graph::plugin_entry(&c.plugins, state, node.channels())
        });
        if changed
            || (scan_completed && !owner.observer.read().state.plugin_init_failures.is_empty())
        {
            self.auto_apply_deadline = Some(Instant::now() + AUTO_APPLY_DELAY);
        }
    }
}

impl PluginScanState {
    pub(in crate::service::managed) fn is_drained(&self) -> bool {
        self.active.is_none() && self.queued.is_none() && self.cache_to_save.is_none()
    }

    fn cancel_active(&self) {
        if let Some(active) = &self.active {
            active.cancelled.store(true, Ordering::Release);
        }
    }

    fn accept(
        &mut self,
        c: &mut ServiceContext,
        token: PluginScanToken,
    ) -> Option<ActivePluginScan> {
        if self.active.as_ref()?.token != token {
            return None;
        }
        let active = self.active.take()?;
        if c.plugin_scan.id != Some(token.id) {
            return None;
        }
        if active.cancelled.load(Ordering::Acquire)
            || token.config_generation != self.config_generation
        {
            c.plugin_scan.progress = active.progress().or_else(|| c.plugin_scan.progress.take());
            finish_scan(c, PluginScanSummary::Cancelled);
            return None;
        }
        Some(active)
    }
}

impl ActivePluginScan {
    fn progress(&self) -> Option<PluginScanProgress> {
        self.progress
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    fn publish_progress(&mut self, c: &mut ServiceContext) {
        let now = Instant::now();
        if self
            .last_progress
            .is_some_and(|last| now.duration_since(last) < Duration::from_millis(100))
        {
            return;
        }
        if let Some(progress) = self.progress()
            && c.plugin_scan.progress.as_ref() != Some(&progress)
        {
            self.last_progress = Some(now);
            c.plugin_scan.phase = PluginScanPhase::Scanning;
            c.plugin_scan.progress = Some(progress);
        }
    }
}

fn finish_scan(c: &mut ServiceContext, summary: PluginScanSummary) {
    c.plugin_scan.phase = PluginScanPhase::Idle;
    c.plugin_scan.result = Some(summary);
}

fn scan_error(cause: &'static str, error: &BackendError) -> PluginScanSummary {
    log::warn!(target: "moiren::audio::service", "plugin scan failed: {error}");
    PluginScanSummary::Error { cause }
}

fn run_plugin_job<T>(job: impl FnOnce() -> Result<T, BackendError>) -> Result<T, BackendError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))
        .unwrap_or_else(|_| Err(BackendError::new("plugin-scan", "the scan worker panicked")))
}

fn validate_plugin_import(
    config: &PluginScanConfig,
    kind: PluginImportKind,
    paths: Vec<PathBuf>,
    cancelled: &AtomicBool,
) -> Result<PluginScanConfig, BackendError> {
    use moiren_plugins::scan::resolve_candidate;

    let mut config = config.clone();
    let valid = !paths.is_empty()
        && paths.iter().all(|path| {
            if cancelled.load(Ordering::Acquire) || !valid_plugin_path(path) {
                return false;
            }
            let bundle_extension = path.extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("vst3") || ext.eq_ignore_ascii_case("vst")
            });
            match kind {
                PluginImportKind::File => path.is_file() && resolve_candidate(path, true).is_some(),
                PluginImportKind::Vst3Bundle => {
                    bundle_extension && path.is_dir() && resolve_candidate(path, false).is_some()
                }
                PluginImportKind::Directory => !bundle_extension && path.is_dir(),
            }
        });
    if !valid {
        return Err(BackendError::new(
            "plugin-import",
            "invalid selected plugin path or import kind",
        ));
    }
    let target = match kind {
        PluginImportKind::File | PluginImportKind::Vst3Bundle => &mut config.files,
        PluginImportKind::Directory => &mut config.folders,
    };
    let mut known: std::collections::BTreeSet<_> = target
        .iter()
        .map(|path| plugin_cache::path_key(path))
        .collect();
    for path in paths {
        if known.insert(plugin_cache::path_key(&path)) {
            target.push(path);
        }
    }
    Ok(config)
}
#[cfg(test)]
mod plugin_scan_state_tests {
    use super::*;

    fn active(token: PluginScanToken) -> ActivePluginScan {
        ActivePluginScan {
            token,
            cancelled: Arc::new(AtomicBool::new(false)),
            progress: Arc::new(Mutex::new(None)),
            last_progress: None,
            error_cause: fault_causes::PLUGIN_SCAN_FAILED,
        }
    }

    #[test]
    fn superseded_completion_cannot_mutate_a_newer_request() {
        let mut driver = ManagedDriver::new(|_| unreachable!());
        let mut c = ServiceContext::default();
        let incremental = || PluginScanWork::Scan(plugins::PluginScanMode::Incremental);
        driver.queue_plugin_scan(&mut c, incremental());
        let first = driver.plugin_scan.queued.take().unwrap().token;
        driver.plugin_scan.active = Some(active(first));
        driver.queue_plugin_scan(&mut c, incremental());
        let second = driver.plugin_scan.queued.as_ref().unwrap().token;
        assert_ne!(first.id, second.id);
        assert!(
            driver
                .plugin_scan
                .active
                .as_ref()
                .unwrap()
                .cancelled
                .load(Ordering::Acquire)
        );
        let published = c.plugin_scan.clone();
        driver.complete_plugin_scan(
            &mut c,
            first,
            Err(BackendError::new("scan-test", "old failure")),
        );
        assert!(driver.plugin_scan.active.is_none());
        assert_eq!(c.plugin_scan, published);
        assert_eq!(
            driver.plugin_scan.queued.as_ref().unwrap().token.id,
            second.id
        );
    }

    #[test]
    fn scope_change_revokes_active_completion_and_retains_last_progress() {
        let mut driver = ManagedDriver::new(|_| unreachable!());
        let mut c = ServiceContext::default();
        driver.queue_plugin_scan(&mut c, PluginScanWork::Scan(plugins::PluginScanMode::Force));
        let token = driver.plugin_scan.queued.take().unwrap().token;
        let mut active_scan = active(token);
        let first = PluginScanProgress {
            total_files: 5,
            settled_files: 2,
            cache_hits: 2,
            current_module: None,
        };
        *active_scan.progress.lock().unwrap() = Some(first.clone());
        active_scan.publish_progress(&mut c);
        assert_eq!(c.plugin_scan.phase, PluginScanPhase::Scanning);
        assert_eq!(c.plugin_scan.progress, Some(first.clone()));
        let latest = PluginScanProgress {
            settled_files: 4,
            ..first.clone()
        };
        *active_scan.progress.lock().unwrap() = Some(latest.clone());
        active_scan.last_progress = Some(Instant::now());
        active_scan.publish_progress(&mut c);
        assert_eq!(c.plugin_scan.progress, Some(first.clone()));
        driver.plugin_scan.active = Some(active_scan);

        driver.set_scan_config(
            &mut c,
            PluginScanConfig {
                use_default_folders: false,
                ..Default::default()
            },
        );
        assert_eq!(c.plugin_scan.phase, PluginScanPhase::Cancelling);
        assert_ne!(
            token.config_generation,
            driver.plugin_scan.config_generation
        );
        driver.complete_plugin_scan(
            &mut c,
            token,
            Err(BackendError::new("scan-test", "old failure")),
        );
        assert_eq!(c.plugin_scan.phase, PluginScanPhase::Idle);
        assert_eq!(c.plugin_scan.progress, Some(latest));
        assert_eq!(c.plugin_scan.result, Some(PluginScanSummary::Cancelled));
    }
}
