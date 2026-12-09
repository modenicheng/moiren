use super::*;
use moiren_windows_audio::usbip_playback::{
    Direction, PlaybackDefinition, PlaybackObservation, PlaybackProblem, PlaybackProvider,
    PlaybackState,
};

pub(crate) struct UsbipAdapter(pub Arc<PlaybackProvider>);

impl Adapter for UsbipAdapter {
    fn authorize(&self, revision: Option<u64>) -> u64 {
        self.0.authorize(revision.is_some())
    }

    fn default_eligibility(&self) -> bool {
        false
    }

    fn rename_in_place(&self) -> bool {
        true
    }

    fn execute(&self, work: Work) -> Batch {
        if work.shutdown {
            self.0.shutdown();
        }
        let mut errors = Vec::new();
        for dispatch in work.actions {
            match dispatch.action {
                ExportAction::Create { intent, .. } => self.0.create(PlaybackDefinition {
                    id: intent.endpoint_id,
                    name: intent.name,
                    channels: intent.channels as u16,
                    direction: match intent.direction {
                        ExportDirection::Playback => Direction::Playback,
                        ExportDirection::Microphone => Direction::Microphone,
                    },
                }),
                ExportAction::SetGate { endpoint_id, open } => {
                    if let Some(stamp) = dispatch.expected {
                        self.0
                            .set_gate(endpoint_id, stamp[0], if open { work.ticket } else { 0 });
                    }
                }
                ExportAction::Rename { endpoint_id, name } => {
                    let Some(stamp) = dispatch.expected else {
                        errors.push(format!("rename export {endpoint_id}: no live attachment"));
                        continue;
                    };
                    // A rejected write keeps the endpoint attached; the provider
                    // bounds retries so the control poll cannot spin.
                    if let Err(error) = self.0.rename(endpoint_id, stamp[0], &name) {
                        errors.push(format!("rename export {endpoint_id}: {error}"));
                    }
                }
                ExportAction::Remove { endpoint_id } => {
                    if let Some(stamp) = dispatch.expected {
                        self.0.remove(endpoint_id, stamp[0]);
                    }
                }
                ExportAction::SetDefaultEligibility { .. } => {}
            }
        }
        Batch {
            observations: self.0.observations().into_iter().map(observe).collect(),
            errors,
        }
    }
}

