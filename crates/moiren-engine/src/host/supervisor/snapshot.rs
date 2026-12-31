use super::*;

enum PluginFaultsSource<'a> {
    Empty,
    Bindings(&'a CompiledBindings),
}

/// One tick's metadata sources, gathered before the snapshot lock. The
/// publisher compares these against the published state field by field and
/// writes only what changed, so an idle tick at the 1–5 ms poll period no
/// longer re-clones fault strings or allocates plugin fault maps (audit 04-7).
/// `Blocked` carries its reason by reference; the clone happens only when the
/// published reason differs.
struct HostStateInputs<'a> {
    closing: bool,
    running: bool,
    preparing: bool,
    waiting: bool,
    desired_revision: u64,
    active_revision: Option<u64>,
    plan_revision: Option<u64>,
    owner_generation: u64,
    resource_generation: u64,
    timeline: Option<OwnerTimeline>,
    update: UpdateSource<'a>,
    fault: &'a Option<Diagnostic>,
    cleanup_error: &'a Option<BackendError>,
    plugin_faults: PluginFaultsSource<'a>,
    plugin_init_failures: Option<&'a BTreeMap<moiren_core::graph::NodeId, String>>,
}

/// The borrowed shape of [`UpdateState`]: equality against the published
/// state needs no clone; only a real `Blocked` change clones its reason.
enum UpdateSource<'a> {
    Blocked(u64, &'a Diagnostic),
    Pending(u64),
    Preparing(u64),
    Idle,
}

impl HostStateInputs<'_> {
    /// Field-by-field compare-and-write. Returns whether any field changed;
    /// a `false` return means the call cloned and allocated nothing.
    fn apply_to(self, state: &mut HostSnapshot) -> bool {
        let mut changed = false;
        let host = if self.closing {
            HostState::Closing
        } else {
            HostState::Open
        };
        let execution = if self.running {
            ExecutionState::Running
        } else if self.waiting {
            ExecutionState::WaitingForResources
        } else if self.preparing {
            ExecutionState::Preparing
        } else {
            ExecutionState::Dormant
        };
        changed |= write_if_changed(&mut state.host, host);
        changed |= write_if_changed(&mut state.execution, execution);
        changed |= write_if_changed(&mut state.desired_revision, self.desired_revision);
        changed |= write_if_changed(&mut state.active_revision, self.active_revision);
        changed |= write_if_changed(&mut state.plan_revision, self.plan_revision);
        changed |= write_if_changed(&mut state.owner_generation, self.owner_generation);
        changed |= write_if_changed(&mut state.resource_generation, self.resource_generation);
        changed |= write_if_changed(&mut state.timeline, self.timeline);
        if state.fault != *self.fault {
            state.fault = self.fault.clone();
            changed = true;
        }
        if state.cleanup_error != *self.cleanup_error {
            state.cleanup_error = self.cleanup_error.clone();
            changed = true;
        }
        match self.plugin_faults {
            PluginFaultsSource::Empty => {
                if !state.plugin_faults.is_empty() {
                    state.plugin_faults.clear();
                    changed = true;
                }
            }
            PluginFaultsSource::Bindings(bindings) => {
                let nonzero = bindings.plugin_faults().filter(|&(_, count)| count != 0);
                if !state
                    .plugin_faults
                    .iter()
                    .map(|(&node, &count)| (node, count))
                    .eq(nonzero)
                {
                    state.plugin_faults.clear();
                    state
                        .plugin_faults
                        .extend(bindings.plugin_faults().filter(|&(_, count)| count != 0));
                    changed = true;
                }
            }
        }
        match self.plugin_init_failures {
            Some(failures) if state.plugin_init_failures != *failures => {
                state.plugin_init_failures = failures.clone();
                changed = true;
            }
            None if !state.plugin_init_failures.is_empty() => {
                state.plugin_init_failures.clear();
                changed = true;
            }
            _ => {}
        }
        match self.update {
            UpdateSource::Blocked(graph_revision, reason) => match &state.update {
                UpdateState::Blocked {
                    graph_revision: published_revision,
                    reason: published_reason,
                } if *published_revision == graph_revision && published_reason == reason => {}
                _ => {
                    state.update = UpdateState::Blocked {
                        graph_revision,
                        reason: reason.clone(),
                    };
                    changed = true;
                }
            },
            UpdateSource::Pending(graph_revision) => {
                changed |=
                    write_if_changed(&mut state.update, UpdateState::Pending(graph_revision));
            }
            UpdateSource::Preparing(graph_revision) => {
                changed |=
                    write_if_changed(&mut state.update, UpdateState::Preparing(graph_revision));
            }
            UpdateSource::Idle => {
                changed |= write_if_changed(&mut state.update, UpdateState::Idle);
            }
        }
        changed
    }
}

