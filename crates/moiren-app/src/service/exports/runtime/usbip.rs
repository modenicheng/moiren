use super::*;
use moiren_windows_audio::usbip_playback::{
    PlaybackDefinition, PlaybackObservation, PlaybackProblem, PlaybackProvider, PlaybackState,
};
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) struct UsbipAdapter {
    playback: Arc<PlaybackProvider>,
    microphone: Option<WindowsAdapter>,
    microphone_ticket: AtomicU64,
}

impl UsbipAdapter {
    pub fn new(
        playback: Arc<PlaybackProvider>,
        microphone: Option<Arc<moiren_windows_audio::vad::WindowsVadProvider>>,
    ) -> Self {
        Self {
            playback,
            microphone: microphone.map(WindowsAdapter),
            microphone_ticket: AtomicU64::default(),
        }
    }
}

impl Adapter for UsbipAdapter {
    fn authorize(&self, revision: Option<u64>) -> u64 {
        self.playback.authorize(false);
        if let Some(microphone) = &self.microphone {
            self.microphone_ticket
                .store(microphone.authorize(revision), Ordering::Release);
        }
        self.playback.authorize(revision.is_some())
    }

    fn microphone_available(&self) -> bool {
        self.microphone.is_some()
    }

    fn playback_default_eligibility(&self) -> bool {
        false
    }

    fn execute(&self, mut work: Work) -> Batch {
        if work.shutdown {
            self.playback.shutdown();
        }
        work.actions.retain(|dispatch| {
            match &dispatch.action {
                ExportAction::Create { intent, .. }
                    if intent.direction == ExportDirection::Playback =>
                {
                    self.playback.create(PlaybackDefinition {
                        id: intent.endpoint_id,
                        name: intent.name.clone(),
                        channels: intent.channels as u16,
                    });
                }
                ExportAction::SetGate { endpoint_id, open } if self.playback.owns(*endpoint_id) => {
                    if let Some(stamp) = dispatch.expected {
                        self.playback.set_gate(
                            *endpoint_id,
                            stamp[0],
                            if *open { work.ticket } else { 0 },
                        );
                    }
                }
                ExportAction::Remove { endpoint_id } if self.playback.owns(*endpoint_id) => {
                    if work.drained
                        && let Some(stamp) = dispatch.expected
                    {
                        self.playback.remove(*endpoint_id, stamp[0]);
                    }
                }
                _ => return true,
            }
            false
        });
        // Loading an updated microphone ticket must not confer authority on
        // work issued under a previous basis (even at the same revision).
        let microphone_ticket = self.microphone_ticket.load(Ordering::Acquire);
        if !self.playback.is_admitted(work.ticket) {
            work.actions.retain(|dispatch| {
                !matches!(dispatch.action, ExportAction::SetGate { open: true, .. })
            });
        }
        work.ticket = microphone_ticket;
        let mut batch = self.microphone.as_ref().map_or_else(
            || Batch {
                observations: Vec::new(),
                errors: Vec::new(),
            },
            |microphone| microphone.execute(work),
        );
        batch
            .observations
            .extend(self.playback.observations().into_iter().map(observe));
        batch
    }
}

fn observe(view: PlaybackObservation) -> NativeObservation {
    // The zero session field distinguishes a USB attachment generation from
    // ACX evidence. It participates in dispatch and session identity only.
    let stamp = [view.generation, 0, view.generation, 0, 0];
    let mut result = NativeObservation {
        intent: ExportIntent {
            endpoint_id: view.definition.id,
            name: view.definition.name,
            direction: ExportDirection::Playback,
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
        PlaybackState::Failed(problem) => {
            result.issue = Some(match problem {
                PlaybackProblem::MissingUsbip => ExportIssue::MissingUsbip,
                PlaybackProblem::WindowsDefault => ExportIssue::WindowsDefault,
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
    fn playback_is_available_without_moiren_driver_and_failed_attach_waits_for_user() {
        let id = VirtualEndpointId::from_bytes([0x31; 16]);
        let mut runtime = Runtime {
            adapter: Some(Arc::new(UsbipAdapter::new(Arc::default(), None))),
            ..Runtime::default()
        };
        let mut service = ExportService::default();
        let failed = observe(PlaybackObservation {
            definition: PlaybackDefinition {
                id,
                name: "Playback".into(),
                channels: 2,
            },
            generation: 1,
            state: PlaybackState::Failed(PlaybackProblem::WindowsDefault),
        });
        let playback = failed.intent.clone();
        let microphone = ExportIntent {
            endpoint_id: VirtualEndpointId::from_bytes([0x32; 16]),
            direction: ExportDirection::Microphone,
            ..playback.clone()
        };
        service
            .set_authorizations(&[ExportAuthorization {
                endpoint_id: id,
                allow_default: true,
            }])
            .unwrap();
        runtime.project(&mut service, None, &[], None);
        let exports = [playback.clone(), microphone];
        let plan = service.reconcile_for(&exports, 1, None);
        assert_eq!(
            plan.actions,
            [ExportAction::Create {
                intent: playback.clone(),
                allow_default: false
            }]
        );
        assert_eq!(
            service.statuses_for(&exports, None)[1].resource,
            ExportResourceState::Unavailable
        );
        runtime.complete(
            &mut service,
            Ok(Batch {
                observations: vec![failed],
                errors: Vec::new(),
            }),
        );
        assert_eq!(
            service.statuses_for(&exports, None)[0].issue,
            Some(ExportIssue::WindowsDefault)
        );
        assert!(service.reconcile_for(&exports, 1, None).actions.is_empty());
        assert_eq!(
            service.reconcile_for(&[], 2, None).actions,
            [ExportAction::Remove { endpoint_id: id }]
        );
    }
}
