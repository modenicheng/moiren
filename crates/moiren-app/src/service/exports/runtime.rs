//! Bounded lifecycle work shared by the managed driver and fake-adapter tests.
//! Only the adapter's atomic admission invalidation runs on the service pump.
use super::reconcile::same_resource;
use super::*;
use crate::service::{CompletionPermit, JobPool, JobPriority};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

#[cfg(windows)]
mod usbip;
#[cfg(windows)]
pub(crate) use usbip::UsbipAdapter;

type DriverStamp = [u64; 5];

// Native adapters and portable fake adapters consume these work records.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) struct Dispatch {
    pub action: ExportAction,
    expected: Option<DriverStamp>,
}
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) struct Work {
    pub actions: Vec<Dispatch>,
    pub revision: Option<u64>,
    pub ticket: u64,
    pub drained: bool,
    pub shutdown: bool,
}
struct NativeObservation {
    intent: ExportIntent,
    snapshot: Option<DriverStamp>,
    windows_name: Option<WindowsEndpointNameObservation>,
    resource: ExportResourceState,
    gate_open: bool,
    allow_default: bool,
    can_open: bool,
    issue: Option<ExportIssue>,
    error: Option<String>,
}
pub(crate) struct Batch {
    observations: Vec<NativeObservation>,
    pub errors: Vec<String>,
}
pub(crate) trait Adapter: Send + Sync {
    /// No IO, waiting, or locks shared with control/PCM workers.
    fn authorize(&self, revision: Option<u64>) -> u64;
    fn execute(&self, work: Work) -> Batch;
    fn microphone_available(&self) -> bool {
        true
    }
    fn default_eligibility(&self) -> bool {
        true
    }
    /// Whether a display-name change keeps the Windows device instance. Only
    /// adapters that can edit the endpoint's persistent property store may.
    fn rename_in_place(&self) -> bool {
        false
    }
}

pub(crate) struct Runtime {
    pub(crate) adapter: Option<Arc<dyn Adapter>>,
    in_flight: bool,
    native_empty: bool,
    shutdown_in_flight: bool,
    shutdown_complete: bool,
    ticket: u64,
    basis: Option<[u64; 5]>,
    stamps: BTreeMap<VirtualEndpointId, DriverStamp>,
    ready: BTreeSet<VirtualEndpointId>,
    sequence: u64,
    next_poll: Instant,
}
impl Default for Runtime {
    fn default() -> Self {
        Self {
            adapter: None,
            in_flight: false,
            native_empty: true,
            shutdown_in_flight: false,
            shutdown_complete: false,
            ticket: 0,
            basis: None,
            stamps: BTreeMap::new(),
            ready: BTreeSet::new(),
            sequence: 0,
            next_poll: Instant::now(),
        }
    }
}
impl Runtime {
    /// Only bound exports lease a PCM session from the Engine owner. An
    /// enabled, unbound endpoint remains present with its admission gate closed.
    pub fn ready_for(&self, service: &ExportService, intents: &[ExportIntent]) -> bool {
        intents
            .iter()
            .filter(|intent| intent.enabled && intent.binding.is_some())
            .all(|intent| {
                service
                    .observations
                    .get(&intent.endpoint_id)
                    .is_some_and(|o| {
                        o.resource == ExportResourceState::Present
                            && self.ready.contains(&intent.endpoint_id)
                            && same_resource(intent, &o.intent)
                            && o.allow_default == service.effective_default_eligibility(intent)
                    })
            })
    }

    pub fn revoke(&mut self) {
        if let Some(adapter) = &self.adapter {
            self.ticket = adapter.authorize(None);
        }
        self.basis = None;
        self.next_poll = Instant::now();
    }
    pub fn is_drained(&self) -> bool {
        !self.in_flight && (self.native_empty || self.shutdown_complete)
    }

    /// After Engine/PCM retirement, request revocation once and release the
    /// owning session on service teardown. Waiting for final PDO destruction
    /// here would deadlock uncertain CREATEs and client-held Removing devices.
    /// This never turns an unknown/removing observation into confirmed absence.
    pub fn shutdown_work(&self, drained: bool) -> Option<Work> {
        (drained && self.adapter.is_some() && !self.in_flight && !self.shutdown_complete).then_some(
            Work {
                actions: Vec::new(),
                revision: None,
                ticket: self.ticket,
                drained: true,
                shutdown: true,
            },
        )
    }