/// Compare-and-write for one `PartialEq` field: writes only on a difference
/// and reports whether it did.
fn write_if_changed<T: PartialEq>(slot: &mut T, value: T) -> bool {
    if *slot != value {
        *slot = value;
        true
    } else {
        false
    }
}

impl<S: ProcessingSample> Supervisor<S> {
    pub(super) fn publish_snapshot(&mut self) {
        let closing = self.closing();
        let active = self.active.as_ref().filter(|active| active.confirmed);
        let update = if let Some((basis, reason)) = &self.blocked {
            if *basis == self.basis() {
                UpdateSource::Blocked(basis.graph, reason)
            } else {
                UpdateSource::Idle
            }
        } else if let Some(candidate) = &self.pending {
            UpdateSource::Pending(candidate.graph)
        } else if let Some((basis, _)) = &self.preparing {
            UpdateSource::Preparing(basis.graph)
        } else {
            UpdateSource::Idle
        };
        let waiting = self.unavailable()
            || matches!(
                &update,
                UpdateSource::Blocked(_, Diagnostic::Backend(error))
                    if error.is_resource_wait()
            );
        let timeline = active.and_then(|active| {
            active
                .owner
                .timeline()
                .filter(|timeline| (timeline.revision, timeline.epoch) == active.control.identity())
        });
        let plugin_faults = match active {
            Some(active) => PluginFaultsSource::Bindings(&active.bindings),
            None => PluginFaultsSource::Empty,
        };
        let mut snapshot = self
            .shared
            .snapshot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        // Publish both projects and metadata while holding the same lock.
        // `desired_dirty` and `Arc::ptr_eq` avoid deep `EngineProject`
        // equality checks on every 1 ms poll tick (audit 04-7).
        if self.desired_dirty {
            snapshot.desired = Arc::new(self.project.clone());
            self.desired_dirty = false;
        }
        match (&mut snapshot.active, active) {
            (Some(current), Some(active)) if Arc::ptr_eq(current, &active.project) => {}
            (slot, active) => *slot = active.map(|active| Arc::clone(&active.project)),
        }
        // Audit 04-7: the metadata layer is written field by field only where
        // a source changed, so an unchanged tick stops re-cloning fault
        // strings and re-collecting the plugin maps. The published content is
        // identical to the wholesale rebuild this replaces; every field of
        // `HostSnapshot` must stay covered by `HostStateInputs`.
        let inputs = HostStateInputs {
            closing,
            running: active.is_some(),
            preparing: self.preparing.is_some() || self.active.is_some(),
            waiting,
            desired_revision: self.desired,
            active_revision: active.map(|active| active.graph),
            plan_revision: active.map(|active| active.control.identity().0),
            owner_generation: self.owner_generation,
            resource_generation: self.resources,
            timeline,
            update,
            fault: &self.fault,
            cleanup_error: &self.cleanup_error,
            plugin_faults,
            plugin_init_failures: active.map(|active| active.bindings.plugin_init_failures()),
        };
        inputs.apply_to(&mut snapshot.state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static NO_FAULT: Option<Diagnostic> = None;
    static NO_CLEANUP_ERROR: Option<BackendError> = None;

    fn idle_inputs() -> HostStateInputs<'static> {
        HostStateInputs {
            closing: false,
            running: true,
            preparing: false,
            waiting: false,
            desired_revision: 1,
            active_revision: Some(1),
            plan_revision: Some(7),
            owner_generation: 1,
            resource_generation: 0,
            timeline: Some(OwnerTimeline {
                epoch: 1,
                revision: 7,
                frame: 480,
            }),
            update: UpdateSource::Idle,
            fault: &NO_FAULT,
            cleanup_error: &NO_CLEANUP_ERROR,
            plugin_faults: PluginFaultsSource::Empty,
            plugin_init_failures: None,
        }
    }

    fn fresh_state() -> HostSnapshot {
        HostSnapshot {
            host: HostState::Opening,
            execution: ExecutionState::Dormant,
            desired_revision: 0,
            active_revision: None,
            plan_revision: None,
            owner_generation: 0,
            resource_generation: 0,
            timeline: None,
            update: UpdateState::Idle,
            fault: None,
            plugin_faults: BTreeMap::new(),
            plugin_init_failures: BTreeMap::new(),
            cleanup_error: None,
        }
    }

    /// Audit 04-7 acceptance: identical sources rewrite nothing (the `false`
    /// return — the allocation-free idle tick), and any source change writes
    /// exactly the fields that moved.
    #[test]
    fn unchanged_inputs_rewrite_nothing_and_changed_inputs_replace_fields() {
        let mut state = fresh_state();
        assert!(idle_inputs().apply_to(&mut state), "first publish writes");
        let settled = state.clone();
        assert!(
            !idle_inputs().apply_to(&mut state),
            "unchanged sources must not rewrite"
        );
        assert_eq!(state, settled, "unchanged sources must not move content");

        // A fault appears: the fault field moves, its siblings stay.
        let fault = Some(Diagnostic::Fault(FaultReason::PreparationPanicked));
        let mut faulted = idle_inputs();
        faulted.fault = &fault;
        assert!(faulted.apply_to(&mut state));
        assert_eq!(
            state.fault,
            Some(Diagnostic::Fault(FaultReason::PreparationPanicked))
        );
        assert_eq!(state.execution, settled.execution);
        assert_eq!(state.active_revision, settled.active_revision);

        // The fault clears again: back to the settled snapshot, no rewrite.
        let mut cleared = idle_inputs();
        cleared.fault = &NO_FAULT;
        assert!(cleared.apply_to(&mut state));
        assert_eq!(state, settled);

        // A blocked update with a new reason clones the reason; the same
        // reason on the next tick leaves the state untouched.
        let reason = Diagnostic::Backend(BackendError::Failed("resources gone".into()));
        let mut blocked = idle_inputs();
        blocked.update = UpdateSource::Blocked(2, &reason);
        assert!(blocked.apply_to(&mut state));
        let blocked_state = state.clone();
        let mut blocked_again = idle_inputs();
        blocked_again.update = UpdateSource::Blocked(2, &reason);
        assert!(!blocked_again.apply_to(&mut state));
        assert_eq!(state, blocked_state);

        // Plugin init failures appear and are cleared when the plan ends.
        let mut graph = moiren_core::graph::LogicalGraph::new();
        let node = graph
            .create_node(moiren_core::graph::NodeKind::Gain, 2)
            .unwrap();
        let mut failures = BTreeMap::new();
        failures.insert(node, "init failed".into());
        let mut failing = idle_inputs();
        failing.plugin_init_failures = Some(&failures);
        assert!(failing.apply_to(&mut state));
        assert_eq!(state.plugin_init_failures, failures);
        let mut failing_again = idle_inputs();
        failing_again.plugin_init_failures = Some(&failures);
        assert!(!failing_again.apply_to(&mut state));
        assert!(idle_inputs().apply_to(&mut state));
        assert!(state.plugin_init_failures.is_empty());
    }
}
