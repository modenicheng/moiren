use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportResourceState {
    Unavailable,
    Absent,
    Creating,
    Present,
    Removing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportIssue {
    MissingUsbip,
    UsbipDeviceLost,
    UsbipAttachFailed,
    WindowsDisabled,
    CheckingWindows,
}

impl ExportIssue {
    pub fn retryable(self) -> bool {
        matches!(
            self,
            Self::MissingUsbip | Self::UsbipDeviceLost | Self::UsbipAttachFailed
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportObservation {
    pub intent: ExportIntent,
    /// Monotonic control-adapter observation sequence, including after removal.
    pub generation: u64,
    pub resource: ExportResourceState,
    pub allow_default: bool,
    pub gate_open: bool,
    /// Reported only after Engine confirms the graph that supplies this resource.
    pub active_revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportAction {
    Create {
        intent: ExportIntent,
        allow_default: bool,
    },
    /// Change the Windows display name of an endpoint that stays bound to the
    /// same device instance, so per-device volume, default roles and app
    /// routing survive.
    Rename {
        endpoint_id: VirtualEndpointId,
        name: String,
    },
    Remove {
        endpoint_id: VirtualEndpointId,
    },
    SetDefaultEligibility {
        endpoint_id: VirtualEndpointId,
        allow_default: bool,
    },
    SetGate {
        endpoint_id: VirtualEndpointId,
        open: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportReconcilePlan {
    pub candidate_revision: u64,
    pub available: bool,
    pub actions: Vec<ExportAction>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportStatus {
    pub intent: ExportIntent,
    /// Exact Windows MMDevice evidence for the current native endpoint identity.
    pub windows_name: Option<WindowsEndpointNameObservation>,
    pub resource: ExportResourceState,
    pub issue: Option<ExportIssue>,
    pub allow_default: bool,
    pub gate_open: bool,
    pub active_revision: Option<u64>,
    /// Last validated native [pdo, session, endpoint, stream, gate] observation.
    /// Read-only probe evidence; it grants no readiness or gate authority.
    /// Defined on the published status because the UI reads it; the
    /// feature-gated `exports::probe` module owns its production.
    #[cfg(feature = "vad-integration-probe")]
    pub native_stamp: Option<[u64; 5]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsEndpointNameObservation {
    pub native_identity: [u64; 3],
    pub observed_qpc_100ns: Option<u64>,
    pub mmdevice_id: Option<String>,
    pub name: Option<String>,
    pub error: Option<String>,
}

/// Attributes that require a distinct Windows device. The display name is
/// deliberately absent: it is metadata that an in-place-capable adapter edits
/// on the existing endpoint.
pub(super) fn same_shape(a: &ExportIntent, b: &ExportIntent) -> bool {
    a.endpoint_id == b.endpoint_id && a.direction == b.direction && a.channels == b.channels
}

pub(super) fn same_resource(a: &ExportIntent, b: &ExportIntent) -> bool {
    same_shape(a, b) && a.name == b.name
}

fn confirms_active(observation: &ExportObservation, active_revision: Option<u64>) -> bool {
    observation.resource == ExportResourceState::Present
        && observation.intent.enabled
        && observation.intent.binding.is_some()
        && observation.active_revision.is_some()
        && observation.active_revision == active_revision
}

impl ExportService {
    /// A plan is desired work, not evidence that an operation has started.
    /// Adapters must recheck its revision before dispatch and publish actual
    /// creating/present/removing observations independently of gate/audio state.
    pub fn reconcile(&self, graph: &super::super::GraphSnapshot) -> ExportReconcilePlan {
        self.reconcile_for(
            &graph.exports,
            graph.candidate_revision,
            graph.active_revision,
        )
    }

    /// The projection [`Self::reconcile`] reads, without requiring the deep
    /// graph snapshot: export reconciliation consults only the export list
    /// and revisions. The driver poll supplies these directly so a read-only
    /// poll never deep-copies the topology.
    pub(super) fn reconcile_for(
        &self,
        exports: &[ExportIntent],
        candidate_revision: u64,
        active_revision: Option<u64>,
    ) -> ExportReconcilePlan {
        let mut plan = ExportReconcilePlan {
            candidate_revision,
            available: self.available,
            actions: Vec::new(),
        };
        if !self.available {
            return plan;
        }
        for observation in self.observations.values() {
            let id = observation.intent.endpoint_id;
            let desired = exports
                .iter()
                .find(|intent| intent.endpoint_id == id && intent.enabled);
            let retained = desired.is_some_and(|intent| same_resource(intent, &observation.intent));
            // A name-only change is metadata when the adapter can edit the
            // existing endpoint: keep the Windows device instance (and its
            // volume, default role and app routing) and wait for it to become
            // present instead of forcing a remove/create cycle.
            let shape_same = desired.is_some_and(|intent| same_shape(intent, &observation.intent));
            if self.rename_in_place && shape_same && !retained {
                match observation.resource {
                    ExportResourceState::Present => {
                        if let Some(intent) = desired {
                            plan.actions.push(ExportAction::Rename {
                                endpoint_id: id,
                                name: intent.name.clone(),
                            });
                        }
                        continue;
                    }
                    ExportResourceState::Creating => continue,
                    _ => {}
                }
            }
            let active = confirms_active(observation, active_revision);
            let allow_default = self.effective_default_eligibility(&observation.intent);
            let rebuild = retained
                && matches!(
                    observation.resource,
                    ExportResourceState::Creating | ExportResourceState::Present
                )
                && allow_default != observation.allow_default;
            if (!active || self.usbip_lifecycle())
                && match observation.resource {
                    ExportResourceState::Creating | ExportResourceState::Present => {
                        !retained || rebuild
                    }
                    ExportResourceState::Unavailable => !retained || self.retry.contains(&id),
                    _ => false,
                }
            {
                plan.actions.push(if observation.gate_open {
                    ExportAction::SetGate {
                        endpoint_id: id,
                        open: false,
                    }
                } else {
                    ExportAction::Remove { endpoint_id: id }
                });
            } else if retained && observation.resource == ExportResourceState::Present {
                // Admission belongs to the binding confirmed by the engine.
                // An unapplied candidate may already contain a different one.
                if observation.gate_open && (!active || rebuild) {
                    plan.actions.push(ExportAction::SetGate {
                        endpoint_id: id,
                        open: false,
                    });
                } else if !observation.gate_open && active && !rebuild {
                    plan.actions.push(ExportAction::SetGate {
                        endpoint_id: id,
                        open: true,
                    });
                }
            }
        }
        for intent in exports
            .iter()
            .filter(|intent| intent.enabled && self.supports(intent.direction))
        {
            if self
                .observations
                .get(&intent.endpoint_id)
                .is_none_or(|observation| observation.resource == ExportResourceState::Absent)
            {
                plan.actions.push(ExportAction::Create {
                    intent: intent.clone(),
                    allow_default: self.effective_default_eligibility(intent),
                });
            }
        }
        plan
    }

    pub fn statuses(&self, graph: &super::super::GraphSnapshot) -> Vec<ExportStatus> {
        self.statuses_for(&graph.exports, graph.active_revision)
    }

    /// The projection [`Self::statuses`] reads, without requiring the deep
    /// graph snapshot (see [`Self::reconcile_for`]).
    pub(in crate::service) fn statuses_for(
        &self,
        exports: &[ExportIntent],
        active_revision: Option<u64>,
    ) -> Vec<ExportStatus> {
        let mut intents: BTreeMap<_, _> = self
            .observations
            .iter()
            .filter(|(_, observation)| observation.resource != ExportResourceState::Absent)
            .map(|(&id, observation)| (id, observation.intent.clone()))
            .collect();
        intents.extend(
            exports
                .iter()
                .map(|intent| (intent.endpoint_id, intent.clone())),
        );
        intents
            .into_values()
            .map(|intent| {
                let observed = self.observations.get(&intent.endpoint_id);
                ExportStatus {
                    resource: if self.supports(intent.direction) {
                        observed.map_or(ExportResourceState::Absent, |value| value.resource)
                    } else {
                        ExportResourceState::Unavailable
                    },
                    issue: self.issues.get(&intent.endpoint_id).copied(),
                    allow_default: self.effective_default_eligibility(&intent),
                    gate_open: self.available && observed.is_some_and(|value| value.gate_open),
                    active_revision: observed
                        .filter(|value| {
                            self.available
                                && intent.enabled
                                && intent.binding == value.intent.binding
                                && same_resource(&intent, &value.intent)
                                && confirms_active(value, active_revision)
                        })
                        .and_then(|value| value.active_revision),
                    windows_name: self.windows_names.get(&intent.endpoint_id).cloned(),
                    #[cfg(feature = "vad-integration-probe")]
                    native_stamp: self.status_native_stamp(intent.endpoint_id),
                    intent,
                }
            })
            .collect()
    }
}
