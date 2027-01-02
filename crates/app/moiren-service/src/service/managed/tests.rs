use super::rig::Rig;
use super::*;
use crate::service::test_backend::FakeBackend;
use moiren_core::graph::NodeKind;
use moiren_engine::host::{ManagedEffectiveSource, ManagedEffectiveSourceSubscription};
use moiren_engine::processor::EffectiveSource;
use std::sync::atomic::{AtomicBool, Ordering};

/// Poll the recording worker's written-frame counter until it passes
/// `beyond`, returning the observed value. Realtime-render independent, so
/// loaded CI runners cannot starve the assertion.
fn wait_written_frames(rig: &mut Rig, recorder: NodeId, beyond: u64) -> u64 {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let frames = rig
            .driver
            .recording_sessions
            .get(&recorder)
            .map(|recording| recording.session.status().written_frames)
            .unwrap_or(0);
        if frames > beyond {
            return frames;
        }
        assert!(
            Instant::now() < deadline,
            "written_frames stuck at {frames} (beyond {beyond})"
        );
        rig.tick();
    }
}

#[test]
fn virtual_only_apply_runs_without_physical_session_selectors() {
    let mut rig = Rig::new();
    rig.driver.exports_runtime.adapter = Some(Arc::new(
        super::super::exports::runtime::tests::FakeAdapter::default(),
    ));
    let mut snapshot = rig.c.graph.snapshot();
    for node in &mut snapshot.nodes {
        node.source = None;
        node.output_endpoint_id = None;
    }
    let exports = [
        (ExportDirection::Playback, rig.node(NodeKind::Source)),
        (ExportDirection::Microphone, rig.node(NodeKind::Sink)),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (direction, node))| ExportIntent {
        endpoint_id: moiren_engine::node::VirtualEndpointId::from_bytes([index as u8 + 1; 16]),
        direction,
        name: format!("Virtual integration {index}"),
        channels: 2,
        enabled: true,
        binding: Some(node),
    })
    .collect();
    rig.c
        .graph
        .replace_with_exports(snapshot.graph, snapshot.nodes, exports)
        .unwrap();
    rig.request(AppRequest::ApplyGraph);
    for _ in 0..250 {
        rig.tick();
        if rig.c.core.phase() == SessionPhase::Running {
            break;
        }
    }
    assert_eq!(
        rig.c.core.phase(),
        SessionPhase::Running,
        "virtual graph rejected: {:?}",
        rig.c.graph.snapshot().last_error
    );
    rig.wait(|r| {
        r.c.exports
            .statuses(&r.c.graph.snapshot())
            .iter()
            .all(|status| status.gate_open)
    });
    assert!(
        rig.c.core.desired().is_none(),
        "no invented legacy selectors"
    );
    let first_generation = rig.c.core.generation();
    let mut settings = AudioSettings::default();
    settings.processing.block_frames = 512;
    rig.request(AppRequest::SetAudioSettings(settings));
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| {
        r.c.core.phase() == SessionPhase::Running
            && r.c.core.generation() != first_generation
            && r.c.graph.snapshot().active_revision.is_some()
    });
    assert!(rig.c.core.desired().is_none());
}

#[test]
fn missing_export_adapter_does_not_reject_a_valid_bound_graph() {
    let (mut rig, _) = export_rig();
    rig.driver.exports_runtime.adapter = None;
    rig.request(AppRequest::ApplyGraph);
    rig.tick();
    assert!(
        rig.driver.owner.is_some(),
        "{:?}",
        rig.c.graph.snapshot().last_error
    );
    rig.wait(|r| r.c.core.phase() == SessionPhase::Running);
    assert_eq!(
        rig.c.exports.statuses(&rig.c.graph.snapshot())[0].resource,
        ExportResourceState::Unavailable
    );
    assert!(!rig.c.exports.statuses(&rig.c.graph.snapshot())[0].gate_open);
}

#[test]
fn vad_to_software_input_keeps_the_native_output_owner() {
    let (mut rig, _) = export_rig();
    rig.request(AppRequest::Start(SessionSpec {
        source: InputSelection::Tone {
            frequency_hz: 440.0,
        },
        output_endpoint_id: "output".into(),
        gain: 1.0,
        pan: 0.0,
        max_block_frames: 256,
    }));
    rig.wait(|r| r.c.core.phase() == SessionPhase::Running);
    assert!(rig.c.core.desired().is_none());
    let generation = rig.c.core.generation();
    rig.request(AppRequest::EditGraph(GraphEdit::SetExports(Vec::new())));
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| r.c.graph.snapshot_ref().active_revision == Some(r.c.graph.candidate_revision()));
    assert_eq!(rig.c.core.generation(), generation);
}

fn export_rig() -> (Rig, Arc<super::super::exports::runtime::tests::FakeAdapter>) {
    let mut rig = Rig::new();
    let adapter = Arc::new(super::super::exports::runtime::tests::FakeAdapter::default());
    rig.driver.exports_runtime.adapter = Some(adapter.clone());
    let export = ExportIntent {
        endpoint_id: moiren_engine::node::VirtualEndpointId::from_bytes([0x91; 16]),
        direction: ExportDirection::Playback,
        name: "User named playback".into(),
        channels: 2,
        enabled: true,
        binding: Some(rig.node(NodeKind::Source)),
    };
    rig.request(AppRequest::EditGraph(GraphEdit::BindOutput {
        node: rig.node(NodeKind::Sink),
        endpoint_id: "output".into(),
    }));
    rig.request(AppRequest::EditGraph(GraphEdit::SetExports(vec![export])));
    (rig, adapter)
}

fn usbip_rig() -> Rig {
    let mut rig = Rig::new();
    let adapter = Arc::new(super::super::exports::runtime::tests::FakeAdapter::usbip());
    rig.driver.exports_runtime.adapter = Some(adapter);
    rig
}

fn test_virtual_device(byte: u8, direction: ExportDirection) -> ExportIntent {
    ExportIntent {
        endpoint_id: moiren_engine::node::VirtualEndpointId::from_bytes([byte; 16]),
        direction,
        // A shared label must not conflate different devices.
        name: "Test virtual device".into(),
        channels: 2,
        enabled: true,
        binding: None,
    }
}

fn test_export_status(rig: &Rig, intent: &ExportIntent) -> ExportStatus {
    rig.c
        .exports
        .statuses(&rig.c.graph.snapshot())
        .into_iter()
        .find(|status| status.intent.endpoint_id == intent.endpoint_id)
        .expect("configured test device must have a status")
}

#[test]
fn usbip_creates_unbound_devices_without_applying_the_graph() {
    let mut rig = usbip_rig();
    let playback = test_virtual_device(0x91, ExportDirection::Playback);
    let microphone = test_virtual_device(0x92, ExportDirection::Microphone);
    for device in [&playback, &microphone] {
        rig.request(AppRequest::CreateVirtualDevice(device.clone()));
    }
    rig.wait(|r| {
        [&playback, &microphone].into_iter().all(|device| {
            let status = test_export_status(r, device);
            status.resource == ExportResourceState::Present && status.windows_name.is_some()
        })
    });
    let playback_status = test_export_status(&rig, &playback);
    let microphone_status = test_export_status(&rig, &microphone);
    assert_eq!(playback_status.intent, playback);
    assert_eq!(microphone_status.intent, microphone);
    assert!(!playback_status.gate_open && !microphone_status.gate_open);
    assert_ne!(
        playback_status.windows_name.unwrap().mmdevice_id.unwrap(),
        microphone_status.windows_name.unwrap().mmdevice_id.unwrap(),
    );
    assert_eq!(rig.c.graph.snapshot_ref().active_revision, None);
    assert_eq!(rig.state.starts.load(Ordering::Acquire), 0);
}

#[test]
fn usbip_export_can_close_and_reopen_while_an_invalid_candidate_keeps_the_old_graph() {
    let mut rig = usbip_rig();
    let mut playback = test_virtual_device(0x95, ExportDirection::Playback);
    playback.binding = Some(rig.node(NodeKind::Source));
    rig.request(AppRequest::EditGraph(GraphEdit::BindOutput {
        node: rig.node(NodeKind::Sink),
        endpoint_id: "output".into(),
    }));
    rig.request(AppRequest::EditGraph(GraphEdit::SetExports(vec![
        playback.clone(),
    ])));
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| test_export_status(r, &playback).gate_open);
    let active = rig.c.graph.snapshot_ref().active_revision;
    let first = test_export_status(&rig, &playback).windows_name.unwrap();

    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Sink,
        channels: 2,
    }));
    let duplicate_sink = rig
        .c
        .graph
        .snapshot_ref()
        .graph
        .nodes()
        .iter()
        .rfind(|node| node.kind() == NodeKind::Sink)
        .unwrap()
        .id();
    rig.request(AppRequest::EditGraph(GraphEdit::BindOutput {
        node: duplicate_sink,
        endpoint_id: "output".into(),
    }));
    playback.enabled = false;
    rig.request(AppRequest::EditGraph(GraphEdit::SetExports(vec![
        playback.clone(),
    ])));
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| test_export_status(r, &playback).resource == ExportResourceState::Absent);
    assert!(rig.c.graph.snapshot_ref().last_error.is_some());
    assert_eq!(rig.c.graph.snapshot_ref().active_revision, active);
    assert!(!test_export_status(&rig, &playback).gate_open);
    assert_eq!(
        test_export_status(&rig, &playback).intent.binding,
        playback.binding
    );

    playback.enabled = true;
    rig.request(AppRequest::EditGraph(GraphEdit::SetExports(vec![
        playback.clone(),
    ])));
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| {
        let status = test_export_status(r, &playback);
        status.gate_open
            && status
                .windows_name
                .is_some_and(|name| name.native_identity[0] > first.native_identity[0])
    });
    assert!(rig.c.graph.snapshot_ref().last_error.is_some());
    assert_eq!(rig.c.graph.snapshot_ref().active_revision, active);
    assert_eq!(rig.state.starts.load(Ordering::Acquire), 1);
    assert_eq!(rig.state.stops.load(Ordering::Acquire), 0);
}

#[test]
fn export_presence_does_not_open_gate_until_engine_confirms_and_exit_revokes_it() {
    let (mut rig, adapter) = export_rig();
    rig.wait(|r| {
        r.c.exports.statuses(&r.c.graph.snapshot())[0].resource == ExportResourceState::Present
    });
    assert!(!rig.c.exports.statuses(&rig.c.graph.snapshot())[0].gate_open);
    assert_eq!(rig.c.graph.snapshot().active_revision, None);
    assert!(
        adapter
            .calls
            .lock()
            .unwrap()
            .iter()
            .all(|(kind, _, _)| kind != "open")
    );
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| r.c.exports.statuses(&r.c.graph.snapshot())[0].gate_open);
    let revision = rig.c.graph.snapshot().active_revision.unwrap();
    assert!(
        adapter
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|(kind, r, _)| kind == "open" && *r == Some(revision))
    );
    rig.c.core.begin_exit();
    rig.driver.begin_exit(&mut rig.c, &mut rig.pool);
    assert_eq!(
        adapter.revision.load(Ordering::Acquire),
        0,
        "Exit invalidates pending gate jobs immediately"
    );
    rig.wait(|r| {
        r.driver.is_drained() && !r.c.exports.statuses(&r.c.graph.snapshot())[0].gate_open
    });
}

#[test]
fn export_local_eligibility_recreates_after_drain() {
    let (mut rig, adapter) = export_rig();
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| r.c.exports.statuses(&r.c.graph.snapshot())[0].gate_open);
    let id = rig.c.graph.snapshot().exports[0].endpoint_id;
    rig.request(AppRequest::SetExportAuthorizations(vec![
        ExportAuthorization {
            endpoint_id: id,
            allow_default: true,
        },
    ]));
    rig.wait(|r| {
        let statuses = r.c.exports.statuses(&r.c.graph.snapshot());
        statuses[0].resource == ExportResourceState::Present
            && statuses[0].allow_default
            && r.c.exports.observations[&id].allow_default
    });
    rig.wait(|r| r.c.exports.statuses(&r.c.graph.snapshot())[0].gate_open);
    assert!(
        adapter
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|(kind, _, _)| kind == "remove")
    );
}

#[test]
fn unrelated_local_export_authorization_does_not_stop_running_owner() {
    let (mut rig, _) = export_rig();
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| r.c.exports.statuses(&r.c.graph.snapshot())[0].gate_open);
    rig.request(AppRequest::SetExportAuthorizations(vec![
        ExportAuthorization {
            endpoint_id: moiren_engine::node::VirtualEndpointId::from_bytes([0x72; 16]),
            allow_default: true,
        },
    ]));
    for _ in 0..15 {
        rig.tick();
    }
    assert_eq!(rig.state.stops.load(Ordering::Acquire), 0);
    assert_eq!(rig.c.core.phase(), SessionPhase::Running);
    assert!(rig.c.exports.statuses(&rig.c.graph.snapshot())[0].gate_open);
}

#[test]
fn failed_export_retirement_stays_removing_until_driver_reports_absence() {
    let (mut rig, adapter) = export_rig();
    rig.wait(|r| {
        r.c.exports.statuses(&r.c.graph.snapshot())[0].resource == ExportResourceState::Present
    });
    adapter.fail_remove.store(true, Ordering::Release);
    rig.request(AppRequest::EditGraph(GraphEdit::SetExports(Vec::new())));
    rig.wait(|r| {
        r.c.exports.statuses(&r.c.graph.snapshot())[0].resource == ExportResourceState::Removing
    });
    assert!(!rig.driver.exports_runtime.is_drained());
    adapter.fail_remove.store(false, Ordering::Release);
    rig.wait(|r| r.driver.exports_runtime.is_drained());
}

#[test]
fn explicit_exit_requests_retirement_without_claiming_client_held_pdo_absence() {
    let (mut rig, adapter) = export_rig();
    rig.wait(|r| {
        r.c.exports.statuses(&r.c.graph.snapshot())[0].resource == ExportResourceState::Present
    });
    rig.driver.begin_exit(&mut rig.c, &mut rig.pool);
    rig.wait(|r| r.driver.is_drained() && r.pool.is_idle());
    assert!(
        adapter
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|(kind, _, _)| kind == "remove")
    );
    assert!(
        rig.c
            .exports
            .observations
            .values()
            .all(|o| o.resource == ExportResourceState::Removing && !o.gate_open)
    );
}

#[test]
fn explicit_exit_with_unknown_create_finishes_without_fabricating_absence() {
    let (mut rig, adapter) = export_rig();
    adapter.uncertain_create.store(true, Ordering::Release);
    rig.wait(|r| {
        r.c.exports.statuses(&r.c.graph.snapshot())[0].resource == ExportResourceState::Creating
    });
    rig.driver.begin_exit(&mut rig.c, &mut rig.pool);
    rig.wait(|r| r.driver.is_drained() && r.pool.is_idle());
    assert!(rig.c.exports.observations.values().all(|o| {
        o.resource == ExportResourceState::Creating && !o.gate_open && o.active_revision.is_none()
    }));
}

#[test]
fn explicit_exit_does_not_wait_for_failed_native_retirement_to_report_absence() {
    let (mut rig, adapter) = export_rig();
    rig.wait(|r| {
        r.c.exports.statuses(&r.c.graph.snapshot())[0].resource == ExportResourceState::Present
    });
    adapter.fail_remove.store(true, Ordering::Release);
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| r.c.exports.statuses(&r.c.graph.snapshot())[0].gate_open);
    rig.driver.begin_exit(&mut rig.c, &mut rig.pool);
    rig.wait(|r| r.driver.is_drained() && r.pool.is_idle());
    assert_eq!(rig.state.stops.load(Ordering::Acquire), 1);
    assert!(
        rig.c
            .graph
            .snapshot()
            .last_error
            .as_deref()
            .is_some_and(|message| message.contains("shutdown REMOVE timeout"))
    );
    assert!(rig.c.exports.observations.values().all(|o| {
        o.resource == ExportResourceState::Removing && !o.gate_open && o.active_revision.is_none()
    }));
}

#[test]
fn export_name_apply_recreates_without_restarting_audio() {
    let (mut rig, adapter) = export_rig();
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| r.c.exports.statuses(&r.c.graph.snapshot())[0].gate_open);
    let mut intent = rig.c.graph.snapshot().exports[0].clone();
    intent.name = "Renamed playback from project".into();
    let id = intent.endpoint_id;
    rig.request(AppRequest::EditGraph(GraphEdit::SetExports(vec![
        intent.clone(),
    ])));
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| {
        r.c.exports
            .observations
            .get(&id)
            .is_some_and(|o| o.intent.name == intent.name && o.gate_open)
    });
    assert_eq!(rig.state.starts.load(Ordering::Acquire), 1);
    assert_eq!(rig.state.stops.load(Ordering::Acquire), 0);
    assert_eq!(
        adapter
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(kind, _, _)| kind == "create")
            .count(),
        2
    );
}

#[test]
fn usbip_export_name_change_renames_in_place_without_recreating() {
    let mut rig = Rig::new();
    let adapter = Arc::new(super::super::exports::runtime::tests::FakeAdapter::usbip());
    rig.driver.exports_runtime.adapter = Some(adapter.clone());
    let export = ExportIntent {
        endpoint_id: moiren_engine::node::VirtualEndpointId::from_bytes([0x91; 16]),
        direction: ExportDirection::Playback,
        name: "User named playback".into(),
        channels: 2,
        enabled: true,
        binding: Some(rig.node(NodeKind::Source)),
    };
    rig.request(AppRequest::EditGraph(GraphEdit::BindOutput {
        node: rig.node(NodeKind::Sink),
        endpoint_id: "output".into(),
    }));
    rig.request(AppRequest::EditGraph(GraphEdit::SetExports(vec![
        export.clone(),
    ])));
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| r.c.exports.statuses(&r.c.graph.snapshot())[0].gate_open);

    let mut renamed = export.clone();
    renamed.name = "Renamed playback from project".into();
    rig.request(AppRequest::EditGraph(GraphEdit::SetExports(vec![
        renamed.clone(),
    ])));
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| {
        r.c.exports
            .observations
            .get(&export.endpoint_id)
            .is_some_and(|o| o.intent.name == renamed.name && o.gate_open)
    });

    let calls = adapter.calls.lock().unwrap();
    assert_eq!(
        calls.iter().filter(|(kind, _, _)| kind == "create").count(),
        1,
        "an in-place rename must not replace the Windows device"
    );
    assert_eq!(
        calls.iter().filter(|(kind, _, _)| kind == "rename").count(),
        1
    );
    assert!(
        calls.iter().all(|(kind, _, _)| kind != "remove"),
        "an in-place rename must not detach the endpoint"
    );
    drop(calls);
    assert_eq!(rig.state.starts.load(Ordering::Acquire), 1);
    assert_eq!(rig.state.stops.load(Ordering::Acquire), 0);
}

#[test]
fn unapplied_export_unbinding_and_removal_keep_confirmed_resources() {
    let (mut rig, adapter) = export_rig();
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| r.c.exports.statuses(&r.c.graph.snapshot())[0].gate_open);
    let active = rig.c.graph.snapshot().active_revision;
    let mut intent = rig.c.graph.snapshot().exports[0].clone();
    intent.binding = None;
    rig.request(AppRequest::EditGraph(GraphEdit::SetExports(vec![intent])));
    for _ in 0..15 {
        rig.tick();
    }
    assert!(rig.c.exports.statuses(&rig.c.graph.snapshot())[0].gate_open);
    rig.request(AppRequest::EditGraph(GraphEdit::SetExports(vec![])));
    for _ in 0..15 {
        rig.tick();
    }
    let statuses = rig.c.exports.statuses(&rig.c.graph.snapshot());
    assert_eq!(statuses.len(), 1);
    assert_eq!(statuses[0].active_revision, active);
    assert!(statuses[0].gate_open);
    assert!(
        adapter
            .calls
            .lock()
            .unwrap()
            .iter()
            .all(|(kind, _, _)| kind != "remove")
    );
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| r.c.exports.observations.is_empty());
    assert!(
        adapter
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|(kind, _, _)| kind == "remove")
    );
}

