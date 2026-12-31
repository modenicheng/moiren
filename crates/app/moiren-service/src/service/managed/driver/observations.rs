//! Professional observation projection, execution-state projection, and the
//! starting-progress detail.
use super::super::*;
use crate::service::fault_causes;

/// Project the backend's live prepare progress (issue #105) into the
/// snapshot's Starting detail: shown only while the owner that published it
/// is still preparing, cleared on every other execution state so a stale
/// record never outlives its prepare.
#[cfg(windows)]
fn starting_progress(
    progress: Option<moiren_windows_audio::engine_backend::ProfessionalPrepareProgress>,
    owner_generation: u64,
    execution: ExecutionState,
) -> Option<super::StartingProgress> {
    let progress = progress?;
    (progress.owner_generation == owner_generation && execution == ExecutionState::Preparing)
        .then_some(super::StartingProgress {
            opened: progress.groups_opened,
            total: progress.groups_total,
            endpoint: progress.endpoint,
        })
}

#[cfg(windows)]
fn stream_open_failures(
    streams: &[moiren_windows_audio::engine_backend::ProfessionalStreamObservation],
) -> Arc<[host::StreamOpenFailure]> {
    use moiren_windows_audio::engine_backend::StreamEndpoint;
    streams
        .iter()
        .filter_map(|stream| {
            let StreamEndpoint::Physical(endpoint) = &stream.endpoint else {
                return None;
            };
            Some(host::StreamOpenFailure {
                node: stream.node,
                endpoint: endpoint.clone(),
                input: stream.input,
                requested: stream.requested,
                reason: stream.open_error.clone()?,
            })
        })
        .collect()
}

#[cfg(windows)]
fn is_device_absent_fault(fault: &GraphFault) -> bool {
    fault.cause.starts_with("The device for this ") && fault.cause.contains(" is absent ('")
}

#[cfg(windows)]
fn sync_absent_device_faults(
    graph: &mut ServiceGraph,
    observations: Option<&ProfessionalSessionObservations>,
) {
    let active_faults: Vec<GraphFault> = observations
        .into_iter()
        .flat_map(|observations| observations.observation.streams.iter())
        .filter(|stream| stream.absent && stream.open_error.is_none())
        .filter_map(|stream| {
            let moiren_windows_audio::engine_backend::StreamEndpoint::Physical(endpoint) =
                &stream.endpoint
            else {
                return None;
            };
            Some(GraphFault {
                subject: GraphSubject::Node(stream.node),
                cause: format!(
                    "The device for this {} is absent ('{endpoint}'); \
                     the stream stays silent until the device is seen missing and \
                     returns, or the session is re-applied",
                    if stream.input { "input" } else { "output" },
                ),
                hint: Some(
                    "Re-plug the device (unplug and plug back in), or apply \
                     again to retry with a fresh audio session."
                        .into(),
                ),
            })
        })
        .collect();
    graph.retain_faults(|fault| {
        !is_device_absent_fault(fault)
            || active_faults
                .iter()
                .any(|active| active.subject == fault.subject && active.cause == fault.cause)
    });
    for fault in active_faults {
        graph.record_fault(fault);
    }
}

#[cfg(windows)]
fn observations_due(
    last: &mut Option<((u64, ExecutionState), Instant)>,
    key: (u64, ExecutionState),
    now: Instant,
) -> bool {
    if last.is_some_and(|(previous, at)| {
        previous == key && now.saturating_duration_since(at) < Duration::from_secs(1)
    }) {
        return false;
    }
    *last = Some((key, now));
    true
}

#[cfg(all(test, windows))]
#[test]
fn replacement_owner_refreshes_observations_without_waiting_for_cadence() {
    let now = Instant::now();
    let mut last = None;
    assert!(observations_due(
        &mut last,
        (1, ExecutionState::Running),
        now
    ));
    assert!(!observations_due(
        &mut last,
        (1, ExecutionState::Running),
        now
    ));
    assert!(observations_due(
        &mut last,
        (2, ExecutionState::Running),
        now
    ));
    assert!(observations_due(
        &mut last,
        (2, ExecutionState::Preparing),
        now
    ));
    assert!(observations_due(
        &mut last,
        (2, ExecutionState::Running),
        now
    ));
}

