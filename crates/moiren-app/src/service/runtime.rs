//! The app-service loop: the driver contract, thread spawn, and the bounded
//! round that dispatches requests, polls the backend and publishes snapshots.
use super::*;
use std::{
    io,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// Fixed management budgets. A4 drains its completion/control/retire channels
/// through these limits; the UI never polls or owns backend objects.
#[derive(Clone, Copy, Debug)]
pub struct RoundBudget {
    pub completions: usize,
    pub applied: usize,
    pub retire: usize,
}
impl Default for RoundBudget {
    fn default() -> Self {
        Self {
            completions: 8,
            applied: 32,
            retire: 8,
        }
    }
}
/// Backend hooks belong to A4. Implementations reserve completion credits before
/// preparing, dispose failed handoffs on the worker, and report drained only
/// after every completion and owned resource has moved to cleanup/reaping.
pub trait ServiceDriver: Send + 'static {
    fn on_service_thread(&mut self, _thread: &thread::Thread) {}
    fn request(&mut self, context: &mut ServiceContext, pool: &mut JobPool, request: AppRequest);
    fn poll(&mut self, _context: &mut ServiceContext, _pool: &mut JobPool, _budget: RoundBudget) {}
    fn begin_exit(&mut self, _context: &mut ServiceContext, _pool: &mut JobPool) {}
    /// True only when no owned completion, preparation or session remains.
    fn is_drained(&self) -> bool;
}
pub(crate) struct CoreDriver;
impl ServiceDriver for CoreDriver {
    fn is_drained(&self) -> bool {
        true
    }
    fn request(&mut self, c: &mut ServiceContext, _: &mut JobPool, r: AppRequest) {
        match r {
            AppRequest::LoadProject(document) => {
                if let Err(error) = c.load_project(document) {
                    c.graph.record_error(error);
                } else {
                    // A new document invalidates any previous import story.
                    c.media_imports.clear();
                    c.media_import_summary = None;
                }
            }
            AppRequest::SetExportAuthorizations(values) => {
                if let Err(error) = c.exports.set_authorizations(&values) {
                    c.graph.record_error(error);
                }
            }
            AppRequest::Start(s) => {
                let _ = c.core.start(s);
            }
            AppRequest::SetGainPan { gain, pan } => c.control.pending_gain_pan = Some((gain, pan)),
            // The core driver owns no workers; only the managed driver runs
            // sandboxed scans.
            AppRequest::SetPluginScanConfig(config) => {
                if config.valid() {
                    c.set_plugin_scan_config(config);
                } else {
                    c.plugin_scan.result = Some(PluginScanSummary::Error {
                        cause: fault_causes::PLUGIN_SCAN_INVALID_CONFIG,
                    });
                }
            }
            AppRequest::ScanPlugins { .. }
            | AppRequest::ImportPluginPaths { .. }
            | AppRequest::RetryPluginModule { .. } => {
                c.plugin_scan.result = Some(PluginScanSummary::Error {
                    cause: fault_causes::PLUGIN_SCAN_UNAVAILABLE,
                });
            }
            AppRequest::CancelPluginScan => {}
            // The core driver owns no worker lanes, so an import can never
            // run here; the one-shot summary carries that fact to the UI.
            AppRequest::ImportMedia { node, paths: _ } => {
                c.media_import_summary = Some(MediaImportSummary {
                    node,
                    added: 0,
                    duplicates: 0,
                    overflow: 0,
                    skipped_unsupported: 0,
                    skipped_unreadable: 0,
                    cause: Some(fault_causes::MEDIA_IMPORT_UNAVAILABLE),
                });
                log::warn!(
                    target: "moiren::media",
                    "media import rejected: the core service owns no worker lanes"
                );
            }
            // Degraded transport: without a native backend there is no engine
            // session, so every engine-requiring action fails the line. The
            // returned command has nowhere to go here and is dropped.
            AppRequest::MediaTransport { node, action } => {
                let _ = c
                    .media_playback
                    .action(node, action, c.graph.snapshot_ref(), false);
                c.graph
                    .checkpoint_media_current(node, c.media_playback.selection(node));
            }
            AppRequest::SetAudioConfiguration { settings, profile } => {
                if c.set_audio_settings(settings) {
                    c.latency_profile = profile;
                }
            }
            AppRequest::SetLatencyProfile(profile) => c.latency_profile = profile,
            AppRequest::SetAudioSettings(settings) => {
                c.set_audio_settings(settings);
            }
            AppRequest::EditGraph(edit) => {
                let _ = c.graph.edit(edit);
            }
            AppRequest::CreateVirtualDevice(intent) => {
                let mut exports = c.graph.snapshot_ref().exports.clone();
                exports.push(intent);
                let _ = c.graph.edit(GraphEdit::SetExports(exports));
            }
            AppRequest::MoveVadApplication(request) => {
                c.record_vad_move_failure(request, VadApplicationMoveFailure::Unavailable);
            }
            AppRequest::RetryVirtualDevice(_)
            | AppRequest::WriteVadApplication(_)
            | AppRequest::SetVadApplicationMonitoring(_)
            | AppRequest::ResetVadApplicationClip { .. } => {}
            AppRequest::UndoGraph => {
                c.graph.undo();
            }
            AppRequest::RedoGraph => {
                c.graph.redo();
            }
            AppRequest::ReplaceGraph { graph, nodes } => {
                if let Err(error) = c.graph.replace(graph, nodes) {
                    c.graph.record_error(error);
                } else {
                    // The replaced graph owns none of the previous import
                    // story; same reasoning as a project load.
                    c.media_imports.clear();
                    c.media_import_summary = None;
                }
            }
            AppRequest::ApplyGraph => {
                c.graph
                    .record_error("No native audio backend is configured");
            }
            AppRequest::SetRecordingPreviewDirectory(_)
            | AppRequest::OpenPluginEditor(_)
            | AppRequest::ClosePluginEditor(_)
            | AppRequest::CloseAllPluginEditors
            | AppRequest::FlushPluginStates => {}
            AppRequest::StartRecording { .. }
            | AppRequest::PauseRecording { .. }
            | AppRequest::ResumeRecording { .. }
            | AppRequest::StopRecording { .. } => {
                c.graph
                    .record_error("No native audio backend is configured");
            }
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceJoinError {
    ThreadPanicked,
}
pub struct ServiceRuntime {
    handle: AppHandle,
    thread: JoinHandle<()>,
}
/// Cheap `app-service` loop probes for the status bar's per-thread panel:
/// one wake counter (one fetch_add per round, relaxed) and the last round's
/// work duration (dispatch through snapshot publish, park time excluded).
/// Plain statics on purpose: the UI's 1 Hz sampler reads them directly while
/// the panel is open, so they never ride `AppSnapshot` and add nothing to
/// the snapshot tax (#177).
static SERVICE_WAKES: AtomicU64 = AtomicU64::new(0);
static SERVICE_ROUND_US: AtomicU64 = AtomicU64::new(0);

/// Service-loop wake count since process start.
pub(crate) fn service_wakes() -> u64 {
    SERVICE_WAKES.load(Ordering::Relaxed)
}

/// The last completed round's work duration in microseconds.
pub(crate) fn service_round_us() -> u64 {
    SERVICE_ROUND_US.load(Ordering::Relaxed)
}

impl ServiceRuntime {
    pub fn spawn() -> io::Result<Self> {
        Self::spawn_with_driver(CoreDriver)
    }
    pub fn spawn_with_driver(driver: impl ServiceDriver) -> io::Result<Self> {
        Self::spawn_with_settings(
            driver,
            AudioSettings::default(),
            AudioLatencyProfile::default(),
        )
    }
    pub(super) fn spawn_with_settings(
        driver: impl ServiceDriver,
        audio_settings: AudioSettings,
        latency_profile: AudioLatencyProfile,
    ) -> io::Result<Self> {
        Self::spawn_with_context(
            driver,
            ServiceContext {
                audio_settings,
                latency_profile,
                ..Default::default()
            },
        )
    }

    pub fn spawn_with_startup(
        driver: impl ServiceDriver,
        startup: moiren_project::StartupDocuments,
    ) -> io::Result<Self> {
        let context = context_from_startup_documents(startup)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        Self::spawn_with_context(driver, context)
    }

    pub(crate) fn spawn_with_context(
        mut driver: impl ServiceDriver,
        mut c: ServiceContext,
    ) -> io::Result<Self> {
        c.audio_settings
            .validate()
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        let mut pool = JobPool::new()?;
        let (hand_tx, hand_rx) = mpsc::sync_channel(1);
        let thread_guard = moiren_engine::threads::register_thread(
            "app-service",
            moiren_engine::threads::ThreadClass::Control,
        );
        let thread = thread::Builder::new()
            .name("app-service".into())
            .spawn(move || {
                thread_guard.enter();
                driver.on_service_thread(&thread::current());
                let (handle, mailbox) =
                    ServiceMailbox::with_snapshot(thread::current(), snapshot(&c));
                // Snapshot publishing is token-gated: `snapshot(&c)` deep-copies
                // the graph and rebuilds the export projections, so it runs only
                // when a content token moved, a directly compared input changed,
                // or a request was consumed (its receipt id is published). The
                // mailbox's own equality dedup stays as the backstop for token
                // bumps whose content turns out equivalent.
                let mut published_revision = snapshot_revision(&c);
                if hand_tx.send(handle).is_err() {
                    return;
                }
                let mut exiting = false;
                loop {
                    // Panel probe: one relaxed add per wake, and the round's
                    // work duration measured to the publish decision below.
                    // Control thread only; park time stays out of the figure.
                    SERVICE_WAKES.fetch_add(1, Ordering::Relaxed);
                    let round_began = Instant::now();
                    let mut handled = 0;
                    if !exiting {
                        for _ in 0..16 {
                            if mailbox.exit_requested() {
                                break;
                            }
                            let Some(request) = mailbox.try_dispatch(&mut c.signals) else {
                                break;
                            };
                            if let Some(request) = request {
                                driver.request(&mut c, &mut pool, request);
                            }
                            handled += 1;
                        }
                    }
                    // A request hook may have yielded while UI exit was set.
                    // Revoke activation before the next backend poll, including
                    // when the draining loop already observed the exit flag.
                    if mailbox.exit_requested() && !exiting {
                        exiting = true;
                        c.core.begin_exit();
                        driver.begin_exit(&mut c, &mut pool);
                    }
                    driver.poll(&mut c, &mut pool, RoundBudget::default());
                    c.dispatch(&mut pool);
                    pool.reap_finished();
                    if exiting
                        && driver.is_drained()
                        && pool.is_idle()
                        && c.pending.is_empty()
                        && c.core.finish_exit()
                    {
                        pool.shutdown();
                    }
                    c.signals.pump_if_due(std::time::Instant::now());
                    let revision = snapshot_revision(&c);
                    if handled > 0
                        || revision != published_revision
                        || !small_snapshot_inputs_match(&c, &mailbox.last_published())
                    {
                        mailbox.publish(snapshot(&c));
                        published_revision = revision;
                    }
                    SERVICE_ROUND_US.store(
                        u64::try_from(round_began.elapsed().as_micros()).unwrap_or(u64::MAX),
                        Ordering::Relaxed,
                    );
                    if c.core.phase() == SessionPhase::Exited {
                        break;
                    }
                    if handled == 16 {
                        continue;
                    }
                    let signal_wait = c.signals.wait_duration(std::time::Instant::now());
                    if !driver.is_drained()
                        || c.core.owner_generation().is_some()
                        || !pool.is_idle()
                        || !c.pending.is_empty()
                        || exiting
                        || signal_wait.is_some()
                    {
                        thread::park_timeout(
                            signal_wait
                                .unwrap_or(Duration::from_millis(10))
                                .min(Duration::from_millis(10)),
                        );
                    } else {
                        thread::park();
                    }
                }
            })?;
        let handle = hand_rx
            .recv()
            .map_err(|_| io::Error::other("service failed to initialize"))?;
        Ok(Self { handle, thread })
    }
    pub fn handle(&self) -> AppHandle {
        self.handle.clone()
    }
    /// Call after an Exited snapshot; this is the only UI-side service join.
    pub fn join(self) -> Result<(), ServiceJoinError> {
        self.thread
            .join()
            .map_err(|_| ServiceJoinError::ThreadPanicked)
    }
}