#[test]
fn exit_revokes_a_pending_gate_dispatch_without_blocking_pump() {
    let (mut rig, adapter) = export_rig();
    adapter.hold_open.store(true, Ordering::Release);
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|_| adapter.open_entered.load(Ordering::Acquire));
    let started = Instant::now();
    rig.c.core.begin_exit();
    rig.driver.begin_exit(&mut rig.c, &mut rig.pool);
    assert!(started.elapsed() < Duration::from_millis(500));
    assert_eq!(adapter.revision.load(Ordering::Acquire), 0);
    adapter.hold_open.store(false, Ordering::Release);
    rig.wait(|r| r.driver.is_drained() && r.pool.is_idle());
    assert!(
        adapter
            .calls
            .lock()
            .unwrap()
            .iter()
            .all(|(kind, _, _)| kind != "open")
    );
    assert_eq!(rig.c.graph.snapshot().last_error, None);
}

#[test]
fn engine_recovery_closes_export_gate_until_owner_and_revision_are_confirmed() {
    let (mut rig, adapter) = export_rig();
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| r.c.exports.statuses(&r.c.graph.snapshot())[0].gate_open);
    rig.state.fail_owner.store(true, Ordering::SeqCst);
    rig.wait(|r| {
        r.c.core.phase() == SessionPhase::Failed
            && !r.c.exports.statuses(&r.c.graph.snapshot())[0].gate_open
    });
    assert_eq!(adapter.revision.load(Ordering::Acquire), 0);
    assert_eq!(
        rig.c.exports.statuses(&rig.c.graph.snapshot())[0].active_revision,
        None
    );
    let host_id = rig.driver.owner.as_ref().unwrap().observer.read().host_id;
    rig.request(AppRequest::ApplyGraph);
    rig.tick();
    assert_eq!(
        rig.driver.owner.as_ref().unwrap().observer.read().host_id,
        host_id
    );
    let output = rig.node(NodeKind::Sink);
    let project = rig.driver.owner.as_ref().unwrap().observer.project();
    rig.state.fail_owner.store(false, Ordering::SeqCst);
    rig.state
        .events
        .lock()
        .unwrap()
        .push_back(host::ResourceEvent {
            node: output,
            configuration: project.nodes[&output].clone(),
            generation: 1,
            available: true,
        });
    rig.wait(|r| {
        r.c.core.phase() == SessionPhase::Running
            && r.c.exports.statuses(&r.c.graph.snapshot())[0].gate_open
    });
    assert_eq!(
        rig.c.exports.statuses(&rig.c.graph.snapshot())[0].active_revision,
        rig.c.graph.snapshot().active_revision
    );
    assert_eq!(
        rig.driver.owner.as_ref().unwrap().observer.read().host_id,
        host_id
    );
}

#[test]
fn runtime_device_absence_degrades_and_recovers_without_a_failed_phase() {
    // A device yanked mid-run (an absence-class owner failure) must not fail
    // the managed session: the host retires the owner through its bounded
    // cleanup and re-prepares at once — the real backend degrades the
    // endpoint to a null stream there — and the session returns to Running
    // on its own. A later resource-available event (the re-plug) swaps the
    // degraded owner for a real stream through the same supervisor loop.
    let mut rig = Rig::new();
    rig.request(AppRequest::Start(SessionSpec {
        source: InputSelection::Tone {
            frequency_hz: 440.0,
        },
        output_endpoint_id: "output".into(),
        gain: 1.0,
        pan: 0.0,
        max_block_frames: 256,
    }));
    rig.wait(|r| r.c.core.phase() == SessionPhase::Running);
    assert_eq!(rig.state.prepares.load(Ordering::SeqCst), 1);
    let host_id = rig.driver.owner.as_ref().unwrap().observer.read().host_id;
    let output = rig.node(NodeKind::Sink);
    let project = rig.driver.owner.as_ref().unwrap().observer.project();

    rig.state.absent_owner_once.store(true, Ordering::SeqCst);
    // The degrade re-prepare replaces the failed owner inside the same
    // session: no Failed phase, no WaitingForResources, no user request.
    rig.wait(|r| {
        r.c.core.phase() == SessionPhase::Running
            && r.state.prepares.load(Ordering::SeqCst) == 2
            && r.state.starts.load(Ordering::SeqCst) == 2
    });
    assert_eq!(rig.c.core.error(), None);
    assert_eq!(
        rig.c.graph.snapshot().last_error,
        None,
        "the degrade is not a preparation failure"
    );
    assert_eq!(
        rig.driver.owner.as_ref().unwrap().observer.read().host_id,
        host_id,
        "the degrade keeps the managed host alive"
    );
    assert!(rig.c.graph.snapshot().active_revision.is_some());

    // The re-plug event upgrades the degraded owner to the real stream.
    rig.state
        .events
        .lock()
        .unwrap()
        .push_back(host::ResourceEvent {
            node: output,
            configuration: project.nodes[&output].clone(),
            generation: 1,
            available: true,
        });
    rig.wait(|r| {
        r.c.core.phase() == SessionPhase::Running
            && r.state.prepares.load(Ordering::SeqCst) == 3
            && r.state.starts.load(Ordering::SeqCst) == 3
    });
    assert_eq!(rig.c.core.error(), None);
}

#[test]
fn initial_export_apply_prepares_pcm_before_waiting_for_transport_admission() {
    let (mut rig, adapter) = export_rig();
    adapter.transport_unavailable.store(true, Ordering::Release);
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| r.c.core.phase() == SessionPhase::Running);
    let host_id = rig.driver.owner.as_ref().unwrap().observer.read().host_id;
    assert_eq!(
        rig.c.exports.statuses(&rig.c.graph.snapshot())[0].resource,
        ExportResourceState::Present
    );
    assert!(!rig.c.exports.statuses(&rig.c.graph.snapshot())[0].gate_open);
    adapter
        .transport_unavailable
        .store(false, Ordering::Release);
    rig.wait(|r| r.c.exports.statuses(&r.c.graph.snapshot())[0].gate_open);
    assert_eq!(
        rig.driver.owner.as_ref().unwrap().observer.read().host_id,
        host_id
    );
    assert_eq!(rig.state.starts.load(Ordering::SeqCst), 1);
}

#[test]
fn unbound_export_without_pcm_does_not_block_later_graph_applies() {
    let (mut rig, adapter) = export_rig();
    let mut intent = rig.c.graph.snapshot().exports[0].clone();
    intent.binding = None;
    rig.request(AppRequest::EditGraph(GraphEdit::SetExports(vec![intent])));
    adapter.transport_unavailable.store(true, Ordering::Release);
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| r.c.core.phase() == SessionPhase::Running);
    let host_id = rig.driver.owner.as_ref().unwrap().observer.read().host_id;
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Gain,
        channels: 2,
    }));
    rig.request(AppRequest::ApplyGraph);
    rig.tick();
    assert!(
        !rig.driver.apply,
        "an unbound export has no PCM worker to become transport-ready"
    );
    rig.wait(|r| {
        r.c.graph.snapshot().active_revision == Some(r.c.graph.snapshot().candidate_revision)
    });
    assert_eq!(
        rig.driver.owner.as_ref().unwrap().observer.read().host_id,
        host_id
    );
    assert_eq!(rig.state.starts.load(Ordering::SeqCst), 1);
    let status = &rig.c.exports.statuses(&rig.c.graph.snapshot())[0];
    assert_eq!(status.resource, ExportResourceState::Present);
    assert!(!status.gate_open);
    assert_eq!(status.active_revision, None);
    assert!(
        adapter
            .calls
            .lock()
            .unwrap()
            .iter()
            .all(|(kind, _, _)| kind != "open")
    );
}

#[test]
fn running_graph_applies_while_bound_export_pcm_is_unavailable() {
    let (mut rig, adapter) = export_rig();
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| r.c.exports.statuses(&r.c.graph.snapshot())[0].gate_open);
    let id = rig.driver.owner.as_ref().unwrap().observer.read().host_id;
    let intent = rig.c.graph.snapshot_ref().exports[0].clone();
    adapter.transport_unavailable.store(true, Ordering::Release);
    rig.wait(|r| {
        !r.driver
            .exports_runtime
            .ready_for(&r.c.exports, std::slice::from_ref(&intent))
    });
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Gain,
        channels: 2,
    }));
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| r.c.graph.snapshot_ref().active_revision == Some(r.c.graph.candidate_revision()));
    assert_eq!(
        rig.driver.owner.as_ref().unwrap().observer.read().host_id,
        id
    );
    assert_eq!(rig.state.starts.load(Ordering::SeqCst), 1);
    adapter
        .transport_unavailable
        .store(false, Ordering::Release);
    rig.wait(|r| r.c.exports.statuses(&r.c.graph.snapshot())[0].gate_open);
}

#[test]
fn nondefault_f32_and_f64_settings_support_export_admission_after_confirmation() {
    for (precision, asio) in [
        (ProcessingPrecision::F32, false),
        (ProcessingPrecision::F64, false),
        (ProcessingPrecision::F32, true),
        (ProcessingPrecision::F64, true),
    ] {
        let (mut rig, _) = export_rig();
        let backend = FakeBackend(rig.state.clone());
        rig.driver.f64_factory = Some(Arc::new(move |_, _| Ok(Box::new(backend.clone()))));
        let mut settings = AudioSettings::default();
        settings.processing.precision = precision;
        settings.processing.sample_rate = 44_100;
        settings.processing.block_frames = 512;
        if asio {
            settings.backend = AudioBackend::Asio;
        }
        rig.request(AppRequest::SetAudioSettings(settings.clone()));
        rig.request(AppRequest::ApplyGraph);
        rig.wait(|r| r.c.exports.statuses(&r.c.graph.snapshot())[0].gate_open);
        assert_eq!(rig.c.active_audio_settings, Some(settings));
        assert_eq!(
            rig.c.exports.statuses(&rig.c.graph.snapshot())[0].active_revision,
            rig.c.graph.snapshot().active_revision
        );
        rig.c.core.begin_exit();
        rig.driver.begin_exit(&mut rig.c, &mut rig.pool);
        rig.wait(|r| {
            r.driver.is_drained() && !r.c.exports.statuses(&r.c.graph.snapshot())[0].gate_open
        });
    }
}

#[test]
fn invalid_graph_with_missing_export_adapter_keeps_the_active_revision() {
    let mut rig = Rig::new();
    rig.start();
    let active = rig.c.graph.snapshot_ref().active_revision;
    let generation = rig.c.core.generation();
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Sink,
        channels: 2,
    }));
    let duplicate_sink = rig
        .c
        .graph
        .snapshot_ref()
        .graph
        .nodes()
        .iter()
        .rfind(|node| node.kind() == NodeKind::Sink)
        .unwrap()
        .id();
    rig.request(AppRequest::EditGraph(GraphEdit::BindOutput {
        node: duplicate_sink,
        endpoint_id: "output".into(),
    }));
    rig.request(AppRequest::ApplyGraph);
    rig.tick();
    assert_eq!(rig.c.graph.snapshot_ref().active_revision, active);
    assert_eq!(rig.c.core.generation(), generation);
    assert_eq!(rig.c.core.phase(), SessionPhase::Running);
    assert_eq!(rig.state.stops.load(Ordering::SeqCst), 0);
    assert!(rig.c.graph.snapshot_ref().last_error.is_some());
}

#[test]
fn invalid_export_candidate_keeps_the_confirmed_admission_before_commit() {
    let (mut rig, adapter) = export_rig();
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| r.c.exports.statuses(&r.c.graph.snapshot())[0].gate_open);
    let active = rig.c.graph.snapshot().active_revision;
    let generation = rig.c.core.generation();
    let revision = adapter.revision.load(Ordering::Acquire);
    let gate_calls = || {
        adapter
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(kind, _, _)| kind == "open" || kind == "close")
            .count()
    };
    let before = gate_calls();
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Sink,
        channels: 2,
    }));
    let duplicate_sink = rig
        .c
        .graph
        .snapshot_ref()
        .graph
        .nodes()
        .iter()
        .rfind(|node| node.kind() == NodeKind::Sink)
        .unwrap()
        .id();
    rig.request(AppRequest::EditGraph(GraphEdit::BindOutput {
        node: duplicate_sink,
        endpoint_id: "output".into(),
    }));
    rig.request(AppRequest::ApplyGraph);
    assert_eq!(
        adapter.revision.load(Ordering::Acquire),
        revision,
        "request receipt cannot revoke a confirmed graph before candidate validation"
    );
    rig.tick();
    assert!(rig.c.graph.snapshot().last_error.is_some());
    assert!(!rig.driver.apply);
    for _ in 0..15 {
        rig.tick();
    }
    assert_eq!(rig.c.graph.snapshot().active_revision, active);
    assert_eq!(rig.c.core.generation(), generation);
    assert_eq!(rig.state.stops.load(Ordering::Acquire), 0);
    assert!(rig.c.exports.statuses(&rig.c.graph.snapshot())[0].gate_open);
    assert_eq!(adapter.revision.load(Ordering::Acquire), revision);
    assert_eq!(
        gate_calls(),
        before,
        "rejected candidate must not cycle a live gate"
    );
}

#[test]
fn invalid_start_candidate_keeps_the_confirmed_export_admission() {
    let (mut rig, adapter) = export_rig();
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| r.c.exports.statuses(&r.c.graph.snapshot())[0].gate_open);
    let active = rig.c.graph.snapshot().active_revision;
    let revision = adapter.revision.load(Ordering::Acquire);
    // Start configures only the primary IO pair. A second sink bound to the
    // same physical output device is legal editable topology but cannot be
    // prepared as an Engine project.
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Sink,
        channels: 2,
    }));
    let duplicate_sink = rig
        .c
        .graph
        .snapshot_ref()
        .graph
        .nodes()
        .iter()
        .rfind(|node| node.kind() == NodeKind::Sink)
        .unwrap()
        .id();
    rig.request(AppRequest::EditGraph(GraphEdit::BindOutput {
        node: duplicate_sink,
        endpoint_id: "output".into(),
    }));
    rig.request(AppRequest::Start(SessionSpec {
        source: InputSelection::Tone {
            frequency_hz: 440.0,
        },
        output_endpoint_id: "output".into(),
        gain: 1.0,
        pan: 0.0,
        max_block_frames: 256,
    }));
    assert_eq!(adapter.revision.load(Ordering::Acquire), revision);
    rig.tick();
    assert!(rig.c.graph.snapshot().last_error.is_some());
    assert!(!rig.driver.apply);
    assert_eq!(rig.c.graph.snapshot().active_revision, active);
    assert_eq!(rig.state.stops.load(Ordering::Acquire), 0);
    assert_eq!(adapter.revision.load(Ordering::Acquire), revision);
    assert!(rig.c.exports.statuses(&rig.c.graph.snapshot())[0].gate_open);
}

#[test]
fn asio_automatic_startup_runs_unbound_graph_until_a_driver_is_explicitly_bound() {
    let mut rig = Rig::new();
    rig.c.audio_settings.backend = AudioBackend::Asio;
    rig.driver.automatic_startup = true;
    let catalog = DeviceCatalog {
        inputs: vec![DeviceRow {
            endpoint_id: "wasapi-input".into(),
            name: "Microphone".into(),
        }],
        outputs: vec![DeviceRow {
            endpoint_id: "wasapi-output".into(),
            name: "Speakers".into(),
        }],
        default_input_endpoint_id: Some("wasapi-input".into()),
        default_output_endpoint_id: Some("wasapi-output".into()),
        asio_drivers: vec![
            DeviceRow {
                endpoint_id: "asio:{first}".into(),
                name: "First".into(),
            },
            DeviceRow {
                endpoint_id: "asio:{second}".into(),
                name: "Second".into(),
            },
        ],
        ..Default::default()
    };
    rig.driver
        .queue()
        .port()
        .try_reserve()
        .unwrap()
        .send_or_dispose(Completion::Catalog(Ok(catalog)), drop);
    rig.wait(|rig| rig.c.core.phase() == SessionPhase::Running);
    assert!(!rig.driver.automatic_startup);
    assert!(rig.driver.owner.is_some());
    assert!(rig.c.core.desired().is_none());
    let sink = rig.node(NodeKind::Sink);
    let snapshot = rig.c.graph.snapshot();
    assert_eq!(
        snapshot.node_of_kind(NodeKind::Sink).unwrap().1.mixer.gain,
        0.0,
        "ASIO automatic startup runs the default graph muted without configure_session"
    );
    assert!(
        snapshot
            .nodes
            .iter()
            .all(|node| node.output_endpoint_id.is_none())
    );
    assert!(snapshot.last_error.is_none());
    assert_eq!(snapshot.active_revision, Some(snapshot.candidate_revision));
    assert!(snapshot.faults.iter().any(|fault| {
        fault.subject == GraphSubject::Node(sink) && fault.cause == fault_causes::SINK_UNBOUND
    }));
    rig.request(AppRequest::EditGraph(GraphEdit::BindSource {
        node: rig.node(NodeKind::Source),
        source: InputSelection::Physical {
            endpoint_id: "asio:{second}".into(),
        },
    }));
    rig.request(AppRequest::EditGraph(GraphEdit::BindOutput {
        node: sink,
        endpoint_id: "asio:{second}".into(),
    }));
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|rig| {
        rig.c.core.phase() == SessionPhase::Running
            && rig
                .c
                .core
                .desired()
                .is_some_and(|spec| spec.output_endpoint_id == "asio:{second}")
    });
    assert!(rig.c.graph.snapshot_ref().faults.is_empty());
}

#[test]
fn audio_settings_are_draft_until_apply_and_restart_reaps_previous_owner() {
    let mut rig = Rig::new();
    rig.start();
    assert_eq!(rig.c.active_audio_settings, Some(AudioSettings::default()));
    let first_generation = rig.c.core.generation();
    let mut settings = AudioSettings::default();
    settings.processing.sample_rate = 96_000;
    settings.processing.block_frames = 512;
    rig.request(AppRequest::SetAudioSettings(settings.clone()));
    rig.tick();
    assert_eq!(rig.c.audio_settings, settings);
    assert_eq!(rig.c.active_audio_settings, Some(AudioSettings::default()));
    assert_eq!(rig.state.starts.load(Ordering::SeqCst), 1);
    rig.request(AppRequest::ApplyGraph);
    rig.tick();
    assert_eq!(rig.c.active_audio_settings, None);
    rig.wait(|r| r.c.active_audio_settings.as_ref() == Some(&settings));
    assert_eq!(
        rig.c.active_latency_profile,
        Some(crate::service::AudioLatencyProfile::Compatible)
    );
    assert_ne!(rig.c.core.generation(), first_generation);
    assert_eq!(rig.state.starts.load(Ordering::SeqCst), 2);
    assert_eq!(rig.state.stops.load(Ordering::SeqCst), 1);
    rig.c.core.begin_exit();
    rig.driver.begin_exit(&mut rig.c, &mut rig.pool);
    assert_eq!(rig.c.active_audio_settings, None);
    rig.wait(|r| r.driver.is_drained());
}

#[test]
fn settings_draft_after_apply_does_not_change_the_configuration_being_applied() {
    let mut rig = Rig::new();
    rig.start();
    let mut applied = AudioSettings::default();
    applied.processing.sample_rate = 96_000;
    let mut draft = applied.clone();
    draft.processing.sample_rate = 44_100;
    rig.request(AppRequest::SetAudioSettings(applied.clone()));
    rig.request(AppRequest::ApplyGraph);
    rig.request(AppRequest::SetAudioSettings(draft.clone()));
    rig.wait(|r| r.c.active_audio_settings.as_ref() == Some(&applied));
    assert_eq!(rig.c.audio_settings, draft);
    for _ in 0..5 {
        rig.tick();
    }
    assert_eq!(rig.c.active_audio_settings, Some(applied));
    assert_eq!(rig.state.starts.load(Ordering::SeqCst), 2);
}

#[test]
fn invalid_audio_settings_preserve_requested_and_running_configuration() {
    let mut rig = Rig::new();
    rig.start();
    let mut settings = AudioSettings::default();
    settings.input.buffer_frames = Some(97);
    rig.request(AppRequest::SetAudioSettings(settings));
    assert_eq!(rig.c.audio_settings, AudioSettings::default());
    assert_eq!(rig.c.active_audio_settings, Some(AudioSettings::default()));
    assert!(rig.c.graph.snapshot().last_error.is_some());
    assert_eq!(rig.c.core.phase(), SessionPhase::Running);
}

