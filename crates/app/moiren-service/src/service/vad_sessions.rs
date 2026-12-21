use super::*;
use moiren_core::graph::NodeId;
use moiren_engine::node::VirtualEndpointId;
use moiren_windows_sessions::session_mixer::{EndpointSessions, MoveApplication, SessionWrite};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::AtomicBool,
};

pub type SessionSnapshot = Arc<BTreeMap<String, EndpointSessions>>;

#[derive(Default)]
pub(super) struct RouteControl {
    next_token: u64,
    monitoring: BTreeSet<VirtualEndpointId>,
    pending: BTreeMap<u64, PendingMove>,
    applied: BTreeMap<(VirtualEndpointId, String), AppliedMove>,
}

#[derive(Clone, PartialEq, Eq)]
struct RouteEndpoint {
    mmdevice: String,
    native: [u64; 3],
    binding: Option<NodeId>,
}

struct AppliedMove {
    source: RouteEndpoint,
    target_id: VirtualEndpointId,
    target: RouteEndpoint,
}

struct PendingMove {
    key: (VirtualEndpointId, String),
    target_id: VirtualEndpointId,
    source: RouteEndpoint,
    target: RouteEndpoint,
    cancel: Arc<AtomicBool>,
}

impl ServiceContext {
    pub(super) fn set_vad_application_monitoring(&mut self, devices: Vec<VirtualEndpointId>) {
        self.vad_route_control.monitoring = devices.into_iter().collect();
    }

    fn route_endpoint(&self, id: VirtualEndpointId) -> Option<RouteEndpoint> {
        let intent = self
            .graph
            .snapshot_ref()
            .exports
            .iter()
            .find(|intent| intent.endpoint_id == id)?;
        let (mmdevice, native) = self.session_endpoint(intent)?;
        Some(RouteEndpoint {
            mmdevice: mmdevice.to_owned(),
            native,
            binding: intent.binding,
        })
    }

    pub(super) fn cancel_stale_vad_moves(&self) {
        for pending in self.vad_route_control.pending.values() {
            if self.route_endpoint(pending.key.0).as_ref() != Some(&pending.source)
                || self.route_endpoint(pending.target_id).as_ref() != Some(&pending.target)
            {
                pending.cancel.store(true, Ordering::Release);
            }
        }
    }

    fn retire_stale_applied_moves(&mut self) {
        let stale: Vec<_> =
            self.vad_route_control
                .applied
                .iter()
                .filter_map(|(key, applied)| {
                    let row_returned = self
                        .vad_sessions
                        .as_ref()
                        .and_then(|sessions| sessions.get(&applied.source.mmdevice))
                        .is_some_and(|sessions| {
                            sessions
                                .rows
                                .iter()
                                .any(|row| row.key == key.1 && row.active)
                        });
                    (row_returned
                        || self.route_endpoint(key.0).as_ref() != Some(&applied.source)
                        || self.route_endpoint(applied.target_id).as_ref() != Some(&applied.target)
                        || self.vad_application_moves.get(key).is_none_or(|result| {
                            result.status != VadApplicationMoveStatus::Applied
                        }))
                    .then(|| key.clone())
                })
                .collect();
        for key in stale {
            self.vad_route_control.applied.remove(&key);
            if self
                .vad_application_moves
                .get(&key)
                .is_some_and(|result| result.status == VadApplicationMoveStatus::Applied)
            {
                Arc::make_mut(&mut self.vad_application_moves).remove(&key);
            }
        }
    }

    pub(super) fn session_endpoint(&self, intent: &ExportIntent) -> Option<(&str, [u64; 3])> {
        if !self.exports.available
            || !intent.enabled
            || intent.direction != ExportDirection::Playback
        {
            return None;
        }
        let observed = self.exports.observations.get(&intent.endpoint_id)?;
        if observed.resource != ExportResourceState::Present
            || observed.intent.name != intent.name
            || observed.intent.channels != intent.channels
            || observed.intent.direction != intent.direction
        {
            return None;
        }
        let name = self.exports.windows_names.get(&intent.endpoint_id)?;
        Some((name.mmdevice_id.as_deref()?, name.native_identity))
    }
}

impl super::managed::ManagedDriver {
    pub(super) fn poll_vad_sessions(&mut self, c: &mut ServiceContext) {
        let Some(worker) = self.vad_session_worker.as_ref() else {
            c.vad_sessions = None;
            return;
        };
        let endpoints = c
            .graph
            .snapshot_ref()
            .exports
            .iter()
            .filter_map(|intent| c.session_endpoint(intent))
            .map(|(id, native)| (id.to_owned(), native))
            .collect();
        worker.set_endpoints(endpoints);
        worker.set_monitoring(
            c.vad_route_control
                .monitoring
                .iter()
                .filter_map(|id| c.route_endpoint(*id).map(|endpoint| endpoint.mmdevice))
                .collect(),
        );
        c.cancel_stale_vad_moves();
        let (snapshot, updates) = worker.snapshot_and_move_updates();
        c.vad_sessions = Some(snapshot);
        for (token, status) in updates {
            let Some(pending) = c.vad_route_control.pending.get(&token) else {
                continue;
            };
            let source_changed = c.route_endpoint(pending.key.0).as_ref() != Some(&pending.source);
            let target_changed =
                c.route_endpoint(pending.target_id).as_ref() != Some(&pending.target);
            let status = match status {
                VadApplicationMoveStatus::Failed(
                    VadApplicationMoveFailure::PartialWrite
                    | VadApplicationMoveFailure::SavedButUnconfirmed
                    | VadApplicationMoveFailure::StreamNotObserved,
                ) => status,
                VadApplicationMoveStatus::WaitingForStream | VadApplicationMoveStatus::Applied
                    if source_changed || target_changed =>
                {
                    VadApplicationMoveStatus::Failed(VadApplicationMoveFailure::SavedButUnconfirmed)
                }
                _ if source_changed => {
                    VadApplicationMoveStatus::Failed(VadApplicationMoveFailure::SourceChanged)
                }
                _ if target_changed => {
                    VadApplicationMoveStatus::Failed(VadApplicationMoveFailure::TargetChanged)
                }
                _ => status,
            };
            let key = pending.key.clone();
            let target = pending.target_id;
            if status != VadApplicationMoveStatus::WaitingForStream {
                let pending = c
                    .vad_route_control
                    .pending
                    .remove(&token)
                    .expect("known move token");
                if status == VadApplicationMoveStatus::Applied {
                    c.vad_route_control.applied.insert(
                        key.clone(),
                        AppliedMove {
                            source: pending.source,
                            target_id: pending.target_id,
                            target: pending.target,
                        },
                    );
                }
            }
            c.record_vad_move(key, VadApplicationMoveResult { target, status });
        }
        c.retire_stale_applied_moves();
    }