    pub fn complete(
        &mut self,
        service: &mut ExportService,
        result: Result<Batch, String>,
    ) -> Vec<String> {
        self.in_flight = false;
        // Every completion replaces probe evidence, including missing endpoints
        // and failed polls. Control dispatch retains its existing stamp policy.
        #[cfg(feature = "vad-integration-probe")]
        if !service.native_stamps.is_empty() {
            service.native_stamps.clear();
            service.mark_changed();
        }
        if std::mem::take(&mut self.shutdown_in_flight) {
            // Even a failed retirement attempt must permit closing the owning
            // file. Its cleanup revokes every endpoint, including unknown keys.
            self.shutdown_complete = true;
        }
        let batch = match result {
            Ok(batch) => batch,
            Err(error) => {
                self.ready.clear();
                if !service.windows_names.is_empty() {
                    service.windows_names.clear();
                    service.mark_changed();
                }
                self.revoke();
                return vec![error];
            }
        };
        // Rebuilt from the batch and swapped only on real change, so a
        // content-equal observation batch never churns the content token.
        let mut windows_names = std::collections::BTreeMap::new();
        let mut issues = BTreeMap::new();
        self.native_empty = batch
            .observations
            .iter()
            .all(|o| o.resource == ExportResourceState::Absent);
        self.stamps.clear();
        self.ready.clear();
        let mut errors = batch.errors;
        for native in batch.observations {
            let id = native.intent.endpoint_id;
            if let Some(issue) = native.issue {
                issues.insert(id, issue);
            }
            if native.resource == ExportResourceState::Absent {
                service.retry.remove(&id);
                // Confirmed absence needs no tombstone on the app side. A
                // future desired export is reconciled as a fresh CREATE.
                if service.observations.remove(&id).is_some() {
                    service.mark_changed();
                }
                continue;
            }
            if let Some(stamp) = native.snapshot {
                self.stamps.insert(native.intent.endpoint_id, stamp);
            }
            if native.resource == ExportResourceState::Present
                && native.error.is_none()
                && let (Some(name), Some(stamp)) = (&native.windows_name, native.snapshot)
                && name.native_identity == [stamp[0], stamp[1], stamp[2]]
                && name.error.is_none()
            {
                windows_names.insert(id, name.clone());
            }
            #[cfg(feature = "vad-integration-probe")]
            let native_stamp = native.snapshot.filter(|_| {
                native.error.is_none()
                    && native.resource != ExportResourceState::Unavailable
                    && native.issue.is_none()
                    && native.snapshot.is_some_and(|stamp| stamp[1] != 0)
            });
            if native.can_open && native.error.is_none() {
                self.ready.insert(native.intent.endpoint_id);
            }
            if let Some(error) = native.error {
                errors.push(error);
            }
            self.sequence = self
                .sequence
                .checked_add(1)
                .expect("export observation sequence exhausted");
            if let Err(error) = service.observe(ExportObservation {
                intent: native.intent,
                generation: self.sequence,
                resource: native.resource,
                allow_default: native.allow_default,
                gate_open: native.gate_open,
                active_revision: None,
            }) {
                errors.push(error);
            } else {
                #[cfg(feature = "vad-integration-probe")]
                if let Some(stamp) = native_stamp
                    && service.native_stamps.get(&id) != Some(&stamp)
                {
                    service.native_stamps.insert(id, stamp);
                    service.mark_changed();
                }
            }
        }
        if windows_names != service.windows_names {
            service.windows_names = windows_names;
            service.mark_changed();
        }
        if issues != service.issues {
            service.issues = issues;
            service.mark_changed();
        }
        errors
    }

    /// Projects execution state into the service's export observations. The
    /// driver poll supplies only the active revision (all `project` reads),
    /// not the deep graph snapshot.
    pub fn project(
        &mut self,
        service: &mut ExportService,
        active_revision: Option<u64>,
        active: &[ExportIntent],
        basis: Option<[u64; 5]>,
    ) {
        service.set_available(self.adapter.is_some());
        service.set_microphone_available(
            self.adapter
                .as_ref()
                .is_some_and(|a| a.microphone_available()),
        );
        service.set_default_eligibility(
            self.adapter
                .as_ref()
                .is_none_or(|a| a.default_eligibility()),
        );
        service.set_rename_in_place(
            self.adapter
                .as_ref()
                .is_some_and(|adapter| adapter.rename_in_place()),
        );
        if self.basis != basis {
            self.ticket = self
                .adapter
                .as_ref()
                .map_or(0, |a| a.authorize(basis.map(|b| b[3])));
            self.basis = basis;
        }
        let mut projected = false;
        for observation in service.observations.values_mut() {
            // The settled steady state re-derives the same admission every
            // poll; write (and advance the content token) only on change.
            let mut next = (None, observation.intent.binding);
            if observation.resource == ExportResourceState::Present
                && self.ready.contains(&observation.intent.endpoint_id)
                && let Some(intent) = active.iter().find(|i| {
                    i.enabled && i.binding.is_some() && same_resource(i, &observation.intent)
                })
                && let Some(basis) = basis
                && active_revision == Some(basis[3])
                && observation.allow_default
                    == (!service.default_unsupported
                        && service
                            .authorizations
                            .get(&intent.endpoint_id)
                            .copied()
                            .unwrap_or(false))
            {
                next = (Some(basis[3]), intent.binding);
            }
            if observation.active_revision != next.0 || observation.intent.binding != next.1 {
                observation.active_revision = next.0;
                observation.intent.binding = next.1;
                projected = true;
            }
        }
        if projected {
            service.mark_changed();
        }
    }