#[test]
fn start_session_block_size_matches_requested_and_confirmed_processing() {
    let mut rig = Rig::new();
    rig.request(AppRequest::Start(SessionSpec {
        source: InputSelection::Tone {
            frequency_hz: 440.0,
        },
        output_endpoint_id: "output".into(),
        gain: 1.0,
        pan: 0.0,
        max_block_frames: 512,
    }));
    rig.wait(|r| r.c.core.phase() == SessionPhase::Running);
    assert_eq!(rig.c.audio_settings.processing.block_frames, 512);
    assert_eq!(
        rig.c
            .active_audio_settings
            .as_ref()
            .unwrap()
            .processing
            .block_frames,
        512
    );
    assert_eq!(rig.c.core.desired().unwrap().max_block_frames, 512);
    assert_eq!(
        rig.driver
            .owner
            .as_ref()
            .unwrap()
            .observer
            .read()
            .desired
            .processing
            .engine
            .max_block_frames,
        512
    );
}

#[test]
fn f32_only_factory_reports_unsupported_precision_without_opening_a_host() {
    let mut rig = Rig::new();
    rig.request(AppRequest::EditGraph(GraphEdit::BindOutput {
        node: rig.node(NodeKind::Sink),
        endpoint_id: "output".into(),
    }));
    let mut settings = AudioSettings::default();
    settings.processing.precision = ProcessingPrecision::F64;
    rig.request(AppRequest::SetAudioSettings(settings));
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| r.c.core.phase() == SessionPhase::Failed);
    assert_eq!(rig.c.active_audio_settings, None);
    assert!(rig.c.graph.snapshot().last_error.unwrap().contains("f64"));
    assert_eq!(rig.state.prepares.load(Ordering::SeqCst), 0);
}

#[test]
fn f64_settings_open_the_f64_host_and_retire_on_precision_change() {
    let mut rig = Rig::new();
    rig.request(AppRequest::EditGraph(GraphEdit::BindOutput {
        node: rig.node(NodeKind::Sink),
        endpoint_id: "output".into(),
    }));
    let backend = FakeBackend(rig.state.clone());
    rig.driver = ManagedDriver::new(|_| {
        Err(host::BackendError::Unsupported {
            kind: host::UnsupportedKind::InvalidRequest,
            detail: "f32 should not be selected".into(),
        })
    })
    .with_f64_factory(move |_| Ok(Box::new(backend.clone())));
    let mut settings = AudioSettings::default();
    settings.processing.precision = ProcessingPrecision::F64;
    settings.processing.sample_rate = 44_100;
    rig.request(AppRequest::SetAudioSettings(settings.clone()));
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| r.c.core.phase() == SessionPhase::Running);
    let owner = rig.driver.owner.as_ref().unwrap();
    assert!(matches!(owner.host, AudioHost::F64(_)));
    assert_eq!(
        owner
            .observer
            .read()
            .desired
            .processing
            .engine
            .processing_sr,
        44_100.0
    );
    assert_eq!(rig.c.active_audio_settings, Some(settings));
    rig.request(AppRequest::SetAudioSettings(AudioSettings::default()));
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| r.c.core.phase() == SessionPhase::Failed);
    assert_eq!(rig.state.stops.load(Ordering::SeqCst), 1);
    assert_eq!(rig.c.active_audio_settings, None);
}

/// Holds one effective-source subscription across ticks and follows the
/// topic the service advertises for the node: each subscription only reads
/// publications made after it (the engine's watermark excludes replay), so
/// it must survive a poll, and a replaced topic forces a fresh subscription.
struct EffectiveSourceProbe {
    node: NodeId,
    source: Option<ManagedEffectiveSource>,
    subscription: Option<ManagedEffectiveSourceSubscription>,
}

impl EffectiveSourceProbe {
    fn new(node: NodeId) -> Self {
        Self {
            node,
            source: None,
            subscription: None,
        }
    }

    /// `None` while the node has no topic, its topic is being replaced, or
    /// nothing was published since the subscription.
    fn poll(
        &mut self,
        topics: &BTreeMap<NodeId, ManagedEffectiveSource>,
    ) -> Option<EffectiveSource> {
        let source = topics.get(&self.node)?;
        if self.source.as_ref() != Some(source) {
            // A retired handle is rejected; the next tick advertises its
            // replacement.
            self.subscription = source.subscribe().ok();
            self.source = self.subscription.as_ref().map(|_| source.clone());
        }
        self.subscription.as_mut()?.read_latest()
    }
}

#[test]
fn effective_source_topics_follow_the_confirmed_dynamics_nodes() {
    let mut rig = Rig::new();
    rig.start();
    // The default graph carries no dynamics node, so there is nothing to
    // observe yet.
    assert!(rig.c.signals.topics.node_effective_sources.is_empty());

    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Limiter,
        channels: 2,
    }));
    let limiter = rig.node(NodeKind::Limiter);
    let graph = rig.c.graph.snapshot().graph;
    let source = rig.node(NodeKind::Source);
    let sink = rig.node(NodeKind::Sink);
    let edge = graph
        .edges()
        .iter()
        .find(|edge| edge.dst() == sink)
        .unwrap();
    rig.request(AppRequest::EditGraph(GraphEdit::Disconnect(edge.id())));
    for (from, to) in [(source, limiter), (limiter, sink)] {
        rig.request(AppRequest::EditGraph(GraphEdit::Connect {
            source: graph.get_node(from).unwrap().outputs()[0].id(),
            destination: graph.get_node(to).unwrap().inputs()[0].id(),
        }));
    }
    rig.request(AppRequest::ApplyGraph);
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut probe = EffectiveSourceProbe::new(limiter);
    // The default Auto request without a sidechain input observes Internal.
    while probe.poll(&rig.c.signals.topics.node_effective_sources)
        != Some(EffectiveSource::Internal)
    {
        rig.tick();
        assert!(
            Instant::now() < deadline,
            "limiter effective source never arrived: {:?}",
            rig.c.graph.snapshot().last_error
        );
    }
    let sources = &rig.c.signals.topics.node_effective_sources;
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[&limiter].kind(), NodeKind::Limiter);

    // A sidechain feed from the graph's source flips the observation to
    // External: the Auto request follows the connected input.
    let source = rig.node(NodeKind::Source);
    let graph = rig.c.graph.snapshot().graph;
    rig.request(AppRequest::EditGraph(GraphEdit::Connect {
        source: graph.get_node(source).unwrap().outputs()[0].id(),
        destination: graph.get_node(limiter).unwrap().inputs()[1].id(),
    }));
    rig.request(AppRequest::ApplyGraph);
    while probe.poll(&rig.c.signals.topics.node_effective_sources)
        != Some(EffectiveSource::External)
    {
        rig.tick();
        assert!(
            Instant::now() < deadline,
            "external effective source never arrived: {:?}",
            rig.c.graph.snapshot().last_error
        );
    }
}

#[test]
fn each_strip_publishes_its_own_post_fader_level_only_on_demand() {
    let mut rig = Rig::new();
    rig.start();
    let input = rig.node(NodeKind::Source);
    let sink = rig.node(NodeKind::Sink);
    let deadline = Instant::now() + Duration::from_secs(8);
    while !rig.c.signals.topics.node_levels.contains_key(&input) {
        assert!(Instant::now() < deadline);
        rig.tick();
    }
    let source = rig.c.signals.topics.node_levels[&input].clone();
    assert_eq!(source.business_subscribers(), 0);
    assert_eq!(
        rig.c.signals.topics.node_levels[&sink].business_subscribers(),
        0
    );
    let lease = source.subscribe();
    rig.request(AppRequest::EditGraph(GraphEdit::SetMixer {
        node: input,
        state: crate::service::MixerState {
            gain: 0.5,
            ..Default::default()
        },
    }));
    rig.request(AppRequest::ApplyGraph);
    loop {
        rig.tick();
        let mut matched = false;
        lease.read_latest(|_epoch, window| {
            matched |= window.header().frame_end > window.header().frame_start
                && window.elements().iter().all(|level| {
                    (level.peak - 0.5).abs() < 0.00001 && (level.rms - 0.5).abs() < 0.00001
                });
        });
        if matched {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "source strip must publish its actual post-fader samples: {:?}",
            rig.c.graph.snapshot().last_error
        );
    }
    assert_eq!(
        rig.c.signals.topics.node_levels[&sink].business_subscribers(),
        0
    );
    drop(lease);
    assert_eq!(source.business_subscribers(), 0);
}

/// A running rig with a spectrum publisher spliced between the pan and the
/// sink, ticked until the bridge registered the analyzer's topic.
fn spectrum_rig(kind: NodeKind, tone_hz: usize) -> (Rig, moiren_core::graph::NodeId) {
    let mut rig = Rig::new();
    rig.state.tone_hz.store(tone_hz, Ordering::Relaxed);
    // Pace the fake owner at the session's 256-frame block maximum (5.3 ms
    // callbacks): the 8192-point default fills in 32 renders instead of a
    // thousand millisecond-tick ones, which a coarse Windows timer could
    // stretch past the publication deadline.
    rig.state.timed_meter_frames.store(256, Ordering::Relaxed);
    rig.start();
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind,
        channels: 2,
    }));
    let spectrum = rig.node(kind);
    let snapshot = rig.c.graph.snapshot();
    let source = rig.node(NodeKind::Source);
    let sink = rig.node(NodeKind::Sink);
    let final_edge = snapshot
        .graph
        .edges()
        .iter()
        .find(|edge| edge.dst() == sink)
        .unwrap()
        .id();
    rig.request(AppRequest::EditGraph(GraphEdit::Disconnect(final_edge)));
    for (source, destination) in [(source, spectrum), (spectrum, sink)] {
        rig.request(AppRequest::EditGraph(GraphEdit::Connect {
            source: snapshot.graph.get_node(source).unwrap().outputs()[0].id(),
            destination: snapshot.graph.get_node(destination).unwrap().inputs()[0].id(),
        }));
    }
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|rig| rig.c.signals.topics.node_spectra.contains_key(&spectrum));
    (rig, spectrum)
}

/// Pump the rig until a delivered window satisfies `accept`, which also
/// asserts whatever must hold for every window on the way.
fn wait_spectrum(
    rig: &mut Rig,
    subscriber: &mut moiren_signal::Subscriber<signals::SpectrumTopic>,
    mut accept: impl FnMut(&moiren_engine::spectrum::SpectrumWindow, &[f32]) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        rig.tick();
        rig.c.signals.pump_if_due(Instant::now());
        let mut matched = false;
        while let Some(window) = subscriber.next() {
            matched |= accept(window.header(), window.elements());
        }
        if matched {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "spectrum analyzer did not publish: {:?}",
            rig.c.graph.snapshot().last_error
        );
    }
}

#[test]
fn spectrum_bridge_relays_fft_windows_only_on_demand() {
    let (mut rig, spectrum) = spectrum_rig(NodeKind::SpectrumAnalyzer, 0);
    let topic = rig.c.signals.topics.node_spectra[&spectrum].clone();
    assert_eq!(topic.business_subscribers(), 0);
    for _ in 0..5 {
        rig.tick();
    }
    assert_eq!(
        rig.driver.spectra.as_ref().unwrap().demanded_spectra(),
        0,
        "no subscriber, no engine-side FFT demand"
    );
    let (mut ticket, request) =
        crate::service::signals::subscription_request(topic.clone(), Default::default());
    rig.c.signals.execute(request);
    let mut subscriber = ticket.try_take().unwrap().unwrap();
    // The fake backend feeds DC 1.0: once the analysis window has filled,
    // the one-sided magnitudes read 1.0 at the DC bin of each channel and
    // nothing mid-band, channel-major at the default 8192-point shape.
    wait_spectrum(&mut rig, &mut subscriber, |header, bins| {
        assert_eq!(header.fft_size, 8192);
        assert_eq!(header.channels, 2);
        assert!(header.sample_rate > 0.);
        assert!(header.frame_end > header.frame_start);
        assert_eq!(bins.len(), 2 * 4097);
        (bins[0] - 1.).abs() < 0.02 && (bins[4097] - 1.).abs() < 0.02 && bins[2048].abs() < 1e-3
    });
    assert_eq!(rig.driver.spectra.as_ref().unwrap().demanded_spectra(), 1);
    drop(subscriber);
    assert_eq!(topic.business_subscribers(), 0);
    for _ in 0..5 {
        rig.tick();
    }
    assert_eq!(
        rig.driver.spectra.as_ref().unwrap().demanded_spectra(),
        0,
        "dropping the last subscriber releases the engine subscription"
    );
}

#[test]
fn fft_resize_reregisters_the_spectrum_topic() {
    use moiren_engine::spectrum::SpectrumSettings;

    let (mut rig, spectrum) = spectrum_rig(NodeKind::SpectrumAnalyzer, 0);
    let before = rig.c.signals.topics.node_spectra[&spectrum].clone();
    rig.request(AppRequest::EditGraph(GraphEdit::SetBuiltin {
        node: spectrum,
        state: crate::service::BuiltinState::SpectrumAnalyzer(
            SpectrumSettings::for_fft_size(65_536).unwrap(),
        ),
    }));
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|rig| {
        rig.c
            .signals
            .topics
            .node_spectra
            .get(&spectrum)
            .is_some_and(|topic| *topic != before)
    });
    let after = rig.c.signals.topics.node_spectra[&spectrum].clone();
    let (mut ticket, request) =
        crate::service::signals::subscription_request(after, Default::default());
    rig.c.signals.execute(request);
    let mut subscriber = ticket.try_take().unwrap().unwrap();
    let mut first_end = None;
    wait_spectrum(&mut rig, &mut subscriber, |header, bins| {
        assert_eq!(header.fft_size, 65_536);
        assert_eq!(header.frame_end - header.frame_start, 65_536);
        assert_eq!(bins.len(), 2 * 32_769);
        assert!((bins[0] - 1.).abs() < 0.02 && (bins[32_769] - 1.).abs() < 0.02);
        first_end
            .replace(header.frame_end)
            .is_some_and(|end| header.frame_start < end && end < header.frame_end)
    });
    assert_eq!(rig.c.signals.topics.node_spectra.len(), 1);
}

/// The EQ inspector reads the same relay as the analyzer card, but from the Eq
/// node's own post-strip output: the default flat EQ passes the fake
/// backend's DC, and the window carries the running sample rate so the UI
/// projects at the rate the filter actually ran at.
#[test]
fn eq_output_spectrum_relays_at_the_running_sample_rate() {
    let (mut rig, eq) = spectrum_rig(NodeKind::Eq, 0);
    let topic = rig.c.signals.topics.node_spectra[&eq].clone();
    let (mut ticket, request) =
        crate::service::signals::subscription_request(topic.clone(), Default::default());
    rig.c.signals.execute(request);
    let mut subscriber = ticket.try_take().unwrap().unwrap();
    wait_spectrum(&mut rig, &mut subscriber, |header, bins| {
        assert_eq!(header.fft_size, 8192);
        assert_eq!(header.channels, 2);
        assert!(header.sample_rate > 0.);
        assert_eq!(bins.len(), 2 * 4097);
        (bins[0] - 1.).abs() < 0.02 && (bins[4097] - 1.).abs() < 0.02
    });
    assert_eq!(rig.driver.spectra.as_ref().unwrap().demanded_spectra(), 1);
}

#[test]
fn eq_and_analyzer_resolve_the_same_tone_without_dc_or_stale_demand() {
    for kind in [NodeKind::Eq, NodeKind::SpectrumAnalyzer] {
        let (mut rig, id) = spectrum_rig(kind, 440);
        let topic = rig.c.signals.topics.node_spectra[&id].clone();
        assert_eq!(rig.driver.spectra.as_ref().unwrap().demanded_spectra(), 0);
        let (mut ticket, request) =
            crate::service::signals::subscription_request(topic, Default::default());
        rig.c.signals.execute(request);
        let mut reader = ticket.try_take().unwrap().unwrap();
        wait_spectrum(&mut rig, &mut reader, |header, bins| {
            let bin_hz = header.sample_rate / header.fft_size as f64;
            let expected = (440. / bin_hz).round() as usize;
            bins.chunks_exact(header.fft_size / 2 + 1).all(|channel| {
                let (peak, level) = channel
                    .iter()
                    .enumerate()
                    .max_by(|a, b| a.1.total_cmp(b.1))
                    .unwrap();
                peak == expected && *level > 0.8 && channel[0] < 0.001
            })
        });
        drop(reader);
        rig.wait(|rig| rig.driver.spectra.as_ref().unwrap().demanded_spectra() == 0);
    }
}

/// A departing node's tap must leave the registry (and the snapshot's
/// node map) without a trace and without an error, so the UI's resolve
/// drops the subscription instead of chasing a dead tap.
#[test]
fn removing_a_node_closes_its_level_tap_without_stalling_the_registry() {
    let mut rig = Rig::new();
    rig.start();
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Bus,
        channels: 2,
    }));
    let bus = rig.node(NodeKind::Bus);
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|rig| rig.c.signals.topics.node_levels.contains_key(&bus));
    rig.request(AppRequest::EditGraph(GraphEdit::RemoveNode(bus)));
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|rig| {
        !rig.c.signals.topics.node_levels.contains_key(&bus)
            && rig.c.graph.snapshot().active_revision
                == Some(rig.c.graph.snapshot().candidate_revision)
    });
    for _ in 0..5 {
        rig.tick();
    }
    let snapshot = rig.c.graph.snapshot();
    assert!(
        !snapshot
            .last_error
            .as_deref()
            .is_some_and(|error| error.contains("Node meters")),
        "{:?}",
        snapshot.last_error
    );
    assert_eq!(
        rig.c.signals.topics.node_levels.len(),
        snapshot.graph.nodes().len()
    );
}

#[test]
fn compressor_updates_are_acknowledged_live_without_rebuilding_or_touching_other_nodes() {
    use crate::service::CompressorParameter;
    let mut rig = Rig::new();
    rig.start();
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Compressor,
        channels: 2,
    }));
    let compressor = rig.node(NodeKind::Compressor);
    let snapshot = rig.c.graph.snapshot();
    let source = rig.node(NodeKind::Source);
    let sink = rig.node(NodeKind::Sink);
    let final_edge = snapshot
        .graph
        .edges()
        .iter()
        .find(|edge| edge.dst() == sink)
        .unwrap()
        .id();
    rig.request(AppRequest::EditGraph(GraphEdit::Disconnect(final_edge)));
    for (source, destination) in [(source, compressor), (compressor, sink)] {
        rig.request(AppRequest::EditGraph(GraphEdit::Connect {
            source: snapshot.graph.get_node(source).unwrap().outputs()[0].id(),
            destination: snapshot.graph.get_node(destination).unwrap().inputs()[0].id(),
        }));
    }
    rig.request(AppRequest::EditGraph(GraphEdit::SetCompressor {
        node: compressor,
        parameter: CompressorParameter::Ratio,
        value: 1.,
    }));
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|rig| {
        rig.c.graph.snapshot().active_revision == Some(rig.c.graph.snapshot().candidate_revision)
            && rig.sample() == 1.
    });
    let prepares = rig.state.prepares.load(Ordering::SeqCst);
    rig.request(AppRequest::EditGraph(GraphEdit::SetCompressor {
        node: compressor,
        parameter: CompressorParameter::OutputGain,
        value: -6.020599913279624,
    }));
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|rig| {
        rig.c.graph.snapshot().active_revision == Some(rig.c.graph.snapshot().candidate_revision)
            && (rig.sample() - 0.5).abs() < 0.00001
    });
    assert_eq!(rig.state.prepares.load(Ordering::SeqCst), prepares);
    assert_eq!(rig.state.starts.load(Ordering::SeqCst), 1);
    assert_eq!(
        rig.c.graph.snapshot().node(source).unwrap().mixer,
        snapshot.node(source).unwrap().mixer
    );
}

#[test]
fn mixer_edits_apply_live_without_rebuilding_or_waiting_for_apply() {
    let mut rig = Rig::new();
    rig.start();
    let source = rig.node(NodeKind::Source);
    let before = rig.c.graph.snapshot();
    let prepares = rig.state.prepares.load(Ordering::SeqCst);
    rig.request(AppRequest::EditGraph(GraphEdit::SetMixer {
        node: source,
        state: crate::service::MixerState {
            gain: 0.5,
            ..Default::default()
        },
    }));
    rig.wait(|rig| rig.sample() == 0.5);
    assert_eq!(rig.state.prepares.load(Ordering::SeqCst), prepares);
    assert_eq!(rig.state.starts.load(Ordering::SeqCst), 1);
    assert_eq!(
        rig.c.graph.snapshot().active_revision,
        before.active_revision
    );
    assert_eq!(rig.c.graph.snapshot().graph.edges(), before.graph.edges());
    rig.request(AppRequest::EditGraph(GraphEdit::SetMixer {
        node: source,
        state: crate::service::MixerState {
            muted: true,
            ..Default::default()
        },
    }));
    rig.wait(|rig| rig.sample() == 0.);
}