impl ManagedDriver {
    pub(super) fn poll_plugin_init_faults(
        &self,
        c: &mut ServiceContext,
        snapshot: &host::ProjectSnapshot,
    ) {
        let active = self
            .owner
            .as_ref()
            .filter(|owner| owner.document == self.document && c.fresh(owner.generation))
            .and(snapshot.active.as_deref());
        let library = &c.plugins;
        let faults: Vec<_> = active
            .into_iter()
            .flat_map(|active| {
                let graph = c.graph.snapshot_ref();
                snapshot
                    .state
                    .plugin_init_failures
                    .iter()
                    .filter_map(move |(&node, error)| {
                        let topology = graph.graph.get_node(node).ok()?;
                        if topology.kind() != moiren_core::graph::NodeKind::Plugin {
                            return None;
                        }
                        let (assignment, entry) =
                            graph::plugin_entry(library, graph.node(node)?, topology).ok()?;
                        let host::NodeConfig::Plugin(settings) = active.nodes.get(&node)? else {
                            return None;
                        };
                        let state_revision =
                            graph.plugin_revisions.get(&node).copied().unwrap_or(0);
                        (settings.descriptor == entry.descriptor
                            && settings.parameters == entry.parameters
                            && ((settings.state_revision != 0
                                && settings.state_revision == state_revision)
                                || (settings.state_revision == 0
                                    && settings.preset.as_deref() == assignment.preset.as_deref()
                                    && settings.preset_program == assignment.preset_program)))
                            .then_some((node, error))
                    })
            })
            .collect();
        c.graph.retain_faults(|fault| {
            fault.cause != fault_causes::PLUGIN_INIT_FAILED
                || faults
                    .iter()
                    .any(|(node, _)| fault.subject == GraphSubject::Node(*node))
        });
        for (node, error) in faults {
            if c.graph.record_fault(GraphFault {
                subject: GraphSubject::Node(node),
                cause: fault_causes::PLUGIN_INIT_FAILED.into(),
                hint: None,
            }) {
                log::warn!(target: "moiren::audio::service", "plugin initialization failed for {node:?}: {error}");
            }
        }
    }
    #[cfg(windows)]
    fn native_observation(
        &self,
    ) -> Option<moiren_windows_audio::engine_backend::ProfessionalObservationSnapshot> {
        self.professional_observations
            .as_ref()?
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()?
            .snapshot()
    }

    #[cfg(windows)]
    pub(in crate::service::managed) fn has_null_physical_stream(&self) -> bool {
        use moiren_windows_audio::engine_backend::StreamEndpoint;
        let Some(owner) = self
            .owner
            .as_ref()
            .filter(|owner| owner.document == self.document)
        else {
            return false;
        };
        let generation = owner.observer.read().state.owner_generation;
        self.native_observation().is_some_and(|snapshot| {
            snapshot.owner_generation == generation
                && snapshot.streams.iter().any(|stream| {
                    stream.absent && matches!(stream.endpoint, StreamEndpoint::Physical(_))
                })
        })
    }

    #[cfg(not(windows))]
    pub(in crate::service::managed) fn has_null_physical_stream(&self) -> bool {
        false
    }