fn observe(view: PlaybackObservation) -> NativeObservation {
    // The zero session field distinguishes a USB attachment generation from ACX evidence.
    let stamp = [view.generation, 0, view.generation, 0, 0];
    let mut result = NativeObservation {
        intent: ExportIntent {
            endpoint_id: view.definition.id,
            name: view.definition.name,
            direction: match view.definition.direction {
                Direction::Playback => ExportDirection::Playback,
                Direction::Microphone => ExportDirection::Microphone,
            },
            channels: usize::from(view.definition.channels),
            enabled: true,
            binding: None,
        },
        snapshot: Some(stamp),
        windows_name: None,
        resource: ExportResourceState::Creating,
        gate_open: false,
        allow_default: false,
        can_open: false,
        issue: None,
        error: None,
    };
    result.resource = match view.state {
        PlaybackState::Creating => ExportResourceState::Creating,
        PlaybackState::Removing => ExportResourceState::Removing,
        PlaybackState::Absent => ExportResourceState::Absent,
        PlaybackState::Present {
            endpoint_id,
            name,
            gate_open,
        } => {
            result.gate_open = gate_open;
            result.can_open = true;
            result.windows_name = Some(WindowsEndpointNameObservation {
                native_identity: [stamp[0], stamp[1], stamp[2]],
                observed_qpc_100ns: None,
                mmdevice_id: Some(endpoint_id),
                name,
                error: None,
            });
            ExportResourceState::Present
        }
        PlaybackState::WindowsDisabled => {
            result.issue = Some(ExportIssue::WindowsDisabled);
            ExportResourceState::Unavailable
        }
        PlaybackState::CheckingWindows => {
            result.issue = Some(ExportIssue::CheckingWindows);
            ExportResourceState::Unavailable
        }
        PlaybackState::Failed(problem) => {
            result.issue = Some(match problem {
                PlaybackProblem::MissingUsbip => ExportIssue::MissingUsbip,
                PlaybackProblem::DeviceLost => ExportIssue::UsbipDeviceLost,
                PlaybackProblem::AttachFailed => ExportIssue::UsbipAttachFailed,
            });
            ExportResourceState::Unavailable
        }
    };
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usbip_creates_both_directions_without_native_driver_or_default_policy() {
        let mut runtime = Runtime {
            adapter: Some(Arc::new(UsbipAdapter(Arc::default()))),
            ..Runtime::default()
        };
        let mut service = ExportService::default();
        let exports = [ExportDirection::Playback, ExportDirection::Microphone].map(|direction| {
            ExportIntent {
                endpoint_id: VirtualEndpointId::from_bytes(
                    [if direction == ExportDirection::Playback {
                        1
                    } else {
                        2
                    }; 16],
                ),
                name: direction.title().into(),
                direction,
                channels: 2,
                enabled: true,
                binding: None,
            }
        });
        service
            .set_authorizations(&[ExportAuthorization {
                endpoint_id: exports[1].endpoint_id,
                allow_default: true,
            }])
            .unwrap();
        runtime.project(&mut service, None, &[], None);
        assert_eq!(
            service.reconcile_for(&exports, 1, None).actions,
            exports.clone().map(|intent| ExportAction::Create {
                intent,
                allow_default: false
            })
        );
    }

    #[test]
    fn usbip_retry_waits_for_confirmed_removal_and_does_not_detach_a_disabled_device() {
        let mut runtime = Runtime {
            adapter: Some(Arc::new(UsbipAdapter(Arc::default()))),
            ..Runtime::default()
        };
        let mut service = ExportService::default();
        runtime.project(&mut service, None, &[], None);
        let id = VirtualEndpointId::from_bytes([1; 16]);
        let definition = PlaybackDefinition {
            id,
            name: "Microphone".into(),
            channels: 2,
            direction: Direction::Microphone,
        };
        let batch = |state| {
            Ok(Batch {
                observations: vec![observe(PlaybackObservation {
                    definition: definition.clone(),
                    generation: 1,
                    state,
                })],
                errors: vec![],
            })
        };
        let desired = [ExportIntent {
            endpoint_id: id,
            name: definition.name.clone(),
            direction: ExportDirection::Microphone,
            channels: 2,
            enabled: true,
            binding: None,
        }];
        for (state, issue) in [
            (PlaybackState::WindowsDisabled, ExportIssue::WindowsDisabled),
            (PlaybackState::CheckingWindows, ExportIssue::CheckingWindows),
        ] {
            runtime.complete(&mut service, batch(state));
            assert_eq!(service.statuses_for(&desired, None)[0].issue, Some(issue));
            service.request_retry(id);
            assert!(service.reconcile_for(&desired, 1, None).actions.is_empty());
        }

        runtime.complete(
            &mut service,
            batch(PlaybackState::Failed(PlaybackProblem::AttachFailed)),
        );
        assert!(service.reconcile_for(&desired, 1, None).actions.is_empty());
        service.request_retry(id);
        let work = runtime.work(&service, &desired, 1, None, false).unwrap();
        assert_eq!(work.actions.len(), 1);
        assert_eq!(
            work.actions[0].action,
            ExportAction::Remove { endpoint_id: id }
        );
        assert_eq!(work.actions[0].expected, Some([1, 0, 1, 0, 0]));

        runtime.complete(&mut service, batch(PlaybackState::Removing));
        assert!(service.reconcile_for(&desired, 1, None).actions.is_empty());
        runtime.complete(&mut service, batch(PlaybackState::Absent));
        assert_eq!(
            service.reconcile_for(&desired, 1, None).actions,
            [ExportAction::Create {
                intent: desired[0].clone(),
                allow_default: false
            },]
        );
        runtime.complete(
            &mut service,
            batch(PlaybackState::Failed(PlaybackProblem::AttachFailed)),
        );
        assert!(service.reconcile_for(&desired, 1, None).actions.is_empty());
    }
}