#[test]
fn topology_edits_auto_apply_after_the_debounce_without_a_request() {
    let mut rig = Rig::new();
    rig.start();
    rig.wait(|rig| {
        rig.c.graph.snapshot().active_revision == Some(rig.c.graph.snapshot().candidate_revision)
    });
    let starts = rig.state.starts.load(Ordering::SeqCst);
    let prepares = rig.state.prepares.load(Ordering::SeqCst);
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Bus,
        channels: 2,
    }));
    // No ApplyGraph request is issued: the rebuild fires on its own.
    rig.wait(|rig| {
        rig.c.graph.snapshot().active_revision == Some(rig.c.graph.snapshot().candidate_revision)
    });
    assert_eq!(rig.state.starts.load(Ordering::SeqCst), starts);
    assert!(rig.state.prepares.load(Ordering::SeqCst) > prepares);
}

#[test]
fn failed_auto_apply_keeps_audio_running_and_the_next_edit_retries() {
    let mut rig = Rig::new();
    rig.start();
    rig.wait(|rig| {
        rig.c.graph.snapshot().active_revision == Some(rig.c.graph.snapshot().candidate_revision)
    });
    let source = rig.node(NodeKind::Source);
    rig.request(AppRequest::EditGraph(GraphEdit::SetMixer {
        node: source,
        state: crate::service::MixerState {
            gain: 0.5,
            ..Default::default()
        },
    }));
    rig.wait(|rig| rig.sample() == 0.5);
    rig.state.fail_update.store(true, Ordering::SeqCst);
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Bus,
        channels: 2,
    }));
    // The automatic rebuild fails; audio keeps running on the old graph.
    rig.wait(|rig| rig.c.graph.snapshot().last_error.is_some());
    assert_eq!(rig.c.core.phase(), SessionPhase::Running);
    assert_eq!(rig.sample(), 0.5);
    // The next edit retries the rebuild and this time it activates.
    rig.state.fail_update.store(false, Ordering::SeqCst);
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Bus,
        channels: 2,
    }));
    rig.wait(|rig| {
        rig.c.graph.snapshot().active_revision == Some(rig.c.graph.snapshot().candidate_revision)
            && rig.c.graph.snapshot().last_error.is_none()
    });
    assert_eq!(rig.sample(), 0.5);
}

/// Design 23 §6 (audit fact F6, the ghost rewrite): with no selection ledger
/// left to mirror, clearing the primary Source's binding and starting by
/// graph leaves the node unbound, fails on the node it names, and repairs
/// cleanly once the binding is restored.
#[test]
fn clearing_the_primary_source_binding_fails_on_the_node_and_repairs_cleanly() {
    let mut rig = Rig::new();
    rig.start();
    let source = rig.node(NodeKind::Source);
    rig.request(AppRequest::EditGraph(GraphEdit::ClearBinding(source)));
    rig.request(AppRequest::ApplyGraph);
    // The always-on session keeps running: the rejection lands on the node
    // it names instead of stopping audio.
    rig.wait(|r| {
        let graph = r.c.graph.snapshot();
        r.c.core.phase() == SessionPhase::Running
            && graph.active_revision == Some(graph.candidate_revision)
            && !graph.faults.is_empty()
    });
    let snapshot = rig.c.graph.snapshot();
    assert!(
        snapshot
            .nodes
            .iter()
            .find(|entry| entry.id == source)
            .unwrap()
            .source
            .is_none(),
        "nothing rewrites a stale selection back into the node"
    );
    assert!(snapshot.faults.iter().any(|fault| {
        fault.subject == GraphSubject::Node(source)
            && fault.cause == "The Source node is not bound to an input source"
    }));
    // The repair clears the fault group on the next successful edit, and
    // the following apply runs the repaired graph.
    rig.request(AppRequest::EditGraph(GraphEdit::BindSource {
        node: source,
        source: InputSelection::Tone {
            frequency_hz: 440.0,
        },
    }));
    rig.wait(|r| r.c.graph.snapshot().faults.is_empty());
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| {
        let graph = r.c.graph.snapshot();
        r.c.core.phase() == SessionPhase::Running
            && graph.active_revision == Some(graph.candidate_revision)
    });
}

#[test]
fn solo_edits_fan_out_live_strip_mutes_to_parallel_sources() {
    let mut rig = Rig::new();
    rig.start();
    let source = rig.node(NodeKind::Source);
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Source,
        channels: 2,
    }));
    let other = rig
        .c
        .graph
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Source && node.id() != source)
        .unwrap()
        .id();
    rig.request(AppRequest::EditGraph(GraphEdit::BindSource {
        node: other,
        source: crate::service::InputSelection::Tone {
            frequency_hz: 440.0,
        },
    }));
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|rig| {
        rig.c.graph.snapshot().active_revision == Some(rig.c.graph.snapshot().candidate_revision)
    });
    let other = rig
        .c
        .graph
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Source && node.id() != source)
        .unwrap()
        .id();
    let prepares = rig.state.prepares.load(Ordering::SeqCst);
    // Soloing the chain source silences the parallel branch live.
    rig.request(AppRequest::EditGraph(GraphEdit::SetMixer {
        node: source,
        state: crate::service::MixerState {
            solo: true,
            ..Default::default()
        },
    }));
    rig.wait(|rig| {
        rig.driver.strip_live.get(&other) == Some(&(1.0, true))
            && rig.driver.unsent.is_empty()
            && rig.driver.parameters.is_empty()
    });
    assert_eq!(rig.state.prepares.load(Ordering::SeqCst), prepares);
    // The soloed chain itself stays audible at unity gain.
    assert_eq!(rig.driver.strip_live.get(&source), Some(&(1.0, false)));
}

#[test]
fn overflowing_live_parameter_queue_counts_the_dropped_update() {
    let mut r = Rig::new();
    r.start();
    let node = r.node(NodeKind::Sink);
    // Pre-fill the bounded 64-slot queue, then submit one more target: the
    // drop is counted as a cumulative fact without changing the queue policy.
    r.driver.unsent = vec![
        (
            ParameterTarget::Strip {
                node,
                parameter: StripParameter::EffectiveMute,
            },
            ParamValue::Bool(true),
        );
        64
    ];
    r.driver.submit_parameter(
        &mut r.c,
        ParameterTarget::Strip {
            node,
            parameter: StripParameter::Gain,
        },
        ParamValue::Float(1.0),
    );
    assert_eq!(r.c.control.dropped_parameters, 1);
    assert_eq!(
        crate::service::snapshot(&r.c).control.dropped_parameters,
        1,
        "the degradation count is a published snapshot fact"
    );
    assert!(
        r.c.graph
            .snapshot()
            .faults
            .iter()
            .any(|fault| fault.cause
                == "The live parameter queue is busy; the candidate value is kept"),
        "the located busy fault still rides the fault channel"
    );
}

#[test]
fn late_topology_activation_preserves_newer_parameter_apply_ack_barrier() {
    let mut r = Rig::new();
    r.start();
    let original = r.c.graph.snapshot().active_revision;
    r.state.block_update.store(true, Ordering::SeqCst);
    r.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Bus,
        channels: 2,
    }));
    r.request(AppRequest::ApplyGraph);
    r.wait(|r| r.state.prepares.load(Ordering::SeqCst) >= 2);
    let topology_revision = r.c.graph.snapshot().candidate_revision;
    let sink = r.node(NodeKind::Sink);
    r.request(AppRequest::EditGraph(GraphEdit::SetMixer {
        node: sink,
        state: crate::service::MixerState {
            gain: 0.25,
            ..Default::default()
        },
    }));
    r.request(AppRequest::ApplyGraph);
    let parameter_revision = r.c.graph.snapshot().candidate_revision;
    let no_parameter_submissions = RoundBudget {
        applied: 0,
        ..RoundBudget::default()
    };
    r.wait_with_budget(
        |r| r.confirmation_revision() == Some((parameter_revision, 2)),
        no_parameter_submissions,
    );
    assert!(!r.driver.confirmation_values.is_empty());
    r.state.block_update.store(false, Ordering::SeqCst);
    r.wait_with_budget(
        |r| {
            r.driver.edits.is_empty()
                && r.driver
                    .owner
                    .as_ref()
                    .unwrap()
                    .observer
                    .snapshot()
                    .active_revision
                    == Some(2)
        },
        no_parameter_submissions,
    );
    assert_eq!(r.confirmation_revision(), Some((parameter_revision, 2)));
    assert!(!r.driver.confirmation_values.is_empty());
    assert_eq!(r.c.graph.snapshot().active_revision, original);
    assert_eq!(
        r.c.graph.snapshot().pending_revision,
        Some(parameter_revision)
    );
    assert_ne!(
        r.driver.owner.as_ref().unwrap().active_revision.1,
        topology_revision
    );
    r.wait(|r| r.c.graph.snapshot().active_revision == Some(parameter_revision));
    assert_eq!(r.sample(), 0.25);
}

#[test]
fn late_topology_activation_cannot_regress_completed_newer_parameter_apply() {
    let mut r = Rig::new();
    r.start();
    r.state.block_update.store(true, Ordering::SeqCst);
    r.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Bus,
        channels: 2,
    }));
    r.request(AppRequest::ApplyGraph);
    r.wait(|r| r.state.prepares.load(Ordering::SeqCst) >= 2);
    let sink = r.node(NodeKind::Sink);
    r.request(AppRequest::EditGraph(GraphEdit::SetMixer {
        node: sink,
        state: crate::service::MixerState {
            gain: 0.25,
            ..Default::default()
        },
    }));
    r.request(AppRequest::ApplyGraph);
    let parameter_revision = r.c.graph.snapshot().candidate_revision;
    r.wait(|r| r.driver.owner.as_ref().unwrap().active_revision == (2, parameter_revision));
    assert_eq!(
        r.driver
            .owner
            .as_ref()
            .unwrap()
            .observer
            .snapshot()
            .active_revision,
        Some(1)
    );
    r.state.block_update.store(false, Ordering::SeqCst);
    r.wait(|r| r.c.graph.snapshot().active_revision == Some(parameter_revision));
    for _ in 0..10 {
        r.tick();
    }
    assert_eq!(
        r.driver.owner.as_ref().unwrap().active_revision,
        (2, parameter_revision)
    );
    assert_eq!(
        r.c.graph.snapshot().active_revision,
        Some(parameter_revision)
    );
}

#[test]
fn queued_same_structure_apply_requires_acks_despite_an_older_observer_basis() {
    use std::sync::atomic::AtomicBool;
    struct ReleaseOnDrop(Arc<AtomicBool>);
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let mut r = Rig::new();
    r.start();
    let original = r.c.graph.snapshot().active_revision;
    let entered = Arc::new(AtomicBool::new(false));
    let release = Arc::new(AtomicBool::new(false));
    let release_on_drop = ReleaseOnDrop(release.clone());
    let callback_entered = entered.clone();
    let callback_release = release.clone();
    let _gate_receipt = r
        .driver
        .owner
        .as_ref()
        .unwrap()
        .control
        .edit(move |_| {
            callback_entered.store(true, Ordering::SeqCst);
            while !callback_release.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(())
        })
        .unwrap();
    r.wait(|_| entered.load(Ordering::SeqCst));
    r.state.pause_audio.store(true, Ordering::SeqCst);
    let no_parameter_submissions = RoundBudget {
        applied: 0,
        ..RoundBudget::default()
    };
    r.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Bus,
        channels: 2,
    }));
    r.request(AppRequest::ApplyGraph);
    r.tick_with_budget(no_parameter_submissions);
    let sink = r.node(NodeKind::Sink);
    r.request(AppRequest::EditGraph(GraphEdit::SetMixer {
        node: sink,
        state: crate::service::MixerState {
            gain: 0.25,
            ..Default::default()
        },
    }));
    r.request(AppRequest::ApplyGraph);
    r.tick_with_budget(no_parameter_submissions);
    let parameter_revision = r.c.graph.snapshot().candidate_revision;
    assert_eq!(
        r.driver
            .owner
            .as_ref()
            .unwrap()
            .observer
            .snapshot()
            .desired_revision,
        1
    );
    drop(release_on_drop);
    r.wait_with_budget(
        |r| r.confirmation_revision() == Some((parameter_revision, 2)),
        no_parameter_submissions,
    );
    assert!(!r.driver.confirmation_values.is_empty());
    assert_eq!(r.c.graph.snapshot().active_revision, original);
    r.state.pause_audio.store(false, Ordering::SeqCst);
    r.wait(|r| r.c.graph.snapshot().active_revision == Some(parameter_revision));
    assert_eq!(r.sample(), 0.25);
}

#[test]
fn apply_ack_for_a_new_parameter_target_waits_for_pending_topology_mapping() {
    let mut r = Rig::new();
    r.start();
    let original = r.c.graph.snapshot().active_revision;
    r.state.block_update.store(true, Ordering::SeqCst);
    r.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Gain,
        channels: 2,
    }));
    let gain = r.c.graph.snapshot().graph.nodes().last().unwrap().id();
    r.request(AppRequest::ApplyGraph);
    r.wait(|r| r.state.prepares.load(Ordering::SeqCst) >= 2);
    r.request(AppRequest::EditGraph(GraphEdit::SetGain {
        node: gain,
        gain: 0.25,
    }));
    r.request(AppRequest::ApplyGraph);
    let revision = r.c.graph.snapshot().candidate_revision;
    r.wait(|r| r.confirmation_revision() == Some((revision, 2)));
    for _ in 0..10 {
        r.tick();
    }
    assert_eq!(r.c.graph.snapshot().active_revision, original);
    assert_eq!(r.c.graph.snapshot().pending_revision, Some(revision));
    assert!(r.c.graph.snapshot().last_error.is_none());
    assert!(
        r.driver
            .parameters
            .iter()
            .any(|pending| pending
                .confirmation
                .is_some_and(|confirmation| confirmation.revision == revision
                    && confirmation.host_revision == 2))
    );
    assert!(
        r.driver
            .parameters
            .iter()
            .all(|pending| !matches!(pending.receipt.outcome(), ParameterOutcome::Rejected(_)))
    );
    r.state.block_update.store(false, Ordering::SeqCst);
    r.wait(|r| r.c.graph.snapshot().active_revision == Some(revision));
    assert!(matches!(
        r.c.control.last_result.unwrap().code,
        moiren_core::protocol::ReplyCode::Applied | moiren_core::protocol::ReplyCode::AppliedLate
    ));
    assert_eq!(r.state.starts.load(Ordering::SeqCst), 1);
}

#[test]
fn repeated_same_candidate_apply_keeps_its_own_future_target_ack_barrier() {
    let mut r = Rig::new();
    r.start();
    let original = r.c.graph.snapshot().active_revision;
    let no_parameter_submissions = RoundBudget {
        applied: 0,
        ..RoundBudget::default()
    };
    r.state.block_update.store(true, Ordering::SeqCst);
    r.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Gain,
        channels: 2,
    }));
    let target = ParameterTarget::Node {
        node: r.c.graph.snapshot().graph.nodes().last().unwrap().id(),
        parameter: moiren_engine::processor::Gain::LEVEL,
    };
    r.request(AppRequest::ApplyGraph);
    r.wait(|r| r.state.prepares.load(Ordering::SeqCst) >= 2);
    let revision = r.c.graph.snapshot().candidate_revision;
    r.request(AppRequest::ApplyGraph);
    r.wait_with_budget(
        |r| r.confirmation_revision() == Some((revision, 2)),
        no_parameter_submissions,
    );
    let first = r.driver.confirm_parameters.unwrap();
    let total = r.driver.confirmation_values.len();
    assert!(total > 1);
    assert!(r.driver.unsent.is_empty());
    // Keep an unsent tail while observing receipts: active-target ACKs may
    // finish at any time, and future-only targets do not retain the barrier.
    // No pause flag, sleep or assumption about an in-flight callback is needed.
    let through_target = r
        .driver
        .confirmation_values
        .iter()
        .position(|(pending, _)| *pending == target)
        .unwrap()
        + 1;
    assert!(through_target <= 32 && through_target < r.driver.confirmation_values.len());
    let through_target_budget = RoundBudget {
        applied: through_target,
        ..RoundBudget::default()
    };
    r.tick_with_budget(through_target_budget);
    r.wait_with_budget(
        |r| {
            r.driver.parameters.iter().any(|pending| {
                pending.target == target
                    && pending.confirmation == Some(first)
                    && pending.receipt.outcome() == ParameterOutcome::Accepted
            })
        },
        no_parameter_submissions,
    );
    let older = r
        .driver
        .parameters
        .iter()
        .find(|pending| pending.target == target && pending.confirmation == Some(first))
        .expect("new Gain request waits for topology mapping")
        .receipt
        .clone();
    r.request(AppRequest::ApplyGraph);
    r.wait_with_budget(
        |r| {
            r.confirmation_revision() == Some((revision, 2))
                && r.driver
                    .confirm_parameters
                    .is_some_and(|next| next.id > first.id)
        },
        no_parameter_submissions,
    );
    let repeated = r.driver.confirm_parameters.unwrap();
    assert_eq!(
        repeated.id,
        r.driver.owner.as_ref().unwrap().latest_apply_id
    );
    assert_eq!(r.driver.confirmation_values.len(), total);
    r.tick_with_budget(through_target_budget);
    r.wait_with_budget(
        |r| {
            older.outcome() == ParameterOutcome::Superseded
                && r.driver.parameters.iter().any(|pending| {
                    pending.target == target
                        && pending.confirmation == Some(repeated)
                        && pending.receipt.outcome() == ParameterOutcome::Accepted
                })
        },
        no_parameter_submissions,
    );
    // The unsent tail keeps this Apply's own barrier observable independently
    // of RT progress. Once flushed, the barrier may validly be consumed; the
    // blocked topology must still prevent graph confirmation.
    assert!(!r.driver.confirmation_values.is_empty());
    assert_eq!(r.driver.confirm_parameters, Some(repeated));
    assert_eq!(r.c.graph.snapshot().candidate_revision, revision);
    assert_eq!(r.c.graph.snapshot().pending_revision, Some(revision));
    assert_eq!(r.c.graph.snapshot().active_revision, original);
    r.tick();
    assert!(r.driver.confirmation_values.is_empty());
    assert_eq!(r.c.graph.snapshot().pending_revision, Some(revision));
    assert_eq!(r.c.graph.snapshot().active_revision, original);
    r.state.block_update.store(false, Ordering::SeqCst);
    r.wait(|r| {
        r.c.graph.snapshot().active_revision == Some(revision) && r.c.control.accepted_pending == 0
    });
    assert_eq!(r.state.starts.load(Ordering::SeqCst), 1);
}

#[test]
fn compatible_topology_swap_retains_owner_epoch_and_confirms_latest_revision() {
    let mut r = Rig::new();
    r.start();
    let before = r.driver.owner.as_ref().unwrap().observer.snapshot();
    r.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Bus,
        channels: 2,
    }));
    let revision = r.c.graph.snapshot().candidate_revision;
    assert_ne!(r.c.graph.snapshot().active_revision, Some(revision));
    r.request(AppRequest::ApplyGraph);
    r.wait(|r| r.c.graph.snapshot().active_revision == Some(revision));
    let after = r.driver.owner.as_ref().unwrap().observer.snapshot();
    assert_eq!(before.owner_generation, after.owner_generation);
    assert_eq!(
        before.timeline.unwrap().epoch,
        after.timeline.unwrap().epoch
    );
    assert_eq!(r.state.starts.load(Ordering::SeqCst), 1);
    assert_eq!(r.sample(), 1.0);
}

#[test]
fn rejected_compilation_preserves_running_output_and_active_revision() {
    let mut r = Rig::new();
    r.start();
    let active = r.c.graph.snapshot().active_revision;
    let receipt = r
        .driver
        .owner
        .as_ref()
        .unwrap()
        .control
        .edit(|p| {
            p.processing.audio_byte_budget = 1;
            Ok(())
        })
        .unwrap();
    r.wait(|r| {
        matches!(
            r.driver.owner.as_ref().unwrap().observer.snapshot().update,
            UpdateState::Blocked { .. }
        )
    });
    assert!(matches!(receipt.outcome(), EditOutcome::Accepted { .. }));
    assert_eq!(r.c.core.phase(), SessionPhase::Running);
    assert_eq!(r.c.graph.snapshot().active_revision, active);
    assert_eq!(r.sample(), 1.0);
    assert_eq!(r.state.starts.load(Ordering::SeqCst), 1);
}