    pub fn work(
        &mut self,
        service: &ExportService,
        exports: &[ExportIntent],
        candidate_revision: u64,
        active_revision: Option<u64>,
        drained: bool,
    ) -> Option<Work> {
        if self.adapter.is_none()
            || self.in_flight
            || self.shutdown_complete
            || Instant::now() < self.next_poll
        {
            return None;
        }
        let plan = service.reconcile_for(exports, candidate_revision, active_revision);
        let actions = plan
            .actions
            .into_iter()
            .filter(|action| match action {
                ExportAction::SetGate {
                    endpoint_id,
                    open: true,
                } => {
                    self.basis.is_some()
                        && exports
                            .iter()
                            .find(|intent| intent.endpoint_id == *endpoint_id)
                            .is_some_and(|intent| {
                                self.ready_for(service, std::slice::from_ref(intent))
                            })
                }
                ExportAction::Remove { .. } => drained || service.usbip_lifecycle(),
                _ => true,
            })
            .map(|action| {
                let id = match &action {
                    ExportAction::Create { intent, .. } => intent.endpoint_id,
                    ExportAction::Remove { endpoint_id }
                    | ExportAction::Rename { endpoint_id, .. }
                    | ExportAction::SetGate { endpoint_id, .. }
                    | ExportAction::SetDefaultEligibility { endpoint_id, .. } => *endpoint_id,
                };
                Dispatch {
                    expected: self.stamps.get(&id).copied(),
                    action,
                }
            })
            .collect();
        Some(Work {
            actions,
            revision: self.basis.map(|b| b[3]),
            ticket: self.ticket,
            drained,
            shutdown: false,
        })
    }

    pub fn submit<T: Send + 'static>(
        &mut self,
        pool: &mut JobPool,
        completion: CompletionPermit<T>,
        work: Work,
        wrap: impl FnOnce(Result<Batch, String>) -> T + Send + 'static,
    ) {
        let adapter = self.adapter.as_ref().expect("available adapter").clone();
        let shutdown = work.shutdown;
        let job = Box::new(move || {
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| adapter.execute(work)))
                    .map_err(|_| {
                        "export lifecycle adapter panicked; native state remains unknown".into()
                    });
            completion.send_or_dispose(wrap(result), drop);
        });
        if pool.try_submit(JobPriority::Prepare, job).is_ok() {
            self.in_flight = true;
            self.shutdown_in_flight = shutdown;
            self.native_empty = false;
            self.next_poll = Instant::now() + Duration::from_millis(20);
        }
    }
}

#[cfg(windows)]
pub(crate) struct WindowsAdapter(pub Arc<moiren_windows_audio::vad::WindowsVadProvider>);

#[cfg(windows)]
fn native_can_open(
    transport_prepared: bool,
    snapshot: Option<moiren_windows_audio::vad::EndpointSnapshot>,
) -> bool {
    use moiren_windows_audio::vad::PdoState;
    // Admission enables a prepared owner, not an external client's PCM stream.
    transport_prepared
        && snapshot.is_some_and(|s| {
            s.state() == PdoState::Present && s.policy_prepared() && s.audio_ready()
        })
}

