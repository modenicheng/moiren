//! Native Windows export lifecycle adapter over the engine's VAD provider.
//! Split out of `runtime` so the portable export runtime stays
//! platform-neutral; admission and stamping helpers live beside the adapter.
use super::runtime::{Adapter, Batch, DriverStamp, NativeObservation, Work};
use super::*;
use std::sync::Arc;

pub(crate) struct WindowsAdapter(pub Arc<moiren_windows_audio::vad::WindowsVadProvider>);

pub(super) fn native_can_open(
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

fn snapshot_stamp(snapshot: moiren_windows_audio::vad::EndpointSnapshot) -> DriverStamp {
    [
        snapshot.pdo_token().get(),
        snapshot.session_epoch(),
        snapshot.endpoint_generation(),
        snapshot.stream_generation(),
        snapshot.gate_epoch(),
    ]
}