#[test]
fn node_send_and_stereo_parameters_receive_actual_realtime_acks() {
    let mut r = Rig::new();
    let source = r.node(NodeKind::Source);
    let sink = r.node(NodeKind::Sink);
    // Inserting explicit Gain/Pan nodes makes `configure_session` write the
    // session gain there, so the Sink strip must be brought back to unity
    // explicitly; the default Sink strip now starts muted.
    r.c.graph
        .edit(GraphEdit::SetMixer {
            node: sink,
            state: crate::service::MixerState::default(),
        })
        .unwrap();
    let edge = r.c.graph.snapshot().graph.edges()[0].id();
    r.c.graph.edit(GraphEdit::Disconnect(edge)).unwrap();
    r.c.graph
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Gain,
            channels: 2,
        })
        .unwrap();
    r.c.graph
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Pan,
            channels: 2,
        })
        .unwrap();
    let gain = r.node(NodeKind::Gain);
    let pan = r.node(NodeKind::Pan);
    let graph = r.c.graph.snapshot().graph;
    for (from, to) in [(source, gain), (gain, pan), (pan, sink)] {
        r.c.graph
            .edit(GraphEdit::Connect {
                source: graph.get_node(from).unwrap().outputs()[0].id(),
                destination: graph.get_node(to).unwrap().inputs()[0].id(),
            })
            .unwrap();
    }
    r.start();
    r.request(AppRequest::EditGraph(GraphEdit::SetGain {
        node: gain,
        gain: 0.5,
    }));
    r.request(AppRequest::EditGraph(GraphEdit::SetPan {
        node: pan,
        pan: 0.5,
    }));
    r.request(AppRequest::EditGraph(GraphEdit::SetMono {
        node: pan,
        mono: true,
    }));
    r.wait(|r| {
        (r.sample() - 0.375).abs() < 1e-6
            && r.c.control.accepted_pending == 0
            && r.c.control.pending_node_parameters == 0
    });
    assert!(matches!(
        r.c.control.last_result.unwrap().code,
        moiren_core::protocol::ReplyCode::Applied | moiren_core::protocol::ReplyCode::AppliedLate
    ));
    let edge = r.c.graph.snapshot().graph.edges()[2].id();
    r.request(AppRequest::EditGraph(GraphEdit::SetSend {
        edge,
        params: moiren_core::graph::SendParams {
            gain: 0.5,
            ..Default::default()
        },
    }));
    r.wait(|r| {
        (r.sample() - 0.1875).abs() < 1e-6
            && r.c.control.accepted_pending == 0
            && r.c.control.pending_node_parameters == 0
    });
}

#[test]
fn loaded_document_equal_node_ids_cannot_control_previous_project() {
    let mut r = Rig::new();
    r.start();
    let old_host = r.driver.owner.as_ref().unwrap().observer.read().host_id;
    let snapshot = r.c.graph.snapshot();
    let sink = r.node(NodeKind::Sink);
    r.request(AppRequest::ReplaceGraph {
        graph: snapshot.graph,
        nodes: snapshot.nodes,
    });
    r.request(AppRequest::EditGraph(GraphEdit::SetMixer {
        node: sink,
        state: crate::service::MixerState {
            gain: 0.25,
            ..Default::default()
        },
    }));
    for _ in 0..10 {
        r.tick();
    }
    assert_eq!(r.sample(), 1.0);
    assert_eq!(r.c.control.accepted_pending, 0);
    r.request(AppRequest::ApplyGraph);
    r.wait(|r| r.c.core.phase() == SessionPhase::Running && (r.sample() - 0.25).abs() < 1e-6);
    assert_ne!(
        old_host,
        r.driver.owner.as_ref().unwrap().observer.read().host_id
    );
    assert_eq!(r.state.starts.load(Ordering::SeqCst), 2);
}

#[test]
fn exit_cancels_pending_preparation_and_destroys_owners_off_service_thread() {
    let mut r = Rig::new();
    r.start();
    r.state.block_update.store(true, Ordering::SeqCst);
    r.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Bus,
        channels: 2,
    }));
    r.request(AppRequest::ApplyGraph);
    r.wait(|r| r.state.prepares.load(Ordering::SeqCst) >= 2);
    r.c.core.begin_exit();
    r.driver.begin_exit(&mut r.c, &mut r.pool);
    assert_eq!(r.c.active_latency_profile, None);
    r.wait(|r| r.driver.is_drained() && r.c.core.phase() == SessionPhase::Exiting);
    assert_eq!(r.state.stops.load(Ordering::SeqCst), 1);
    assert!(
        r.state
            .drops
            .lock()
            .unwrap()
            .iter()
            .all(|name| name != "fake-audio-owner" && name != "app-service")
    );
}

#[test]
fn legacy_meter_subscription_receives_managed_host_audio_windows() {
    let mut r = Rig::new();
    // Demand exists before the session: the lease counts, and the
    // registry binds the engine subscription on the first poll with an
    // owner.
    let lease = r.c.signals.topics.tone_output.subscribe();
    r.start();
    r.wait(|r| {
        r.driver
            .spectra
            .as_ref()
            .is_some_and(|_| r.state.last_sample.load(Ordering::SeqCst) != 0)
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        r.tick();
        let mut delivered = false;
        lease.read_latest(|_epoch, window| {
            assert_eq!(window.elements()[0].peak, 1.0);
            assert_eq!(window.elements()[0].rms, 1.0);
            assert!(window.header().frame_end > window.header().frame_start);
            delivered = true;
        });
        if delivered {
            break;
        }
        assert!(Instant::now() < deadline, "managed meter did not publish");
    }
}

/// Decision D-4 route B regression (the deleted relay gate's semantic on
/// the direct path): a UI lease reads the engine's windows with no relay
/// copy in between, keeps receiving them across a graph hot swap, releases
/// the engine demand completely when dropped, and a re-shown lease picks
/// fresh windows immediately while a sibling lease kept the topic warm.
#[test]
fn direct_level_lease_delivers_windows_across_hot_swap_and_hide_show() {
    let mut rig = Rig::new();
    rig.start();
    let sink = rig.node(NodeKind::Sink);
    rig.wait(|rig| rig.c.signals.topics.node_levels.contains_key(&sink));
    let source = rig.c.signals.topics.node_levels[&sink].clone();
    let mut lease = source.subscribe();
    rig.wait(|rig| rig.c.levels.demanded_levels() == 1);
    let deadline = Instant::now() + Duration::from_secs(5);
    let last_frame_end = loop {
        rig.tick();
        if let Some(header) = lease.read_latest(|_epoch, window| *window.header()) {
            assert!(header.timeline_epoch != 0);
            assert!(header.frame_end > header.frame_start);
            break header.frame_end;
        }
        assert!(
            Instant::now() < deadline,
            "direct lease received no windows"
        );
    };
    // A sibling lease stands in for an independent analysis reader.
    let analysis = source.subscribe();
    assert_eq!(source.business_subscribers(), 2);
    // Graph hot swap: the plan rebuilds in place, and the window stream
    // must not stall (this continuity is why the relay existed).
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Bus,
        channels: 2,
    }));
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|rig| {
        rig.c.graph.snapshot().active_revision == Some(rig.c.graph.snapshot().candidate_revision)
    });
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        rig.tick();
        if lease
            .read_latest(|_epoch, window| window.header().frame_end > last_frame_end)
            .unwrap_or(false)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "windows stalled across the hot swap: {:?}",
            rig.c.graph.snapshot().last_error
        );
    }
    // Hide: dropping the lease releases its engine subscription outright.
    drop(lease);
    rig.wait(|rig| rig.c.levels.demanded_levels() == 1);
    assert_eq!(source.business_subscribers(), 1);
    // Show again: the fresh lease must reach windows without a generation
    // reset, and the frames keep advancing past everything seen before.
    lease = source.subscribe();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        rig.tick();
        if lease
            .read_latest(|_epoch, window| window.header().frame_end > last_frame_end)
            .unwrap_or(false)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "re-shown lease received no windows"
        );
    }
    drop(lease);
    drop(analysis);
    rig.wait(|rig| rig.c.levels.demanded_levels() == 0);
    assert_eq!(source.business_subscribers(), 0);
}

#[test]
fn multiple_inputs_mix_through_bus_and_feed_every_bound_output() {
    let mut r = Rig::new();
    for kind in [NodeKind::Source, NodeKind::Sink, NodeKind::Bus] {
        r.request(AppRequest::EditGraph(GraphEdit::AddNode {
            kind,
            channels: 2,
        }));
    }
    let snapshot = r.c.graph.snapshot();
    let source = snapshot.graph.nodes()[2].id();
    let output = snapshot.graph.nodes()[3].id();
    let bus = snapshot.graph.nodes()[4].id();
    let first_source = r.node(NodeKind::Source);
    let first_output = r.node(NodeKind::Sink);
    r.request(AppRequest::EditGraph(GraphEdit::BindSource {
        node: source,
        source: InputSelection::Tone {
            frequency_hz: 880.0,
        },
    }));
    r.request(AppRequest::EditGraph(GraphEdit::BindOutput {
        node: output,
        endpoint_id: "second".into(),
    }));
    r.request(AppRequest::EditGraph(GraphEdit::AddBusInput(bus)));
    r.request(AppRequest::EditGraph(GraphEdit::AddBusInput(bus)));
    let snapshot = r.c.graph.snapshot();
    r.request(AppRequest::EditGraph(GraphEdit::Disconnect(
        snapshot.graph.edges()[0].id(),
    )));
    let ports = [
        (
            snapshot.graph.get_node(first_source).unwrap().outputs()[0].id(),
            snapshot.graph.get_node(bus).unwrap().inputs()[0].id(),
        ),
        (
            snapshot.graph.get_node(source).unwrap().outputs()[0].id(),
            snapshot.graph.get_node(bus).unwrap().inputs()[1].id(),
        ),
        (
            snapshot.graph.get_node(bus).unwrap().outputs()[0].id(),
            snapshot.graph.get_node(first_output).unwrap().inputs()[0].id(),
        ),
        (
            snapshot.graph.get_node(bus).unwrap().outputs()[0].id(),
            snapshot.graph.get_node(output).unwrap().inputs()[0].id(),
        ),
    ];
    for (source, destination) in ports {
        r.request(AppRequest::EditGraph(GraphEdit::Connect {
            source,
            destination,
        }));
    }
    r.start();
    r.wait(|r| r.sample() == 2.0);
    assert_eq!(r.state.sources.load(Ordering::SeqCst), 2);
    assert_eq!(r.state.sinks.load(Ordering::SeqCst), 2);
}

#[test]
fn profile_selection_waits_until_apply_and_replaces_the_host() {
    let mut r = Rig::new();
    r.start();
    r.request(AppRequest::SetLatencyProfile(AudioLatencyProfile::Low));
    for _ in 0..3 {
        r.tick();
    }
    assert_eq!(r.c.latency_profile, AudioLatencyProfile::Low);
    assert_eq!(
        r.c.active_latency_profile,
        Some(AudioLatencyProfile::Compatible)
    );
    assert_eq!(r.state.starts.load(Ordering::SeqCst), 1);
    r.request(AppRequest::ApplyGraph);
    r.wait(|r| r.c.active_latency_profile == Some(AudioLatencyProfile::Low));
    assert_eq!(r.state.starts.load(Ordering::SeqCst), 2);
    assert_eq!(r.state.stops.load(Ordering::SeqCst), 1);
}

#[test]
fn unsupported_start_settles_and_a_corrected_configuration_can_be_applied() {
    let mut r = Rig::new();
    r.state.unsupported.store(true, Ordering::SeqCst);
    r.request(AppRequest::Start(SessionSpec {
        source: InputSelection::Tone {
            frequency_hz: 440.0,
        },
        output_endpoint_id: "output".into(),
        gain: 0.0,
        pan: 0.0,
        max_block_frames: 256,
    }));
    r.wait(|r| r.c.graph.snapshot().last_error.is_some());
    assert_eq!(r.c.core.phase(), SessionPhase::Failed);
    assert_eq!(r.c.active_audio_settings, None);

    r.state.unsupported.store(false, Ordering::SeqCst);
    let mut settings = AudioSettings::default();
    settings.processing.block_frames = 512;
    r.request(AppRequest::SetAudioSettings(settings.clone()));
    assert_eq!(r.c.core.phase(), SessionPhase::Failed);
    r.request(AppRequest::ApplyGraph);
    r.wait(|r| r.c.core.phase() == SessionPhase::Running);
    assert_eq!(r.c.active_audio_settings, Some(settings));
    assert_eq!(r.c.core.error(), None);
}

#[test]
fn unavailable_resources_report_diagnostics_and_exit_drains_the_host() {
    let mut r = Rig::new();
    r.state.unavailable.store(true, Ordering::SeqCst);
    r.request(AppRequest::Start(SessionSpec {
        source: InputSelection::Tone {
            frequency_hz: 440.0,
        },
        output_endpoint_id: "missing".into(),
        gain: 1.0,
        pan: 0.0,
        max_block_frames: 256,
    }));
    r.wait(|r| r.c.graph.snapshot().last_error.is_some());
    assert_ne!(r.c.core.phase(), SessionPhase::Running);
    assert_eq!(r.c.graph.snapshot().active_revision, None);
    assert_eq!(r.c.active_latency_profile, None);
    r.c.core.begin_exit();
    r.driver.begin_exit(&mut r.c, &mut r.pool);
    r.wait(|r| r.driver.is_drained());
    assert_eq!(r.state.starts.load(Ordering::SeqCst), 0);
}

#[test]
fn newest_apply_supersedes_pending_candidate_without_replacing_owner() {
    let mut r = Rig::new();
    r.start();
    r.state.block_update.store(true, Ordering::SeqCst);
    r.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Bus,
        channels: 2,
    }));
    r.request(AppRequest::ApplyGraph);
    r.wait(|r| r.state.prepares.load(Ordering::SeqCst) >= 2);
    r.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Gain,
        channels: 2,
    }));
    r.request(AppRequest::ApplyGraph);
    r.tick();
    let revision = r.c.graph.snapshot().candidate_revision;
    r.state.block_update.store(false, Ordering::SeqCst);
    r.wait(|r| r.c.graph.snapshot().active_revision == Some(revision));
    assert_eq!(r.state.starts.load(Ordering::SeqCst), 1);
    assert_eq!(r.sample(), 1.0);
}

#[test]
fn initial_resource_recovery_restores_confirmed_revision_and_phase() {
    let mut r = Rig::new();
    r.state.unavailable.store(true, Ordering::SeqCst);
    r.request(AppRequest::Start(SessionSpec {
        source: InputSelection::Tone {
            frequency_hz: 440.0,
        },
        output_endpoint_id: "output".into(),
        gain: 1.0,
        pan: 0.0,
        max_block_frames: 256,
    }));
    r.wait(|r| r.c.core.phase() == SessionPhase::Failed);
    let host_id = r.driver.owner.as_ref().unwrap().observer.read().host_id;
    r.request(AppRequest::ApplyGraph);
    r.tick();
    assert_eq!(
        r.driver.owner.as_ref().unwrap().observer.read().host_id,
        host_id
    );
    let output = r.node(NodeKind::Sink);
    let project = r.driver.owner.as_ref().unwrap().observer.project();
    r.state.unavailable.store(false, Ordering::SeqCst);
    r.state
        .events
        .lock()
        .unwrap()
        .push_back(host::ResourceEvent {
            node: output,
            configuration: project.nodes[&output].clone(),
            generation: 1,
            available: true,
        });
    r.wait(|r| {
        r.c.core.phase() == SessionPhase::Running
            && r.c.graph.snapshot().active_revision == Some(r.c.graph.snapshot().candidate_revision)
    });
    assert_eq!(r.c.core.error(), None);
    assert_eq!(
        r.c.active_latency_profile,
        Some(AudioLatencyProfile::Compatible)
    );
    assert_eq!(
        r.driver.owner.as_ref().unwrap().observer.read().host_id,
        host_id
    );
}

#[test]
#[ignore = "wall-clock delivery benchmark; run explicitly on an otherwise idle host"]
fn meter_bridge_delivers_fresh_windows_within_one_120_hz_frame() {
    run_meter_delivery_benchmark(96, true);
}

#[test]
#[ignore = "wall-clock callback-batching benchmark; run explicitly on an otherwise idle host"]
fn meter_bridge_reports_large_callback_batching_at_120_hz() {
    run_meter_delivery_benchmark(960, false);
}

fn run_meter_delivery_benchmark(callback_frames: usize, require_frame_age: bool) {
    let backend = FakeBackend::default();
    let state = backend.0.clone();
    // Match wall-clock callback cadence to the 48 kHz processing clock.
    state
        .timed_meter_frames
        .store(callback_frames, Ordering::Relaxed);
    let runtime = ServiceRuntime::spawn_with_driver(ManagedDriver::new(move |_| {
        Ok(Box::new(backend.clone()))
    }))
    .unwrap();
    let handle = runtime.handle();
    handle
        .try_request(AppRequest::Start(SessionSpec {
            source: InputSelection::Tone {
                frequency_hz: 440.0,
            },
            output_endpoint_id: "output".into(),
            gain: 0.5,
            pan: 0.0,
            // The processing capacity must use a supported block size; the
            // backend still renders the requested (possibly smaller) callback.
            max_block_frames: callback_frames.max(256).next_power_of_two(),
        }))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    let source = loop {
        if let Some(snapshot) = handle.try_snapshot()
            && snapshot.phase == SessionPhase::Running
        {
            break snapshot.signal_topics.tone_output.clone();
        }
        assert!(Instant::now() < deadline, "service did not start");
        std::thread::sleep(Duration::from_millis(1));
    };
    // The registry binds the engine subscription on its first poll; the
    // lease reads the newest window directly (one copy, no relay).
    let lease = source.subscribe();
    let mut ages = Vec::new();
    let mut sequences = Vec::new();
    let mut observed_windows = 0;
    let mut latest_frame_end = None;
    let mut missing_updates = 0;
    let period = Duration::from_secs_f64(1.0 / 120.0);
    let mut next = Instant::now() + period;
    // Warm up subscriptions, then consume at a native-frame-equivalent cadence.
    for frame in 0..150 {
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        next += period;
        let received = lease
            .read_latest(|_epoch, window| {
                observed_windows += 1;
                assert_eq!(window.header().frame_end - window.header().frame_start, 200);
                (
                    window.header().frame_end,
                    frame >= 30,
                    window.meta().sequence,
                )
            })
            .map(|(frame_end, counted, sequence)| {
                latest_frame_end = Some(frame_end);
                if counted {
                    sequences.push(sequence);
                }
            })
            .is_some();
        if frame >= 30 {
            missing_updates += usize::from(!received);
            let read_at = Instant::now();
            let history = state.render_history.lock().unwrap();
            if let Some(frame_end) = latest_frame_end
                && let Some((_, published_at)) = history.iter().find(|(end, _)| *end >= frame_end)
            {
                // Include cached-window age when this tick receives nothing.
                // Selecting only fresh deliveries would hide stale UI frames.
                ages.push(read_at.saturating_duration_since(*published_at));
            }
        }
    }
    handle.request_exit();
    runtime.join().unwrap();
    eprintln!(
        "observed windows={observed_windows}, post-warmup ticks without update={missing_updates}, callback count={}, final state={:?}",
        state.render_history.lock().unwrap().len(),
        handle.try_snapshot().map(|s| (s.phase, s.error.clone()))
    );
    assert_eq!(
        ages.len(),
        120,
        "every post-warmup consumption tick must measure its newest available window"
    );
    let mut callback_gaps = state
        .render_history
        .lock()
        .unwrap()
        .iter()
        .map(|(_, time)| *time)
        .collect::<Vec<_>>()
        .windows(2)
        .map(|pair| pair[1].duration_since(pair[0]))
        .collect::<Vec<_>>();
    ages.sort_unstable();
    callback_gaps.sort_unstable();
    let p95 = ages[(ages.len() * 95).div_ceil(100) - 1];
    let callback_p95 = callback_gaps[(callback_gaps.len() * 95).div_ceil(100) - 1];
    eprintln!(
        "meter delivery: samples={}, age p95={p95:?}, callback p95={callback_p95:?}, callback max={:?}, first/last sequence={:?}/{:?}",
        ages.len(),
        callback_gaps.last(),
        sequences.first(),
        sequences.last()
    );
    assert!(
        sequences.windows(2).all(|pair| pair[1] > pair[0]),
        "new deliveries replayed an old sequence"
    );
    assert!(
        sequences.len() >= if require_frame_age { 100 } else { 30 },
        "too few fresh deliveries across 120 ticks: {}, missing updates: {missing_updates}",
        sequences.len()
    );
    if require_frame_age {
        assert!(
            p95 <= period,
            "meter delivery age {p95:?} exceeds a 120 Hz frame ({period:?})"
        );
    } else {
        assert!(
            missing_updates > 0,
            "large callbacks must expose batching rather than invented measurements"
        );
        assert!(
            p95 < Duration::from_millis(250),
            "callback-batched windows became stale"
        );
    }
}