    pub(super) fn move_vad_application(&self, c: &mut ServiceContext, request: VadApplicationMove) {
        let key = (request.source, request.row_key.clone());
        if c.vad_route_control
            .pending
            .values()
            .any(|pending| pending.key == key)
        {
            return;
        }
        let mut enqueue = || {
            let worker = self
                .vad_session_worker
                .as_ref()
                .ok_or(VadApplicationMoveFailure::Unavailable)?;
            let source = c
                .route_endpoint(request.source)
                .filter(|endpoint| endpoint.mmdevice == request.endpoint)
                .ok_or(VadApplicationMoveFailure::SourceChanged)?;
            let target = c
                .route_endpoint(request.target)
                .filter(|endpoint| {
                    endpoint.mmdevice == request.target_endpoint
                        && endpoint.native == request.target_identity
                        && endpoint.mmdevice != source.mmdevice
                })
                .ok_or(VadApplicationMoveFailure::TargetChanged)?;
            let snapshot = c
                .vad_sessions
                .as_ref()
                .and_then(|sessions| sessions.get(&source.mmdevice))
                .filter(|sessions| {
                    sessions.native_identity == source.native
                        && sessions.generation == request.generation
                })
                .ok_or(VadApplicationMoveFailure::SourceChanged)?;
            if !snapshot.rows.iter().any(|row| {
                row.key == request.row_key && row.instances == request.instances && row.can_move
            }) {
                return Err(VadApplicationMoveFailure::SourceChanged);
            }
            let token = c
                .vad_route_control
                .next_token
                .checked_add(1)
                .ok_or(VadApplicationMoveFailure::Busy)?;
            let cancel = worker.queue_move(MoveApplication {
                token,
                endpoint: request.endpoint.clone(),
                generation: request.generation,
                row_key: request.row_key.clone(),
                instances: request.instances.clone(),
                target: request.target_endpoint.clone(),
                target_identity: request.target_identity,
            })?;
            c.vad_route_control.next_token = token;
            c.vad_route_control.pending.insert(
                token,
                PendingMove {
                    key: key.clone(),
                    target_id: request.target,
                    source,
                    target,
                    cancel,
                },
            );
            Ok(())
        };
        let status = match enqueue() {
            Ok(()) => VadApplicationMoveStatus::Pending,
            Err(error) => VadApplicationMoveStatus::Failed(error),
        };
        c.record_vad_move(
            key,
            VadApplicationMoveResult {
                target: request.target,
                status,
            },
        );
    }

    pub(super) fn reset_vad_application_clip(
        &self,
        c: &ServiceContext,
        device: VirtualEndpointId,
        endpoint: String,
        generation: u64,
        instances: Vec<String>,
    ) {
        if let Some(worker) = &self.vad_session_worker
            && let Some(current) = c
                .route_endpoint(device)
                .filter(|current| current.mmdevice == endpoint)
            && c.vad_sessions
                .as_ref()
                .and_then(|sessions| sessions.get(&endpoint))
                .is_some_and(|sessions| {
                    sessions.native_identity == current.native && sessions.generation == generation
                })
        {
            worker.reset_clip(endpoint, generation, instances);
        }
    }

    pub(super) fn write_vad_application(&self, c: &ServiceContext, request: VadApplicationWrite) {
        let VadApplicationWrite {
            device,
            endpoint,
            generation,
            instances,
            value,
        } = request;
        let Some(worker) = &self.vad_session_worker else {
            return;
        };
        let Some(intent) = c
            .graph
            .snapshot_ref()
            .exports
            .iter()
            .find(|intent| intent.endpoint_id == device)
        else {
            return;
        };
        let Some((current, native)) = c.session_endpoint(intent) else {
            return;
        };
        if current != endpoint
            || !c
                .vad_sessions
                .as_ref()
                .and_then(|sessions| sessions.get(current))
                .is_some_and(|sessions| {
                    sessions.native_identity == native && sessions.generation == generation
                })
        {
            return;
        }
        let value = match value {
            VadApplicationValue::Volume(volume) => SessionWrite::Volume(volume),
            VadApplicationValue::Mute(muted) => SessionWrite::Mute(muted),
        };
        if !worker.write(endpoint, generation, instances, value) {
            log::debug!("VAD audio session write request was not queued");
        }
    }
}