    /// Publish native and professional observations, filtered by the running
    /// owner generation. Refreshes are tick-batched at 1 Hz: the raw counters
    /// advance every audio block, while the UI renders only static timing
    /// rows. Generation and running-state transitions stay prompt through the
    /// snapshot-side freshness filters rather than this cadence.
    #[cfg(windows)]
    pub(super) fn poll_observations(
        &mut self,
        c: &mut ServiceContext,
        snapshot: &host::ProjectSnapshot,
        generation: SessionGeneration,
    ) {
        let now = Instant::now();
        let key = (snapshot.state.owner_generation, snapshot.state.execution);
        if !observations_due(&mut self.observation_refresh, key, now) {
            return;
        }
        // Write-side stale guard: an observation counts only while its own
        // owner generation still runs.
        let fresh = |running: bool, owner_generation: u64| {
            running
                && owner_generation == snapshot.state.owner_generation
                && snapshot.state.execution == ExecutionState::Running
        };
        c.professional_observations = self
            .native_observation()
            .filter(|observation| fresh(observation.running, observation.owner_generation))
            .map(|observation| ProfessionalSessionObservations {
                generation,
                observation,
            });
        c.stream_open_failures = c
            .professional_observations
            .as_ref()
            .filter(|_| {
                self.owner
                    .as_ref()
                    .is_some_and(|owner| owner.document == self.document)
            })
            .map(|observations| stream_open_failures(&observations.observation.streams))
            .unwrap_or_default();
        // Live open progress rides the same 1 Hz cadence: it only matters
        // while the owner with the same generation is actually preparing,
        // and any other phase clears the detail.
        c.starting_progress = starting_progress(
            self.professional_observations.as_ref().and_then(|handle| {
                handle
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .as_ref()
                    .and_then(|value| value.snapshot_progress())
            }),
            snapshot.state.owner_generation,
            snapshot.state.execution,
        );
        // Absent endpoints surface as node faults: the stream runs silent and
        // the badge explains the silence. Recording on the refresh cadence
        // keeps the fault visible across fault-group clears; record_fault
        // dedupes. Only a plainly missing device revives automatically; a
        // stuck open or a runtime-unplugged endpoint keeps its suppress
        // verdict for the whole backend session (the anti-reopen-storm
        // design, audit X12), so the narration must not promise an
        // automatic resume for every flavor - recovery is one re-plug
        // cycle (seen missing, then returns) or a fresh apply, which
        // builds a fresh backend with empty verdicts.
        sync_absent_device_faults(&mut c.graph, c.professional_observations.as_ref());
    }
    #[cfg(not(windows))]
    pub(super) fn poll_observations(
        &mut self,
        _c: &mut ServiceContext,
        _snapshot: &host::ProjectSnapshot,
        _generation: SessionGeneration,
    ) {
    }
    /// Project execution state, faults, the active latency profile, and
    /// settled-revision confirmations into the service context.
    pub(super) fn poll_execution(
        &mut self,
        c: &mut ServiceContext,
        snapshot: &host::ProjectSnapshot,
    ) {
        let Some(owner) = self.owner.as_mut() else {
            return;
        };
        let running = snapshot.state.execution == ExecutionState::Running;
        c.active_execution = Some(snapshot.state.execution);
        if !running || owner.document != self.document {
            c.stream_open_failures = Arc::default();
        }
        // A waiting session reports its diagnosis as a `fault_causes`
        // catalog key (translated at paint); the payload the diagnostic
        // carries is service-log detail and never enters user-visible text
        // (issue #86).
        let blocked = match &snapshot.state.update {
            UpdateState::Blocked { reason, .. } => Some(reason),
            _ => None,
        };
        let diagnosis = blocked.or(snapshot.state.fault.as_ref());
        let error = match snapshot.state.execution {
            ExecutionState::WaitingForResources => Some(waiting_cause(
                &snapshot.state.update,
                snapshot.state.fault.as_ref(),
            )),
            ExecutionState::Dormant => diagnosis.map(fault_causes::diagnostic_cause),
            _ => None,
        };
        if let Some(cause) = error
            && c.core.error() != Some(cause)
        {
            // The cause dedupes on the localized kind, so a payload-only
            // change of the same kind does not re-log here; the engine and
            // backend layers log their own failures with full detail.
            log::error!(
                target: "moiren::audio::service",
                "audio owner reported a backend fault: generation={} state={:?} cause={cause} diagnostic={diagnosis:?}",
                owner.generation.0,
                snapshot.state.execution
            );
        }
        c.core
            .managed_execution(owner.generation, running, error.map(str::to_owned));
        if running {
            // The latency profile applies to every configuration now: it maps
            // to a device buffer request when no explicit buffer is set.
            c.active_latency_profile = Some(owner.profile);
            c.active_audio_settings = Some(owner.audio_settings.clone());
            if owner.started.is_none() {
                log::info!(
                    target: "moiren::audio::service",
                    "audio owner started: generation={} processing_rate={} precision={:?} block_frames={}",
                    owner.generation.0,
                    owner.audio_settings.processing.sample_rate,
                    owner.audio_settings.processing.precision,
                    owner.audio_settings.processing.block_frames
                );
                owner.started = Some(Instant::now());
            }
            // An old confirmation still describes valid playback, but must not
            // finish a new Apply of that same revision. Its own ACK barrier below
            // clears pending; periodic projection only restores settled state.
            if snapshot.state.active_revision == Some(owner.active_revision.0)
                && (owner.active_apply_id == owner.latest_apply_id
                    || c.graph.pending_revision() != Some(owner.active_revision.1))
            {
                c.graph.confirmed(owner.generation, owner.active_revision.1);
            }
        } else if owner.started.is_some()
            && snapshot.state.execution != ExecutionState::WaitingForResources
        {
            // The engine ran and then went dormant on its own (a fault), and
            // it is not waiting for resources: the always-on session keeps
            // its intent, but this owner's settled projection is gone.
            c.active_latency_profile = None;
            c.active_audio_settings = None;
            c.graph.stopped();
        }
        if let UpdateState::Blocked { reason, .. } = &snapshot.state.update {
            c.graph
                .preparation_failed(owner.generation, fault_causes::diagnostic_cause(reason));
        }
        if snapshot.state.execution == ExecutionState::WaitingForResources {
            c.graph.preparation_failed(
                owner.generation,
                waiting_cause(&snapshot.state.update, snapshot.state.fault.as_ref()),
            );
        }
    }
}