#[test]
fn service_exit_joins_managed_host_and_preserves_retained_observer_diagnostics() {
    let backend = FakeBackend::default();
    let state = backend.0.clone();
    let runtime = ServiceRuntime::spawn_with_driver(ManagedDriver::new(move |_| {
        Ok(Box::new(backend.clone()))
    }))
    .unwrap();
    let handle = runtime.handle();
    handle
        .try_request(AppRequest::Start(SessionSpec {
            source: InputSelection::Tone {
                frequency_hz: 440.0,
            },
            output_endpoint_id: "output".into(),
            gain: 0.0,
            pan: 0.0,
            max_block_frames: 256,
        }))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while handle
        .try_snapshot()
        .is_none_or(|s| s.phase != SessionPhase::Running)
    {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    handle.request_exit();
    while handle
        .try_snapshot()
        .is_none_or(|s| s.phase != SessionPhase::Exited)
    {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    runtime.join().unwrap();
    assert_eq!(state.stops.load(Ordering::SeqCst), 1);
    assert!(
        state
            .drops
            .lock()
            .unwrap()
            .iter()
            .all(|name| name != "app-service")
    );
}

#[test]
fn parameter_only_apply_waits_for_its_own_ack_when_older_requests_fill_the_ledger() {
    let mut r = Rig::new();
    for _ in 0..64 {
        r.request(AppRequest::EditGraph(GraphEdit::AddNode {
            kind: NodeKind::Gain,
            channels: 2,
        }));
    }
    r.start();
    let old = r.c.graph.snapshot().active_revision;
    r.state.pause_audio.store(true, Ordering::SeqCst);
    let nodes: Vec<_> =
        r.c.graph
            .snapshot()
            .graph
            .nodes()
            .iter()
            .filter(|n| n.kind() == NodeKind::Gain)
            .take(64)
            .map(|n| n.id())
            .collect();
    for node in nodes {
        r.request(AppRequest::EditGraph(GraphEdit::SetGain {
            node,
            gain: 0.5,
        }));
    }
    r.wait(|r| r.driver.parameters.len() == 64);
    r.request(AppRequest::ApplyGraph);
    let revision = r.c.graph.snapshot().candidate_revision;
    r.wait(|r| r.driver.confirm_parameters.is_some());
    for _ in 0..5 {
        r.tick();
    }
    assert_eq!(r.c.graph.snapshot().active_revision, old);
    assert_eq!(r.c.graph.snapshot().pending_revision, Some(revision));
    r.state.pause_audio.store(false, Ordering::SeqCst);
    r.wait(|r| r.c.graph.snapshot().active_revision == Some(revision));
    // NextBlock commands may be consumed late under coordinator contention.
    // Both replies prove application; this test checks ACK ownership, not a deadline.
    assert!(matches!(
        r.c.control.last_result.unwrap().code,
        moiren_core::protocol::ReplyCode::Applied | moiren_core::protocol::ReplyCode::AppliedLate
    ));
}

#[test]
fn unchanged_apply_stays_pending_until_its_own_realtime_ack() {
    let mut rig = Rig::new();
    rig.start();
    let revision = rig.c.graph.snapshot().candidate_revision;
    rig.state.pause_audio.store(true, Ordering::SeqCst);
    // Let any already-entered callback finish before submitting new requests.
    for _ in 0..3 {
        rig.tick();
    }
    rig.request(AppRequest::ApplyGraph);
    rig.tick();
    assert_eq!(rig.c.graph.snapshot().active_revision, Some(revision));
    assert_eq!(rig.c.graph.snapshot().pending_revision, Some(revision));
    rig.wait(|rig| rig.driver.confirm_parameters.is_some());
    for _ in 0..5 {
        rig.tick();
        assert_eq!(rig.c.graph.snapshot().pending_revision, Some(revision));
    }
    rig.state.pause_audio.store(false, Ordering::SeqCst);
    rig.wait(|rig| rig.c.graph.snapshot().pending_revision.is_none());
    assert_eq!(rig.c.graph.snapshot().active_revision, Some(revision));
    assert!(rig.driver.confirm_parameters.is_none());
}

#[test]
fn later_live_edit_supersedes_parameter_confirmation_without_replaying_old_value() {
    let mut r = Rig::new();
    r.start();
    let sink = r.node(NodeKind::Sink);
    let old = r.c.graph.snapshot().active_revision;
    r.state.pause_audio.store(true, Ordering::SeqCst);
    r.request(AppRequest::EditGraph(GraphEdit::SetMixer {
        node: sink,
        state: crate::service::MixerState {
            gain: 0.25,
            ..Default::default()
        },
    }));
    r.request(AppRequest::ApplyGraph);
    r.wait(|r| r.driver.confirm_parameters.is_some());
    r.request(AppRequest::EditGraph(GraphEdit::SetMixer {
        node: sink,
        state: crate::service::MixerState {
            gain: 0.75,
            ..Default::default()
        },
    }));
    assert_eq!(r.driver.confirm_parameters, None);
    r.state.pause_audio.store(false, Ordering::SeqCst);
    r.wait(|r| {
        (r.sample() - 0.75).abs() < 1e-6
            && r.c.control.accepted_pending == 0
            && r.c.control.pending_node_parameters == 0
    });
    assert_eq!(r.c.graph.snapshot().active_revision, old);
    r.request(AppRequest::ApplyGraph);
    let revision = r.c.graph.snapshot().candidate_revision;
    r.wait(|r| r.c.graph.snapshot().active_revision == Some(revision));
    assert_eq!(r.sample(), 0.75);
}

#[test]
fn backend_factory_panic_is_a_failed_snapshot_and_service_can_exit() {
    let mut driver = ManagedDriver::new(|_| panic!("injected backend factory panic"));
    let mut c = ServiceContext::default();
    let mut pool = JobPool::new().unwrap();
    driver.request(
        &mut c,
        &mut pool,
        AppRequest::Start(SessionSpec {
            source: InputSelection::Tone {
                frequency_hz: 440.0,
            },
            output_endpoint_id: "output".into(),
            gain: 0.0,
            pan: 0.0,
            max_block_frames: 256,
        }),
    );
    driver.poll(&mut c, &mut pool, RoundBudget::default());
    assert_eq!(c.core.phase(), SessionPhase::Failed);
    assert!(c.core.error().unwrap().contains("factory panicked"));
    assert!(driver.is_drained());
}

#[test]
fn replacement_document_fences_a_late_previous_project_preparation() {
    let mut r = Rig::new();
    r.start();
    r.state.block_update.store(true, Ordering::SeqCst);
    r.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Bus,
        channels: 2,
    }));
    r.request(AppRequest::ApplyGraph);
    r.wait(|r| r.state.prepares.load(Ordering::SeqCst) >= 2);
    let snapshot = r.c.graph.snapshot();
    r.request(AppRequest::ReplaceGraph {
        graph: snapshot.graph,
        nodes: snapshot.nodes,
    });
    let sink = r.node(NodeKind::Sink);
    r.request(AppRequest::EditGraph(GraphEdit::SetMixer {
        node: sink,
        state: crate::service::MixerState {
            gain: 0.75,
            ..Default::default()
        },
    }));
    r.state.block_update.store(false, Ordering::SeqCst);
    for _ in 0..20 {
        r.tick();
    }
    assert_eq!(r.sample(), 1.0);
    assert_ne!(
        r.c.graph.snapshot().active_revision,
        Some(r.c.graph.snapshot().candidate_revision)
    );
    r.request(AppRequest::ApplyGraph);
    r.wait(|r| r.c.core.phase() == SessionPhase::Running && (r.sample() - 0.75).abs() < 1e-6);
    assert_eq!(r.state.starts.load(Ordering::SeqCst), 2);
}

#[test]
fn undo_restored_candidates_rebuild_after_the_debounce() {
    let mut rig = Rig::new();
    rig.start();
    rig.wait(|rig| {
        rig.c.graph.snapshot().active_revision == Some(rig.c.graph.snapshot().candidate_revision)
    });
    let nodes_before = rig.c.graph.snapshot().nodes.len();
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Bus,
        channels: 2,
    }));
    rig.wait(|rig| {
        rig.c.graph.snapshot().active_revision == Some(rig.c.graph.snapshot().candidate_revision)
    });
    let starts = rig.state.starts.load(Ordering::SeqCst);
    let prepares = rig.state.prepares.load(Ordering::SeqCst);
    rig.request(AppRequest::UndoGraph);
    // The restored candidate activates through the same trailing debounce
    // as structural edits — no new start, no explicit apply request.
    rig.wait(|rig| {
        rig.c.graph.snapshot().active_revision == Some(rig.c.graph.snapshot().candidate_revision)
    });
    assert_eq!(rig.c.graph.snapshot().nodes.len(), nodes_before);
    assert_eq!(rig.state.starts.load(Ordering::SeqCst), starts);
    assert!(rig.state.prepares.load(Ordering::SeqCst) > prepares);
    assert!(
        rig.c.graph.snapshot().can_redo,
        "the undone step awaits redo"
    );
    rig.request(AppRequest::RedoGraph);
    rig.wait(|rig| {
        rig.c.graph.snapshot().active_revision == Some(rig.c.graph.snapshot().candidate_revision)
            && rig.c.graph.snapshot().nodes.len() == nodes_before + 1
    });
}

#[test]
fn auto_apply_reopens_a_failed_session_once_the_fault_is_repaired() {
    let mut rig = Rig::new();
    let sink = rig.node(NodeKind::Sink);
    rig.request(AppRequest::EditGraph(GraphEdit::BindSource {
        node: rig.node(NodeKind::Source),
        source: InputSelection::Tone {
            frequency_hz: 440.0,
        },
    }));
    rig.request(AppRequest::EditGraph(GraphEdit::BindOutput {
        node: sink,
        endpoint_id: "output".into(),
    }));
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Sink,
        channels: 2,
    }));
    let duplicate_sink = rig
        .c
        .graph
        .snapshot_ref()
        .graph
        .nodes()
        .iter()
        .rfind(|node| node.kind() == NodeKind::Sink)
        .unwrap()
        .id();
    rig.request(AppRequest::EditGraph(GraphEdit::BindOutput {
        node: duplicate_sink,
        endpoint_id: "output".into(),
    }));
    // No owner and a duplicate physical output binding: the automatic apply
    // fails on the offending node instead of opening a host.
    let deadline = Instant::now() + Duration::from_millis(400);
    while Instant::now() < deadline {
        rig.tick();
    }
    rig.wait(|r| r.c.core.phase() == SessionPhase::Failed);
    assert!(rig.driver.owner.is_none());
    // Repairing the duplicate binding is itself a structural edit: the
    // always-on auto-apply re-opens the session without an explicit request.
    rig.request(AppRequest::EditGraph(GraphEdit::BindOutput {
        node: duplicate_sink,
        endpoint_id: "output-2".into(),
    }));
    rig.wait(|r| r.c.core.phase() == SessionPhase::Running);
    assert!(rig.driver.owner.is_some());
}

#[test]
fn undo_on_a_running_session_restores_the_candidate_and_reapplies_it() {
    let mut rig = Rig::new();
    rig.start();
    rig.wait(|rig| {
        rig.c.graph.snapshot().active_revision == Some(rig.c.graph.snapshot().candidate_revision)
    });
    let nodes_before = rig.c.graph.snapshot().nodes.len();
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Bus,
        channels: 2,
    }));
    rig.wait(|rig| {
        rig.c.graph.snapshot().active_revision == Some(rig.c.graph.snapshot().candidate_revision)
    });
    rig.request(AppRequest::UndoGraph);
    // Drain the debounce window: the candidate restores and auto-applies,
    // keeping the always-on session on the restored graph.
    let deadline = Instant::now() + Duration::from_millis(400);
    while Instant::now() < deadline {
        rig.tick();
    }
    rig.wait(|rig| {
        rig.c.graph.snapshot().nodes.len() == nodes_before
            && rig.c.graph.snapshot().active_revision
                == Some(rig.c.graph.snapshot().candidate_revision)
    });
    assert_eq!(rig.c.core.phase(), SessionPhase::Running);
}

/// Catalog fake driving `with_catalog`: rows or a sticky failure, never a session.
struct FakeCatalog {
    failure: AtomicBool,
    empty: AtomicBool,
    changed: AtomicBool,
    periodic: Option<Duration>,
    calls: AtomicUsize,
}

impl FakeCatalog {
    fn filled() -> Self {
        Self {
            failure: AtomicBool::new(false),
            empty: AtomicBool::new(false),
            changed: AtomicBool::new(false),
            periodic: None,
            calls: AtomicUsize::new(0),
        }
    }

    fn notify(&self) {
        self.changed.store(true, Ordering::Release);
    }
}

impl crate::service::CatalogBackend for FakeCatalog {
    fn take_change(&self) -> bool {
        self.changed.swap(false, Ordering::AcqRel)
    }

    fn refresh_interval(&self) -> Option<Duration> {
        self.periodic
    }

    fn catalog(&self) -> Result<crate::service::DeviceCatalog, crate::service::BackendError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.failure.load(Ordering::SeqCst) {
            return Err(crate::service::BackendError::new(
                "catalog",
                "fake enumeration failure",
            ));
        }
        Ok(if self.empty.load(Ordering::SeqCst) {
            crate::service::DeviceCatalog::default()
        } else {
            crate::service::DeviceCatalog {
                inputs: vec![crate::service::DeviceRow {
                    endpoint_id: "input".into(),
                    name: "input".into(),
                }],
                outputs: vec![crate::service::DeviceRow {
                    endpoint_id: "output".into(),
                    name: "output".into(),
                }],
                default_input_endpoint_id: Some("input".into()),
                default_output_endpoint_id: Some("output".into()),
                ..Default::default()
            }
        })
    }
}

fn catalog_rig(catalog: Arc<FakeCatalog>, automatic_startup: bool) -> Rig {
    let backend = FakeBackend::default();
    let state = backend.0.clone();
    let driver = ManagedDriver::new(move |_| Ok(Box::new(backend.clone()))).with_catalog(catalog);
    let driver = if automatic_startup {
        driver.with_automatic_startup()
    } else {
        driver
    };
    Rig {
        driver,
        c: ServiceContext::default(),
        pool: JobPool::new().unwrap(),
        state,
    }
}

#[test]
fn automatic_startup_uses_catalog_defaults_once_and_catalog_refreshes_do_not_restart() {
    let catalog = Arc::new(FakeCatalog::filled());
    let mut rig = catalog_rig(catalog.clone(), true);
    rig.tick();
    rig.wait(|r| r.c.core.phase() == SessionPhase::Running);
    let desired = rig.c.core.desired().expect("default session").clone();
    assert_eq!(desired.gain, 0.0);
    assert_eq!(
        desired.source,
        crate::service::InputSelection::Physical {
            endpoint_id: "input".into()
        }
    );
    assert_eq!(rig.state.starts.load(Ordering::SeqCst), 1);
    let generation = rig.c.core.generation();
    catalog.empty.store(true, Ordering::SeqCst);
    catalog.notify();
    rig.wait(|r| r.c.catalog_error.is_none() && r.c.catalog.outputs.is_empty());
    assert_eq!(rig.c.core.generation(), generation);
    assert!(rig.c.core.desired().is_some());
    assert_eq!(rig.state.starts.load(Ordering::SeqCst), 1);
}

#[test]
fn automatic_startup_starts_graph_when_no_default_output_is_available() {
    let catalog = Arc::new(FakeCatalog::filled());
    catalog.empty.store(true, Ordering::SeqCst);
    let mut rig = catalog_rig(catalog, true);
    let sink = rig.node(NodeKind::Sink);
    rig.tick();
    rig.wait(|r| r.c.core.phase() == SessionPhase::Running && settled(r));
    let snapshot = rig.c.graph.snapshot();
    assert!(snapshot.last_error.is_none());
    assert!(rig.c.core.desired().is_none());
    assert!(snapshot.faults.iter().any(|fault| {
        fault.subject == GraphSubject::Node(sink) && fault.cause == fault_causes::SINK_UNBOUND
    }));

    rig.request(AppRequest::EditGraph(GraphEdit::BindOutput {
        node: sink,
        endpoint_id: "output".into(),
    }));
    rig.wait(|r| r.c.core.phase() == SessionPhase::Running && settled(r));
    assert!(rig.c.graph.snapshot_ref().faults.is_empty());
}

#[test]
fn automatic_resume_starts_restored_project_with_unbound_output() {
    let document = restored_document(|graph| {
        let source = graph
            .snapshot()
            .node_of_kind(NodeKind::Source)
            .unwrap()
            .0
            .id();
        let sink = graph
            .snapshot()
            .node_of_kind(NodeKind::Sink)
            .unwrap()
            .0
            .id();
        graph.edit(GraphEdit::ClearBinding(source)).unwrap();
        graph.edit(GraphEdit::ClearBinding(sink)).unwrap();
    });
    let mut rig = resume_rig(Arc::new(FakeCatalog::filled()), document);
    let source = rig.node(NodeKind::Source);
    let sink = rig.node(NodeKind::Sink);
    rig.tick();
    rig.wait(|r| r.c.core.phase() == SessionPhase::Running && settled(r));
    let snapshot = rig.c.graph.snapshot();
    assert!(snapshot.last_error.is_none());
    assert!(snapshot.faults.iter().any(|fault| {
        fault.subject == GraphSubject::Node(source) && fault.cause == fault_causes::SOURCE_UNBOUND
    }));
    assert!(snapshot.faults.iter().any(|fault| {
        fault.subject == GraphSubject::Node(sink) && fault.cause == fault_causes::SINK_UNBOUND
    }));

    rig.request(AppRequest::EditGraph(GraphEdit::BindOutput {
        node: sink,
        endpoint_id: "output".into(),
    }));
    rig.wait(|r| {
        let snapshot = r.c.graph.snapshot_ref();
        r.c.core.phase() == SessionPhase::Running
            && settled(r)
            && !snapshot.faults.iter().any(|fault| {
                fault.subject == GraphSubject::Node(sink)
                    && fault.cause == fault_causes::SINK_UNBOUND
            })
            && snapshot.faults.iter().any(|fault| {
                fault.subject == GraphSubject::Node(source)
                    && fault.cause == fault_causes::SOURCE_UNBOUND
            })
    });
}

#[test]
fn startup_with_unbound_and_bound_outputs_runs_with_bound_sink_as_clock_master() {
    let document = restored_document(|graph| {
        let primary_sink = graph
            .snapshot()
            .node_of_kind(NodeKind::Sink)
            .unwrap()
            .0
            .id();
        graph.edit(GraphEdit::ClearBinding(primary_sink)).unwrap();
        graph
            .edit(GraphEdit::AddNode {
                kind: NodeKind::Sink,
                channels: 2,
            })
            .unwrap();
        let secondary_sink = graph
            .snapshot()
            .graph
            .nodes()
            .iter()
            .rfind(|node| node.kind() == NodeKind::Sink)
            .unwrap()
            .id();
        graph
            .edit(GraphEdit::BindOutput {
                node: secondary_sink,
                endpoint_id: "output".into(),
            })
            .unwrap();
    });
    let mut rig = resume_rig(Arc::new(FakeCatalog::filled()), document);
    let primary_sink = rig.node(NodeKind::Sink);
    let secondary_sink = rig
        .c
        .graph
        .snapshot_ref()
        .graph
        .nodes()
        .iter()
        .rfind(|node| node.kind() == NodeKind::Sink)
        .unwrap()
        .id();
    rig.tick();
    rig.wait(|r| r.c.core.phase() == SessionPhase::Running && settled(r));
    let snapshot = rig.c.graph.snapshot();
    assert!(snapshot.last_error.is_none());
    assert_eq!(
        clock_master(&snapshot.graph, &snapshot.nodes, &snapshot.exports),
        Some(secondary_sink)
    );
    assert_eq!(snapshot.faults.len(), 1);
    assert_eq!(snapshot.faults[0].subject, GraphSubject::Node(primary_sink));
    assert_eq!(snapshot.faults[0].cause, fault_causes::SINK_UNBOUND);
}