#[cfg(windows)]
impl Adapter for WindowsAdapter {
    fn authorize(&self, revision: Option<u64>) -> u64 {
        self.0.set_active_revision(revision)
    }
    fn execute(&self, work: Work) -> Batch {
        use moiren_engine::host::BackendError as EngineBackendError;
        use moiren_windows_audio::vad::{Channels, Intent, PdoState};
        let dispatched = |result| match result {
            Ok(()) | Err(EngineBackendError::Cancelled) => Ok(()),
            Err(error) => Err(error.to_string()),
        };
        let mut errors = Vec::new();
        if work.shutdown {
            self.0.set_active_revision(None);
            // No Engine/PCM owner remains. Close known gates before requesting
            // removal; do not wait for an external client to release its PDO.
            for view in self.0.export_observations() {
                if let Some(snapshot) = view.snapshot
                    && snapshot.gate_open()
                    && let Err(error) =
                        self.0
                            .set_export_gate(view.spec.id, snapshot_stamp(snapshot), false, 0, 0)
                {
                    errors.push(error.to_string());
                }
            }
            // Gate close advances the epoch. Re-query rather than retire with
            // the old stamp. Unknown CREATEs are cleaned by last-file cleanup.
            for view in self.0.export_observations() {
                if let Some(snapshot) = view.snapshot
                    && matches!(snapshot.state(), PdoState::Creating | PdoState::Present)
                    && !snapshot.gate_open()
                    && let Err(error) = self.0.retire_export(view.spec.id, snapshot_stamp(snapshot))
                {
                    errors.push(error.to_string());
                }
            }
        }
        for dispatch in work.actions {
            let result = match dispatch.action {
                ExportAction::Create {
                    intent,
                    allow_default,
                } => {
                    let direction = match intent.direction {
                        ExportDirection::Playback => Intent::Playback,
                        ExportDirection::Microphone => Intent::Microphone,
                    };
                    Channels::try_from(intent.channels as u32)
                        .map_err(|e| e.to_string())
                        .and_then(|channels| {
                            self.0
                                .create_export(
                                    intent.endpoint_id,
                                    direction,
                                    channels,
                                    &intent.name,
                                    allow_default,
                                )
                                .map_err(|e| e.to_string())
                        })
                }
                ExportAction::SetGate { endpoint_id, open } => dispatch
                    .expected
                    .ok_or_else(|| "export snapshot is unknown; gate dispatch refused".to_string())
                    .and_then(|expected| {
                        dispatched(self.0.set_export_gate(
                            endpoint_id,
                            expected,
                            open,
                            work.revision.unwrap_or(0),
                            work.ticket,
                        ))
                    }),
                ExportAction::Remove { endpoint_id } if work.drained => dispatch
                    .expected
                    .ok_or_else(|| {
                        "export snapshot is unknown; retirement remains pending".to_string()
                    })
                    .and_then(|expected| dispatched(self.0.retire_export(endpoint_id, expected))),
                ExportAction::Rename { .. } => {
                    Err("in-place export rename is not supported by the native VAD adapter".into())
                }
                _ => Err("export retirement requires a drained owner".into()),
            };
            if let Err(error) = result {
                errors.push(error);
            }
        }
        let provider_views = self.0.export_observations();
        let name_targets = provider_views
            .iter()
            .map(|view| moiren_windows_audio::vad::VadEndpointNameTarget {
                endpoint_id: view.spec.id,
                intent: view.spec.intent,
                snapshot: view.snapshot,
                removing: view.removing,
                error: view.error.clone(),
            })
            .collect::<Vec<_>>();
        let windows_names = self.0.export_name_observations(&name_targets);
        let observations = provider_views
            .into_iter()
            .map(|view| {
                let resource = match view.snapshot.map(|s| s.state()) {
                    Some(PdoState::Removed) => ExportResourceState::Absent,
                    Some(PdoState::Removing) => ExportResourceState::Removing,
                    _ if view.removing => ExportResourceState::Removing,
                    Some(PdoState::Present) => ExportResourceState::Present,
                    _ => ExportResourceState::Creating,
                };
                let snapshot = view.snapshot.map(|s| {
                    [
                        s.pdo_token().get(),
                        s.session_epoch(),
                        s.endpoint_generation(),
                        s.stream_generation(),
                        s.gate_epoch(),
                    ]
                });
                let windows_name = windows_names
                    .iter()
                    .find(|name| name.endpoint_id == view.spec.id)
                    .map(|name| WindowsEndpointNameObservation {
                        native_identity: name.native_identity,
                        observed_qpc_100ns: name.observed_qpc_100ns,
                        mmdevice_id: name.mmdevice_id.clone(),
                        name: name.name.clone(),
                        error: name.error.clone(),
                    });
                NativeObservation {
                    intent: ExportIntent {
                        endpoint_id: view.spec.id,
                        name: view.spec.name,
                        direction: if view.spec.intent == Intent::Playback {
                            ExportDirection::Playback
                        } else {
                            ExportDirection::Microphone
                        },
                        channels: view.spec.channels as usize,
                        enabled: true,
                        binding: None,
                    },
                    snapshot,
                    windows_name,
                    resource,
                    gate_open: view.snapshot.is_some_and(|s| s.gate_open()),
                    allow_default: view.spec.allow_default,
                    can_open: native_can_open(view.transport_prepared, view.snapshot),
                    issue: None,
                    error: view.error,
                }
            })
            .collect();
        Batch {
            observations,
            errors,
        }
    }
}

#[cfg(windows)]
fn snapshot_stamp(snapshot: moiren_windows_audio::vad::EndpointSnapshot) -> DriverStamp {
    [
        snapshot.pdo_token().get(),
        snapshot.session_epoch(),
        snapshot.endpoint_generation(),
        snapshot.stream_generation(),
        snapshot.gate_epoch(),
    ]
}

#[cfg(test)]
pub(crate) mod tests;