/// The waiting session's diagnosed cause as a `fault_causes` catalog key, if
/// any: the blocked update's diagnosis when present, else the stored fault.
/// [`ManagedDriver::poll_execution`] projects this into the session error,
/// so the session summary and the preparation fault always name the same
/// diagnosis.
fn waiting_error(update: &UpdateState, fault: Option<&host::Diagnostic>) -> Option<&'static str> {
    match update {
        UpdateState::Blocked { reason, .. } => Some(fault_causes::diagnostic_cause(reason)),
        _ => fault.map(fault_causes::diagnostic_cause),
    }
}

/// [`waiting_error`] with the generic resource-wait key for an undiagnosed
/// wait — the state the old code recorded as the `Option`'s Debug string
/// `None`.
fn waiting_cause(update: &UpdateState, fault: Option<&host::Diagnostic>) -> &'static str {
    waiting_error(update, fault).unwrap_or(fault_causes::RESOURCE_WAIT_CAUSE)
}

#[cfg(all(test, windows))]
mod starting_progress_tests {
    use super::starting_progress;
    use moiren_engine::host::ExecutionState;
    use moiren_windows_audio::engine_backend::ProfessionalPrepareProgress;

    fn progress(generation: u64, opened: usize) -> Option<ProfessionalPrepareProgress> {
        Some(ProfessionalPrepareProgress {
            owner_generation: generation,
            groups_total: 3,
            groups_opened: opened,
            endpoint: (opened < 3).then(|| "{opening}".to_owned()),
        })
    }

    #[test]
    fn progress_projects_only_while_its_owner_prepares() {
        use super::super::StartingProgress;
        assert_eq!(
            starting_progress(progress(7, 1), 7, ExecutionState::Preparing),
            Some(StartingProgress {
                opened: 1,
                total: 3,
                endpoint: Some("{opening}".into()),
            })
        );
        // Any other execution state clears the detail.
        for execution in [
            ExecutionState::Dormant,
            ExecutionState::Running,
            ExecutionState::WaitingForResources,
        ] {
            assert_eq!(
                starting_progress(progress(7, 1), 7, execution),
                None,
                "{execution:?} must not show starting progress"
            );
        }
        // A stale record from another owner generation never projects.
        assert_eq!(
            starting_progress(progress(6, 2), 7, ExecutionState::Preparing),
            None
        );
        assert_eq!(starting_progress(None, 7, ExecutionState::Preparing), None);
    }
}

#[cfg(test)]
mod waiting_cause_tests {
    use super::{waiting_cause, waiting_error};
    use moiren_engine::host::{BackendError, Diagnostic, UpdateState};

    fn blocked(reason: Diagnostic) -> UpdateState {
        UpdateState::Blocked {
            graph_revision: 7,
            reason,
        }
    }

    /// The zh helper is the locale-flip seam: a catalog hit renders Chinese,
    /// while a Debug string (`Backend(Failed(..))`) fails both halves.
    fn assert_translated_cause(cause: &str) {
        assert_ne!(
            crate::i18n_test_support::zh(cause),
            cause,
            "cause is not a catalog key: {cause:?}"
        );
        assert!(
            !cause.contains("Backend("),
            "raw Debug text leaked: {cause:?}"
        );
    }