#[test]
fn desktop_startup_scans_once_while_audio_catalog_and_control_keep_running() {
    use crate::test_harness::{finish_service, wait_for, wait_until};

    let catalog = Arc::new(FakeCatalog::filled());
    let backend = FakeBackend::default();
    let state = backend.0.clone();
    let mut driver =
        ManagedDriver::new(move |_| Ok(Box::new(backend.clone()))).with_catalog(catalog.clone());
    let mut c = ServiceContext::default();
    let config = PluginScanConfig {
        use_default_folders: false,
        ..Default::default()
    };
    c.set_plugin_scan_config(config.clone());
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release = Mutex::new(release_rx);
    let timeout = Duration::from_secs(20);
    let progress = PluginScanProgress {
        total_files: 1,
        ..Default::default()
    };
    let expected_progress = progress.clone();
    driver.plugin_scan.scan = Some(Arc::new(move |request, cancelled, publish| {
        assert!(matches!(request.mode, plugins::PluginScanMode::Incremental));
        assert_eq!(request.config, config);
        publish(progress.clone());
        entered_tx
            .send(thread::current().name().unwrap().to_owned())
            .unwrap();
        release.lock().unwrap().recv_timeout(timeout).unwrap();
        assert!(!cancelled.load(Ordering::Acquire));
        publish(PluginScanProgress {
            settled_files: 1,
            ..progress.clone()
        });
        Ok(Some(plugins::PluginScanOutcome {
            library: (*request.previous).clone(),
            cache: Arc::default(),
        }))
    }));

    let runtime = spawn_desktop_runtime(driver, c, None).unwrap();
    let handle = runtime.handle();
    assert_eq!(entered_rx.recv_timeout(timeout).unwrap(), "app-plugin-scan");
    let running = wait_for(timeout, || {
        handle.try_snapshot().filter(|snapshot| {
            snapshot.phase == SessionPhase::Running
                && snapshot.plugin_scan.phase == PluginScanPhase::Scanning
                && snapshot.plugin_scan.progress.as_ref() == Some(&expected_progress)
        })
    });
    let scan = running.plugin_scan.id.expect("startup scan id");
    let generation = running.generation;
    assert_eq!(running.desired.as_ref().unwrap().gain, 0.0);

    // Re-enumeration must be able to use the prepare lane while the scan worker
    // is held. Prove that control changes rendered audio in the same window.
    catalog.notify();
    let receipt = handle
        .try_request_tracked(AppRequest::SetGainPan {
            gain: 0.5,
            pan: 0.0,
        })
        .unwrap();
    wait_until(timeout, || {
        catalog.calls.load(Ordering::Acquire) >= 2
            && f64::from_bits(state.last_sample.load(Ordering::Acquire)) > 0.1
            && handle.try_snapshot().is_some_and(|snapshot| {
                snapshot.consumed_request_id == receipt
                    && snapshot.plugin_scan.id == Some(scan)
                    && snapshot.plugin_scan.phase == PluginScanPhase::Scanning
                    && snapshot.phase == SessionPhase::Running
                    && snapshot.generation == generation
            })
    });

    release_tx.send(()).unwrap();
    let done = wait_for(timeout, || {
        handle.try_snapshot().filter(|snapshot| {
            matches!(
                snapshot.plugin_scan.result,
                Some(PluginScanSummary::Completed { .. })
            )
        })
    });
    assert_eq!(done.plugin_scan.id, Some(scan));
    assert_eq!(done.plugin_scan.progress.as_ref().unwrap().settled_files, 1);
    finish_service(runtime);
    assert!(entered_rx.try_recv().is_err());
}

#[test]
fn catalog_reconciles_without_an_endpoint_notification() {
    let catalog = Arc::new(FakeCatalog {
        periodic: Some(Duration::from_millis(20)),
        ..FakeCatalog::filled()
    });
    let mut rig = catalog_rig(catalog.clone(), false);
    rig.wait(|r| r.c.catalog.outputs.len() == 1);
    catalog.empty.store(true, Ordering::SeqCst);
    rig.wait(|r| r.c.catalog.outputs.is_empty());
}

/// A service whose context already holds a restored project, the way
/// `start_service` seeds it before the driver polls.
fn resume_rig(catalog: Arc<FakeCatalog>, document: moiren_project::ProjectDocument) -> Rig {
    let backend = FakeBackend::default();
    let state = backend.0.clone();
    let driver = ManagedDriver::new(move |_| Ok(Box::new(backend.clone())))
        .with_catalog(catalog)
        .with_automatic_resume();
    let mut c = ServiceContext::default();
    c.load_project(document).expect("restored project loads");
    Rig {
        driver,
        c,
        pool: JobPool::new().unwrap(),
        state,
    }
}

/// The default chain bound to the fake catalog's devices at a non-default
/// gain, plus whatever `extend` adds, saved as a project document.
fn restored_document(
    extend: impl FnOnce(&mut crate::service::ServiceGraph),
) -> moiren_project::ProjectDocument {
    let mut graph = crate::service::ServiceGraph::default();
    let snapshot = graph.snapshot();
    let source = snapshot.node_of_kind(NodeKind::Source).unwrap().0.id();
    let sink = snapshot.node_of_kind(NodeKind::Sink).unwrap().0.id();
    graph
        .edit(GraphEdit::BindSource {
            node: source,
            source: InputSelection::Physical {
                endpoint_id: "input".into(),
            },
        })
        .unwrap();
    graph
        .edit(GraphEdit::BindOutput {
            node: sink,
            endpoint_id: "output".into(),
        })
        .unwrap();
    graph
        .edit(GraphEdit::SetMixer {
            node: sink,
            state: crate::service::MixerState {
                gain: 0.7,
                ..Default::default()
            },
        })
        .unwrap();
    extend(&mut graph);
    let snapshot = graph.snapshot();
    moiren_project::ProjectDocument::from_parts(
        "Restored",
        &snapshot.exports,
        &snapshot.graph,
        &snapshot.nodes,
    )
    .unwrap()
}

/// Design 23 §4.3: documents that predate the `processing` field carry the
/// block size on the session, because the deleted UI ledger used to ferry it
/// into a Start request. `load_project` migrates it so start-by-graph opens
/// with the size the project was saved with; explicit processing stays
/// authoritative when both forms are present.
#[test]
fn loading_a_legacy_document_migrates_the_session_block_size() {
    let legacy_session = SessionSpec {
        source: InputSelection::Tone {
            frequency_hz: 440.0,
        },
        output_endpoint_id: "output".into(),
        gain: 1.0,
        pan: 0.0,
        max_block_frames: 512,
    };
    let mut document = restored_document(|_| {});
    document.processing = None;
    document.session = Some((&legacy_session).into());
    let mut context = ServiceContext::default();
    context
        .load_project(document)
        .expect("legacy document loads");
    assert_eq!(context.audio_settings.processing.block_frames, 512);

    let mut document = restored_document(|_| {});
    document.session = Some((&legacy_session).into());
    document.processing = Some(moiren_engine::audio_config::ProcessingSettings {
        block_frames: 128,
        ..Default::default()
    });
    let mut context = ServiceContext::default();
    context
        .load_project(document)
        .expect("mixed document loads");
    assert_eq!(
        context.audio_settings.processing.block_frames, 128,
        "explicit processing wins over the session block size"
    );
}

fn add_physical_source(graph: &mut crate::service::ServiceGraph, label: &str, endpoint_id: &str) {
    graph
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Source,
            channels: 2,
        })
        .unwrap();
    let node = graph
        .snapshot()
        .graph
        .nodes()
        .iter()
        .rfind(|node| node.kind() == NodeKind::Source)
        .unwrap()
        .id();
    graph
        .edit(GraphEdit::SetLabel {
            node,
            label: label.into(),
        })
        .unwrap();
    graph
        .edit(GraphEdit::BindSource {
            node,
            source: InputSelection::Physical {
                endpoint_id: endpoint_id.into(),
            },
        })
        .unwrap();
}

fn settled(rig: &Rig) -> bool {
    let graph = rig.c.graph.snapshot();
    graph.pending_revision.is_none() && graph.active_revision == Some(graph.candidate_revision)
}

#[test]
fn restored_project_resumes_with_its_own_bindings_once_the_catalog_arrives() {
    let mut rig = resume_rig(Arc::new(FakeCatalog::filled()), restored_document(|_| {}));
    let before = rig.c.graph.snapshot();
    rig.tick();
    rig.wait(|r| r.c.core.phase() == SessionPhase::Running && settled(r));
    let snapshot = rig.c.graph.snapshot();
    assert_eq!(
        snapshot.candidate_revision, before.candidate_revision,
        "every device is present: resume edits nothing"
    );
    assert_eq!(snapshot.graph.nodes().len(), before.graph.nodes().len());
    // Automatic startup would have rebound the catalog defaults and muted
    // the chain; resume keeps the restored bindings and gain.
    assert_eq!(
        snapshot.node_of_kind(NodeKind::Source).unwrap().1.source,
        Some(InputSelection::Physical {
            endpoint_id: "input".into()
        })
    );
    assert_eq!(
        snapshot.node_of_kind(NodeKind::Sink).unwrap().1.mixer.gain,
        0.7
    );
    assert!(snapshot.faults.is_empty());
    assert_eq!(rig.state.starts.load(Ordering::SeqCst), 1);
}

#[test]
fn resume_keeps_offline_secondary_sources_in_the_graph() {
    let document = restored_document(|graph| {
        add_physical_source(graph, "Unplugged mic", "missing-input");
    });
    let mut rig = resume_rig(Arc::new(FakeCatalog::filled()), document);
    let before = rig.c.graph.snapshot();
    rig.tick();
    rig.wait(|r| r.c.core.phase() == SessionPhase::Running && settled(r));
    let snapshot = rig.c.graph.snapshot();
    // The absent device stays bound to its node: the backend runs it as a
    // silent null stream instead of the session dropping topology, so the
    // saved document keeps the node across sessions.
    assert_eq!(
        snapshot.candidate_revision, before.candidate_revision,
        "resume edits nothing"
    );
    assert_eq!(snapshot.graph.nodes().len(), before.graph.nodes().len());
    assert_eq!(
        snapshot
            .graph
            .nodes()
            .iter()
            .filter(|node| node.kind() == NodeKind::Source)
            .count(),
        2
    );
    assert_eq!(rig.state.starts.load(Ordering::SeqCst), 1);
}

#[test]
fn resume_keeps_the_last_offline_source_and_starts_anyway() {
    let document = restored_document(|graph| {
        let source = graph
            .snapshot()
            .node_of_kind(NodeKind::Source)
            .unwrap()
            .0
            .id();
        graph
            .edit(GraphEdit::BindSource {
                node: source,
                source: InputSelection::Physical {
                    endpoint_id: "missing-input".into(),
                },
            })
            .unwrap();
    });
    let mut rig = resume_rig(Arc::new(FakeCatalog::filled()), document);
    let before = rig.c.graph.snapshot();
    rig.tick();
    // The apply still goes out: a real backend prepares the absent input
    // as a silent null stream and the session runs degraded until the
    // device returns.
    rig.wait(|r| r.state.starts.load(Ordering::SeqCst) == 1);
    let snapshot = rig.c.graph.snapshot();
    assert_eq!(snapshot.candidate_revision, before.candidate_revision);
    assert_eq!(snapshot.graph.nodes().len(), before.graph.nodes().len());
    assert_eq!(
        snapshot.node_of_kind(NodeKind::Source).unwrap().1.source,
        Some(InputSelection::Physical {
            endpoint_id: "missing-input".into()
        })
    );
}

#[test]
fn explicit_apply_before_the_catalog_cancels_automatic_resume() {
    let mut rig = resume_rig(Arc::new(FakeCatalog::filled()), restored_document(|_| {}));
    rig.request(AppRequest::ApplyGraph);
    rig.tick();
    rig.wait(|r| {
        r.c.catalog.outputs.len() == 1
            && !r.driver.catalog.is_running()
            && r.c.core.phase() == SessionPhase::Running
    });
    assert!(!rig.driver.automatic_resume);
    assert_eq!(rig.state.starts.load(Ordering::SeqCst), 1);
}

#[test]
fn catalog_failure_is_visible_and_refresh_preserves_running_session_and_last_rows() {
    let catalog = Arc::new(FakeCatalog::filled());
    catalog.failure.store(true, Ordering::SeqCst);
    let mut rig = catalog_rig(catalog.clone(), false);
    rig.tick();
    rig.wait(|r| {
        r.c.catalog_error
            .as_deref()
            .is_some_and(|error| error.contains("fake enumeration failure"))
    });
    assert_eq!(rig.c.core.phase(), SessionPhase::Idle);
    assert!(rig.c.catalog.outputs.is_empty());
    assert_eq!(rig.c.core.error(), None);
    catalog.failure.store(false, Ordering::SeqCst);
    catalog.notify();
    rig.wait(|r| r.c.catalog_error.is_none() && !r.c.catalog.outputs.is_empty());
    let rows = rig.c.catalog.clone();
    rig.request(AppRequest::Start(crate::service::SessionSpec {
        source: crate::service::InputSelection::Tone {
            frequency_hz: 440.0,
        },
        output_endpoint_id: "output".into(),
        gain: 1.0,
        pan: 0.0,
        max_block_frames: 256,
    }));
    rig.wait(|r| r.c.core.phase() == SessionPhase::Running);
    catalog.failure.store(true, Ordering::SeqCst);
    catalog.notify();
    rig.wait(|r| r.c.catalog_error.is_some());
    assert!(Arc::ptr_eq(&rows, &rig.c.catalog));
    assert_eq!(rig.c.core.phase(), SessionPhase::Running);
    assert_eq!(rig.c.core.error(), None);
    catalog.failure.store(false, Ordering::SeqCst);
    catalog.notify();
    rig.wait(|r| r.c.catalog_error.is_none());
    assert_eq!(rig.c.core.phase(), SessionPhase::Running);
    assert_eq!(rig.state.starts.load(Ordering::SeqCst), 1);
}

#[test]
fn zero_signal_demand_still_applies_controls_and_retires_across_owner_swaps() {
    let mut r = Rig::new();
    let source = r.c.signals.topics.tone_output.clone();
    r.start();
    r.request(AppRequest::SetGainPan {
        gain: 0.008,
        pan: 0.5,
    });
    r.wait(|r| r.c.control.accepted_pending == 0 && r.c.control.last_result.is_some());
    assert_eq!(source.business_subscribers(), 0);
    assert_eq!(r.c.levels.demanded_levels(), 0);
    // A transport-level change swaps the owner: the level registry retires
    // with the old owner and rebinds cleanly on the replacement.
    let generation = r.c.core.generation();
    let mut settings = AudioSettings::default();
    settings.processing.block_frames = 512;
    r.request(AppRequest::SetAudioSettings(settings));
    r.request(AppRequest::ApplyGraph);
    r.wait(|r| r.c.core.phase() == SessionPhase::Running && r.c.core.generation() != generation);
    assert_eq!(r.c.levels.demanded_levels(), 0);
    assert_eq!(r.state.stops.load(Ordering::SeqCst), 1);
    assert_eq!(source.business_subscribers(), 0);
}

#[cfg(windows)]
#[test]
fn recording_preview_probes_the_configured_target_before_audio_starts() {
    use crate::service::RecordingFormat;

    let mut rig = Rig::new();
    let directory = std::env::temp_dir();
    rig.request(AppRequest::SetRecordingPreviewDirectory(directory.clone()));
    rig.wait(|r| r.c.recordings.preview.is_some());
    assert!(rig.c.recordings.snapshots().is_empty());
    let preview = rig.c.recordings.preview.as_ref().unwrap();
    assert!(
        preview
            .estimate(
                &directory,
                RecordingFormat::Wav,
                Default::default(),
                48_000,
                2
            )
            .is_some()
    );
    assert_eq!(
        preview.estimate(
            &directory,
            RecordingFormat::Mp3,
            Default::default(),
            96_000,
            2
        ),
        None
    );
    let unavailable = directory.join("invalid\0preview");
    assert_eq!(
        preview.estimate(
            &unavailable,
            RecordingFormat::Wav,
            Default::default(),
            48_000,
            2
        ),
        None
    );
    rig.request(AppRequest::SetRecordingPreviewDirectory(unavailable));
    assert!(rig.c.recordings.preview.is_none());
}

#[test]
fn recording_requests_run_pause_and_finalize_through_the_service_domain() {
    let mut rig = Rig::new();
    rig.start();
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Recorder,
        channels: 2,
    }));
    rig.wait(|r| {
        let graph = r.c.graph.snapshot_ref();
        graph.preparing_nodes.is_empty() && graph.active_revision.is_some()
    });
    let recorder = rig.node(NodeKind::Recorder);
    let directory = std::env::temp_dir();

    rig.request(AppRequest::StartRecording {
        node: recorder,
        directory: directory.clone(),
        format: crate::service::RecordingFormat::Wav,
        mp3: Default::default(),
        flac: Default::default(),
    });
    rig.wait(|r| r.c.recordings.phase(recorder) == Some(RecordingPhase::Recording));
    #[cfg(windows)]
    rig.wait(|r| {
        r.c.recordings
            .snapshots()
            .iter()
            .any(|entry| entry.node == recorder && entry.remaining_secs.is_some())
    });
    // A second start while live is ignored; the first file keeps running.
    rig.request(AppRequest::StartRecording {
        node: recorder,
        directory,
        format: crate::service::RecordingFormat::Wav,
        mp3: Default::default(),
        flac: Default::default(),
    });
    rig.tick();
    assert_eq!(
        rig.c.recordings.phase(recorder),
        Some(RecordingPhase::Recording)
    );

    rig.request(AppRequest::PauseRecording { node: recorder });
    rig.wait(|r| r.c.recordings.phase(recorder) == Some(RecordingPhase::Paused));
    rig.request(AppRequest::ResumeRecording { node: recorder });
    rig.wait(|r| r.c.recordings.phase(recorder) == Some(RecordingPhase::Recording));
    rig.request(AppRequest::StopRecording { node: recorder });
    rig.wait(|r| r.c.recordings.phase(recorder) == Some(RecordingPhase::Finished));

    let snapshot = rig
        .c
        .recordings
        .snapshots()
        .into_iter()
        .find(|snapshot| snapshot.node == recorder)
        .expect("a terminal recording keeps its entry");
    assert!(snapshot.elapsed_secs().is_some());
    assert_eq!(snapshot.remaining_secs, None);
    assert!(snapshot.error.is_none(), "{:?}", snapshot.error);
    assert!(
        snapshot.file_name.starts_with("moiren-rec-") && !snapshot.file_name.contains(' '),
        "unexpected file name: {}",
        snapshot.file_name
    );
    assert!(
        snapshot.path.exists(),
        "{} was not finalized",
        snapshot.path.display()
    );
    let _ = std::fs::remove_file(&snapshot.path);
}

#[test]
fn recording_survives_owner_swaps_and_continues_the_same_file() {
    // A private directory: parallel recording tests share the temp root and
    // second-resolution file names, so a neighbor's cleanup could race this
    // test's final existence assertion.
    let directory = std::env::temp_dir().join("moiren-rebind-continuity-test");
    std::fs::create_dir_all(&directory).unwrap();
    let mut rig = Rig::new();
    rig.start();
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Recorder,
        channels: 2,
    }));
    rig.wait(|r| {
        let graph = r.c.graph.snapshot_ref();
        graph.preparing_nodes.is_empty() && graph.active_revision.is_some()
    });
    let recorder = rig.node(NodeKind::Recorder);
    rig.request(AppRequest::StartRecording {
        node: recorder,
        directory: directory.clone(),
        format: crate::service::RecordingFormat::Wav,
        mp3: Default::default(),
        flac: Default::default(),
    });
    rig.wait(|r| r.c.recordings.phase(recorder) == Some(RecordingPhase::Recording));
    let first = rig
        .c
        .recordings
        .snapshots()
        .into_iter()
        .find(|snapshot| snapshot.node == recorder)
        .unwrap();
    // Tape a first span from the initial owner. Anchoring on written-frame
    // growth instead of recorded seconds keeps the test honest on loaded
    // runners where the realtime renderer is starved.
    let first_frames = wait_written_frames(&mut rig, recorder, 0);

    // A transport-level change swaps the owner: the session parks on its
    // open file (Rebinding) and continues automatically once the
    // replacement owner runs.
    let generation = rig.c.core.generation();
    let mut settings = AudioSettings::default();
    settings.processing.block_frames = 512;
    rig.request(AppRequest::SetAudioSettings(settings));
    rig.request(AppRequest::ApplyGraph);
    rig.wait(|r| {
        r.c.core.phase() == SessionPhase::Running
            && r.c.core.generation() != generation
            && r.c.recordings.phase(recorder) == Some(RecordingPhase::Recording)
    });

    // The file is the same one and keeps growing across the swap.
    let resumed = rig
        .c
        .recordings
        .snapshots()
        .into_iter()
        .find(|snapshot| snapshot.node == recorder)
        .unwrap();
    assert_eq!(resumed.path, first.path);
    assert_eq!(resumed.file_name, first.file_name);
    wait_written_frames(&mut rig, recorder, first_frames);

    rig.request(AppRequest::StopRecording { node: recorder });
    rig.wait(|r| r.c.recordings.phase(recorder) == Some(RecordingPhase::Finished));
    let snapshot = rig
        .c
        .recordings
        .snapshots()
        .into_iter()
        .find(|snapshot| snapshot.node == recorder)
        .expect("a terminal recording keeps its entry");
    assert!(snapshot.error.is_none(), "{:?}", snapshot.error);
    assert!(snapshot.path.exists(), "{}", snapshot.path.display());
    let _ = std::fs::remove_file(&snapshot.path);
    let _ = std::fs::remove_dir(&directory);
}

#[test]
fn mp3_recording_start_finalizes_a_playable_file_through_the_service_domain() {
    let mut rig = Rig::new();
    rig.start();
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Recorder,
        channels: 2,
    }));
    rig.wait(|r| {
        let graph = r.c.graph.snapshot_ref();
        graph.preparing_nodes.is_empty() && graph.active_revision.is_some()
    });
    let recorder = rig.node(NodeKind::Recorder);
    rig.request(AppRequest::StartRecording {
        node: recorder,
        directory: std::env::temp_dir(),
        format: crate::service::RecordingFormat::Mp3,
        // Deliberately off-default knobs prove the settings ride the
        // request into the encoder, not just the default path.
        mp3: moiren_recorder::Mp3Encoding {
            bitrate_kbps: 192,
            mode: moiren_recorder::Mp3Mode::Vbr { quality: 4 },
        },
        flac: Default::default(),
    });
    rig.wait(|r| r.c.recordings.phase(recorder) == Some(RecordingPhase::Recording));
    rig.request(AppRequest::StopRecording { node: recorder });
    rig.wait(|r| r.c.recordings.phase(recorder) == Some(RecordingPhase::Finished));
    let snapshot = rig
        .c
        .recordings
        .snapshots()
        .into_iter()
        .find(|snapshot| snapshot.node == recorder)
        .expect("a terminal recording keeps its entry");
    assert!(snapshot.error.is_none(), "{:?}", snapshot.error);
    assert!(
        snapshot.file_name.ends_with(".mp3"),
        "{}",
        snapshot.file_name
    );
    assert!(
        snapshot.path.exists(),
        "{} missing",
        snapshot.path.display()
    );
    let bytes = std::fs::read(&snapshot.path).unwrap();
    let tagged = bytes.len() >= 3 && &bytes[..3] == b"ID3";
    let synced = bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] & 0xE0 == 0xE0;
    assert!(tagged || synced, "not an MP3 stream");
    let _ = std::fs::remove_file(&snapshot.path);
}

#[test]
fn flac_recording_start_finalizes_a_playable_file_through_the_service_domain() {
    let mut rig = Rig::new();
    rig.start();
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Recorder,
        channels: 2,
    }));
    rig.wait(|r| {
        let graph = r.c.graph.snapshot_ref();
        graph.preparing_nodes.is_empty() && graph.active_revision.is_some()
    });
    let recorder = rig.node(NodeKind::Recorder);
    rig.request(AppRequest::StartRecording {
        node: recorder,
        directory: std::env::temp_dir(),
        format: crate::service::RecordingFormat::Flac,
        mp3: Default::default(),
        // An off-default level proves the setting rides the request into the
        // encoder; level 0 also exercises the smallest block preset.
        flac: moiren_recorder::FlacEncoding { level: 0 },
    });
    rig.wait(|r| r.c.recordings.phase(recorder) == Some(RecordingPhase::Recording));
    rig.request(AppRequest::StopRecording { node: recorder });
    rig.wait(|r| r.c.recordings.phase(recorder) == Some(RecordingPhase::Finished));
    let snapshot = rig
        .c
        .recordings
        .snapshots()
        .into_iter()
        .find(|snapshot| snapshot.node == recorder)
        .expect("a terminal recording keeps its entry");
    assert!(snapshot.error.is_none(), "{:?}", snapshot.error);
    assert!(
        snapshot.file_name.ends_with(".flac"),
        "{}",
        snapshot.file_name
    );
    // The file opens with the FLAC stream marker; decode-level verification
    // lives with the engine sink's own round-trip tests.
    let bytes = std::fs::read(&snapshot.path).unwrap();
    assert!(bytes.starts_with(b"fLaC"), "not a FLAC stream");
    let _ = std::fs::remove_file(&snapshot.path);
}

#[test]
fn eq_point_edited_during_band_preparation_reaches_the_active_plan() {
    use crate::service::EqBandEdit;
    use moiren_engine::processor::{Eq, EqBand};

    let mut rig = Rig::new();
    rig.start();
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Eq,
        channels: 2,
    }));
    rig.wait(|r| r.c.graph.snapshot_ref().preparing_nodes.is_empty());
    let node = rig.node(NodeKind::Eq);
    let edit = |edit| AppRequest::EditGraph(edit);
    rig.request(edit(GraphEdit::EditEqBand {
        node,
        edit: EqBandEdit::Add(EqBand {
            id: 1,
            ..EqBand::default()
        }),
    }));
    rig.request(edit(GraphEdit::SetEqPoint {
        node,
        band: 1,
        frequency_hz: 1_700.,
        gain_db: Some(-8.),
    }));
    let revision = rig.c.graph.snapshot_ref().candidate_revision;
    rig.wait(|r| r.c.graph.snapshot_ref().active_revision == Some(revision));
    assert!(rig.c.graph.snapshot_ref().faults.is_empty());
    let active = rig.driver.owner.as_ref().unwrap().observer.read();
    let settings = active.active.as_ref().unwrap();
    let values = settings.parameter_values();
    for (parameter, expected) in [(Eq::frequency(1), 1_700.), (Eq::gain(1), -8.)] {
        assert!(values.iter().any(|value| {
            value.target == ParameterTarget::Node { node, parameter }
                && value.value == ParamValue::Float(expected)
        }));
    }
}

#[test]
fn plugin_init_fault_is_located_and_rebinding_replaces_its_cause() {
    use moiren_plugins::{
        sandbox::{SandboxDescriptor, SandboxReport},
        spec::{PluginBusLayout, PluginDescriptor, PluginFormat},
    };

    let mut rig = Rig::new();
    rig.start();
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Plugin,
        channels: 2,
    }));
    let node = rig.node(NodeKind::Plugin);
    let has_cause = |rig: &Rig, expected| {
        rig.c
            .graph
            .snapshot_ref()
            .faults
            .iter()
            .any(|fault| fault.subject == GraphSubject::Node(node) && fault.cause == expected)
    };
    rig.wait(|rig| {
        has_cause(rig, fault_causes::PLUGIN_UNASSIGNED)
            && rig.c.graph.active_revision() == Some(rig.c.graph.candidate_revision())
    });
    let scratch = plugin_cache::test_support::TempDir::new("plugin-init-failure");
    let descriptor = PluginDescriptor {
        format: PluginFormat::Clap,
        path: scratch.path().join("unloadable.clap"),
        id: "unloadable".into(),
        name: "Unloadable plugin".into(),
        vendor: String::new(),
        version: String::new(),
        input_channels: 2,
        output_channels: 2,
        is_synth: false,
        has_editor: false,
        categories: Vec::new(),
        buses: PluginBusLayout::default(),
    };
    let id = descriptor.stable_id();
    rig.c
        .replace_plugins(PluginLibrary::from_sandbox_report(SandboxReport {
            descriptors: vec![SandboxDescriptor {
                descriptor,
                parameters: Vec::new(),
                latency_frames: 0,
                presets: Vec::new(),
            }],
            failures: Vec::new(),
        }));
    rig.request(AppRequest::EditGraph(GraphEdit::BindPlugin {
        node,
        assignment: Some(PluginAssignment {
            id,
            preset: None,
            preset_program: None,
        }),
        adapt_channels: None,
    }));
    rig.wait(|rig| has_cause(rig, fault_causes::PLUGIN_INIT_FAILED));
    assert_eq!(rig.c.core.phase(), SessionPhase::Running);
    assert!(!has_cause(&rig, fault_causes::PLUGIN_UNASSIGNED));
    assert!(rig.c.graph.snapshot_ref().last_error.is_none());
    rig.request(AppRequest::EditGraph(GraphEdit::ClearBinding(node)));
    rig.wait(|rig| {
        has_cause(rig, fault_causes::PLUGIN_UNASSIGNED)
            && rig.c.graph.active_revision() == Some(rig.c.graph.candidate_revision())
    });
    assert!(!has_cause(&rig, fault_causes::PLUGIN_INIT_FAILED));
}

#[test]
fn imports_keep_bundle_scope_narrow_and_failures_out_of_graph() {
    let mut rig = Rig::new();
    let scratch = plugin_cache::test_support::TempDir::new("import-bundle");
    let bundle = scratch.path().join("Selected.vst3");
    std::fs::create_dir_all(&bundle).unwrap();
    std::fs::write(bundle.join("unrelated.dll"), b"unrelated").unwrap();
    rig.request(AppRequest::SetPluginScanConfig(PluginScanConfig {
        use_default_folders: false,
        ..Default::default()
    }));
    let revision = rig.c.graph.candidate_revision();
    rig.request(AppRequest::ImportPluginPaths {
        kind: PluginImportKind::Directory,
        paths: vec![bundle.clone()],
    });
    let id = rig.c.plugin_scan.id;
    assert_eq!(rig.c.plugin_scan.phase, PluginScanPhase::Discovering);
    rig.wait(|rig| rig.c.plugin_scan.phase == PluginScanPhase::Idle);
    assert_eq!(rig.c.plugin_scan.id, id);
    assert_eq!(
        rig.c.plugin_scan.result,
        Some(PluginScanSummary::Error {
            cause: fault_causes::PLUGIN_SCAN_INVALID_IMPORT
        })
    );
    assert!(rig.c.plugin_scan_config.folders.is_empty());
    assert!(rig.c.plugin_scan_config.files.is_empty());

    rig.request(AppRequest::ImportPluginPaths {
        kind: PluginImportKind::Vst3Bundle,
        paths: vec![bundle.clone()],
    });
    let imported = rig.c.plugin_scan.id;
    rig.wait(|rig| rig.c.plugin_scan.phase == PluginScanPhase::Idle);
    assert_ne!(imported, id);
    assert_eq!(rig.c.plugin_scan.id, imported);
    assert_eq!(rig.c.plugin_scan_config.files, [bundle]);
    assert!(rig.c.plugin_scan_config.folders.is_empty());
    assert_eq!(
        rig.c.plugin_scan.progress,
        Some(PluginScanProgress {
            total_files: 1,
            settled_files: 1,
            cache_hits: 0,
            current_module: None,
        })
    );
    assert!(matches!(
        rig.c.plugin_scan.result,
        Some(PluginScanSummary::Completed {
            probe_failures: 1,
            ..
        })
    ));
    assert_eq!(rig.c.graph.candidate_revision(), revision);
    assert!(rig.c.graph.snapshot_ref().faults.is_empty());
}

#[test]
fn cancelling_a_queued_plugin_scan_preserves_the_library_and_publishes_the_result() {
    let mut rig = Rig::new();
    let prior = rig.c.plugins.clone();
    rig.request(AppRequest::ScanPlugins { force: true });
    let scan = rig.c.plugin_scan.id;
    assert!(scan.is_some());
    rig.request(AppRequest::CancelPluginScan);
    rig.tick();
    assert_eq!(rig.c.plugin_scan.id, scan);
    assert_eq!(rig.c.plugin_scan.phase, PluginScanPhase::Idle);
    assert_eq!(rig.c.plugin_scan.result, Some(PluginScanSummary::Cancelled));
    assert!(Arc::ptr_eq(&rig.c.plugins, &prior));
}

#[test]
fn load_project_cancels_auto_apply_and_retires_live_recording() {
    let mut rig = Rig::new();
    rig.start();
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Recorder,
        channels: 2,
    }));
    rig.wait(|r| {
        let graph = r.c.graph.snapshot_ref();
        graph.preparing_nodes.is_empty() && graph.active_revision.is_some()
    });
    let recorder = rig.node(NodeKind::Recorder);
    rig.request(AppRequest::StartRecording {
        node: recorder,
        directory: std::env::temp_dir(),
        format: crate::service::RecordingFormat::Wav,
        mp3: Default::default(),
        flac: Default::default(),
    });
    rig.wait(|r| r.c.recordings.phase(recorder) == Some(RecordingPhase::Recording));

    // Arm auto_apply_deadline with a structural edit right before LoadProject.
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Gain,
        channels: 2,
    }));
    assert!(rig.driver.auto_apply_deadline.is_some());

    let snap = rig.c.graph.snapshot();
    let document =
        moiren_project::ProjectDocument::from_parts("Load test", &[], &snap.graph, &snap.nodes)
            .unwrap();
    assert!(
        rig.c.graph.snapshot_ref().can_undo,
        "the edits before the load must have populated the journal"
    );
    rig.request(AppRequest::LoadProject(document));
    assert!(rig.driver.auto_apply_deadline.is_none());
    assert!(rig.driver.recording_sessions.is_empty());
    assert!(rig.c.recordings.snapshots().is_empty());
    assert!(!rig.driver.apply);
    let loaded = rig.c.graph.snapshot_ref();
    assert!(
        !loaded.can_undo && !loaded.can_redo,
        "a loaded document must not carry the previous document's undo history"
    );
}

#[test]
fn replace_graph_records_error_instead_of_swallowing_it() {
    let mut rig = Rig::new();
    let mut temp_graph = moiren_core::graph::LogicalGraph::new();
    let orphan_id = temp_graph.create_node(NodeKind::Gain, 2).unwrap();
    rig.request(AppRequest::ReplaceGraph {
        graph: moiren_core::graph::LogicalGraph::new(),
        nodes: vec![GraphNodeState {
            id: orphan_id,
            label: "Orphan".into(),
            gain: 1.0,
            pan: 0.0,
            mono: false,
            swap: false,
            mixer: Default::default(),
            compressor: Default::default(),
            builtin: BuiltinState::None,
            source: None,
            output_endpoint_id: None,
            plugin: None,
            tint: None,
            media: None,
        }],
    });
    assert!(rig.c.graph.snapshot_ref().last_error.is_some());
}

#[test]
fn deleting_a_recording_recorder_node_retires_its_session_and_prunes_entry() {
    let mut rig = Rig::new();
    rig.start();
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Recorder,
        channels: 2,
    }));
    rig.wait(|r| {
        let graph = r.c.graph.snapshot_ref();
        graph.preparing_nodes.is_empty() && graph.active_revision.is_some()
    });
    let recorder = rig.node(NodeKind::Recorder);
    rig.request(AppRequest::StartRecording {
        node: recorder,
        directory: std::env::temp_dir(),
        format: crate::service::RecordingFormat::Wav,
        mp3: Default::default(),
        flac: Default::default(),
    });
    rig.wait(|r| r.c.recordings.phase(recorder) == Some(RecordingPhase::Recording));

    rig.request(AppRequest::EditGraph(GraphEdit::RemoveNode(recorder)));
    rig.tick();
    assert!(!rig.driver.recording_sessions.contains_key(&recorder));
    assert!(rig.c.recordings.phase(recorder).is_none());
}

#[test]
fn apply_returns_early_while_previous_owner_is_cleaning() {
    let mut rig = Rig::new();
    rig.start();
    // Simulate an owner still being reaped while a new apply is pending.
    let saved_owner = rig.driver.owner.take();
    rig.driver.cleaning = 1;
    rig.driver.apply = true;
    rig.driver.retry_failed_streams = true;
    rig.driver.apply_configuration = Some((rig.c.audio_settings.clone(), rig.c.latency_profile));
    let before_starts = rig.state.starts.load(Ordering::SeqCst);
    rig.driver.apply(&mut rig.c);
    assert!(
        rig.driver.apply,
        "apply stays pending until cleaning finishes"
    );
    assert!(
        rig.driver.retry_failed_streams,
        "retry_failed_streams must not be consumed while blocked on cleaning"
    );
    assert_eq!(rig.state.starts.load(Ordering::SeqCst), before_starts);
    rig.driver.cleaning = 0;
    rig.driver.owner = saved_owner;
}

#[test]
fn live_edit_interrupting_confirmation_preserves_other_initial_parameters() {
    let mut r = Rig::new();
    r.start();
    let source = r.node(NodeKind::Source);
    let sink = r.node(NodeKind::Sink);
    let old = r.c.graph.snapshot_ref().active_revision;
    r.state.pause_audio.store(true, Ordering::SeqCst);
    r.request(AppRequest::EditGraph(GraphEdit::SetMixer {
        node: sink,
        state: crate::service::MixerState {
            gain: 0.25,
            ..Default::default()
        },
    }));
    r.request(AppRequest::EditGraph(GraphEdit::SetMixer {
        node: source,
        state: crate::service::MixerState {
            balance: -0.5,
            ..Default::default()
        },
    }));
    r.request(AppRequest::ApplyGraph);
    let no_parameter_submissions = RoundBudget {
        applied: 0,
        ..RoundBudget::default()
    };
    r.wait_with_budget(
        |r| r.driver.confirm_parameters.is_some(),
        no_parameter_submissions,
    );
    let source_balance_target = ParameterTarget::Strip {
        node: source,
        parameter: StripParameter::Balance,
    };
    assert!(
        r.driver
            .confirmation_values
            .iter()
            .any(|(t, v)| *t == source_balance_target && *v == ParamValue::Float(-0.5)),
        "source balance initial value must be in confirmation_values before interruption"
    );
    // Live edit supersedes Sink strip only; Source balance initial value must survive.
    r.request(AppRequest::EditGraph(GraphEdit::SetMixer {
        node: sink,
        state: crate::service::MixerState {
            gain: 0.75,
            ..Default::default()
        },
    }));
    assert_eq!(r.driver.confirm_parameters, None);
    let sink_gain_target = ParameterTarget::Strip {
        node: sink,
        parameter: StripParameter::Gain,
    };
    assert!(
        !r.driver
            .confirmation_values
            .iter()
            .any(|(t, _)| *t == sink_gain_target),
        "superseded sink gain initial value must be dropped"
    );
    assert!(
        r.driver
            .confirmation_values
            .iter()
            .any(|(t, v)| *t == source_balance_target && *v == ParamValue::Float(-0.5)),
        "unrelated source balance initial value must be preserved"
    );
    assert_eq!(r.c.graph.snapshot_ref().active_revision, old);
    r.state.pause_audio.store(false, Ordering::SeqCst);
    r.wait(|r| {
        (r.sample() - 0.75).abs() < 1e-6
            && r.driver.confirmation_values.is_empty()
            && r.c.control.accepted_pending == 0
            && r.c.control.pending_node_parameters == 0
    });
}

#[test]
fn full_live_queue_keeps_confirmation_values_for_dropped_target() {
    let mut r = Rig::new();
    r.start();
    let sink = r.node(NodeKind::Sink);
    let sink_gain_target = ParameterTarget::Strip {
        node: sink,
        parameter: StripParameter::Gain,
    };
    r.driver.confirmation_values.clear();
    r.driver
        .confirmation_values
        .push_back((sink_gain_target, ParamValue::Float(0.25)));
    let mut dummy_graph = moiren_core::graph::LogicalGraph::new();
    r.driver.unsent = (0..64)
        .map(|_| {
            (
                ParameterTarget::Strip {
                    node: dummy_graph.create_node(NodeKind::Bus, 2).unwrap(),
                    parameter: StripParameter::Balance,
                },
                ParamValue::Float(0.5),
            )
        })
        .collect();
    r.driver
        .submit_parameter(&mut r.c, sink_gain_target, ParamValue::Float(0.75));
    assert_eq!(r.c.control.dropped_parameters, 1);
    assert_eq!(r.driver.confirmation_values.len(), 1);
    assert_eq!(r.driver.confirmation_values[0].0, sink_gain_target);
}