    #[test]
    fn waiting_projections_are_catalog_keys_not_debug_strings() {
        let fault = Diagnostic::Backend(BackendError::Failed("probe detail".into()));
        // The blocked diagnosis wins over a stored fault...
        let from_blocked = waiting_error(&blocked(fault.clone()), None).expect("diagnosed");
        assert_translated_cause(from_blocked);
        // ...the stored fault is the fallback when no update is blocked...
        let from_fault = waiting_error(&UpdateState::Idle, Some(&fault)).expect("diagnosed");
        assert_eq!(from_fault, from_blocked);
        assert_translated_cause(from_fault);
        // ...and an undiagnosed wait falls back to the generic resource key
        // (the old code recorded the Option's Debug string "None" here).
        let undiagnosed = waiting_cause(&UpdateState::Idle, None);
        assert_eq!(
            undiagnosed,
            crate::service::fault_causes::RESOURCE_WAIT_CAUSE
        );
        assert_translated_cause(undiagnosed);
        // Nothing blocked, nothing stored: no error at all.
        assert_eq!(waiting_error(&UpdateState::Idle, None), None);
    }
}

#[cfg(all(test, windows))]
mod absent_device_fault_tests {
    use super::sync_absent_device_faults;
    use crate::service::{
        GraphFault, GraphSubject, ProfessionalSessionObservations, ServiceGraph, SessionGeneration,
        fault_causes,
    };
    use moiren_core::graph::NodeKind;
    use moiren_windows_audio::engine_backend::{
        ProfessionalObservationSnapshot, ProfessionalStreamObservation, StreamEndpoint,
    };

    fn observations_with(
        node: moiren_core::graph::NodeId,
        absent: bool,
    ) -> ProfessionalSessionObservations {
        ProfessionalSessionObservations {
            generation: SessionGeneration(1),
            observation: ProfessionalObservationSnapshot {
                owner_generation: 1,
                running: true,
                streams: vec![ProfessionalStreamObservation {
                    node,
                    endpoint: StreamEndpoint::Physical("dev-1".into()),
                    input: true,
                    master: false,
                    requested: Default::default(),
                    actual: moiren_windows_audio::native::NativeStreamInfo {
                        sample_rate: 48_000,
                        buffer_frames: 256,
                        channels: 2,
                        format: moiren_engine::audio_config::SampleFormat::Float32,
                    },
                    dropped_frames: 0,
                    silent_frames: 0,
                    xruns: 0,
                    native_callbacks: 0,
                    native_dropped_frames: 0,
                    native_silent_frames: 0,
                    native_xruns: 0,
                    engine_blocks: 0,
                    engine_busy_100ns: 0,
                    engine_peak_block_100ns: 0,
                    engine_over_budget: 0,
                    driver_latency: None,
                    queued_boundary: None,
                    absent,
                    open_error: None,
                }],
            },
        }
    }

    #[test]
    fn absent_device_fault_clears_when_device_recovers_and_preserves_other_faults() {
        let mut graph = ServiceGraph::default();
        let source = graph
            .snapshot_ref()
            .graph
            .nodes()
            .iter()
            .find(|n| n.kind() == NodeKind::Source)
            .unwrap()
            .id();
        graph.record_fault(GraphFault {
            subject: GraphSubject::Node(source),
            cause: fault_causes::PLUGIN_INIT_FAILED.into(),
            hint: None,
        });

        let absent = observations_with(source, true);
        sync_absent_device_faults(&mut graph, Some(&absent));
        assert_eq!(graph.snapshot_ref().faults.len(), 2);

        let recovered = observations_with(source, false);
        sync_absent_device_faults(&mut graph, Some(&recovered));
        assert_eq!(graph.snapshot_ref().faults.len(), 1);
        assert_eq!(
            graph.snapshot_ref().faults[0].cause,
            fault_causes::PLUGIN_INIT_FAILED
        );

        // Also cleared when observations disappear entirely.
        sync_absent_device_faults(&mut graph, Some(&absent));
        assert_eq!(graph.snapshot_ref().faults.len(), 2);
        sync_absent_device_faults(&mut graph, None);
        assert_eq!(graph.snapshot_ref().faults.len(), 1);
    }
}
