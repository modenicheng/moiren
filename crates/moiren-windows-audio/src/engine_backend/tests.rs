use super::*;
use moiren_core::graph::NodeKind;
use moiren_engine::{
    boundary::CaptureIntent,
    compiler::{compile, compile_update},
    host::{BackendOwner, EngineProject, OwnerStatus, UnavailableKind},
    node::{InputConfig, OutputConfig, VirtualEndpointId},
};
#[path = "tests/fakes.rs"]
mod fakes;
use fakes::*;
#[path = "tests/support.rs"]
mod support;
use std::sync::atomic::Ordering;

#[path = "tests/mixed_native.rs"]
mod mixed_native;

#[path = "packet_phase_tests.rs"]
mod packet_phase;

fn virtual_project(channels: usize, rate: u32) -> EngineProject {
    let mut project = EngineProject::default();
    project.processing.engine.processing_sr = f64::from(rate);
    let source = project
        .graph
        .create_node(NodeKind::Source, channels)
        .unwrap();
    let sink = project.graph.create_node(NodeKind::Sink, channels).unwrap();
    project
        .graph
        .connect(
            project.graph.get_node(source).unwrap().outputs()[0].id(),
            project.graph.get_node(sink).unwrap().inputs()[0].id(),
            Default::default(),
        )
        .unwrap();
    project.nodes.insert(
        source,
        NodeConfig::Input(InputConfig {
            source: InputSource::VirtualPlayback {
                endpoint_id: VirtualEndpointId::from_bytes([1; 16]),
            },
            channels,
            device: Default::default(),
        }),
    );
    project.nodes.insert(
        sink,
        NodeConfig::Output(OutputConfig {
            target: OutputTarget::VirtualMicrophone {
                endpoint_id: VirtualEndpointId::from_bytes([2; 16]),
            },
            channels,
            device: Default::default(),
        }),
    );
    project
}

fn request<'a>(
    project: &'a EngineProject,
    signal_host: &'a moiren_signal::HostControl,
) -> PrepareRequest<'a> {
    PrepareRequest {
        project,
        mode: PrepareMode::Initial,
        reuse: &[],
        graph_revision: 1,
        owner_generation: 7,
        resource_generation: 1,
        signal_host,
    }
}

#[test]
fn virtual_mono_does_not_require_a_physical_master() {
    let project = virtual_project(1, 96_000);
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let request = request(&project, &host);
    assert_eq!(validate(&request), Ok(96_000));
    assert_eq!(requested_clock(&request), Ok(ProjectClock::VirtualRealtime));
}

fn backend<S: ProcessingSample>(probe: &Arc<Probe>) -> ProfessionalBackend<S> {
    ProfessionalBackend::new()
        .unwrap()
        .with_virtual_provider(Arc::new(FakeProvider::new(probe.clone())))
        .with_virtual_clock_factory(Arc::new(FakeClockFactory(probe.clone())))
}

fn native_devices(faults: Faults) -> FakeNativeDevices {
    native_devices_absent(faults, Vec::new())
}

fn native_devices_absent(faults: Faults, absent: Vec<String>) -> FakeNativeDevices {
    FakeNativeDevices {
        probe: Arc::default(),
        faults,
        absent,
        absent_on_open: Vec::new(),
        unplug: Vec::new(),
        hang: Vec::new(),
        hang_gate: Gate::default(),
        open_barrier: None,
        teardown_gate: Gate::default(),
    }
}

/// A fake whose `unplug` endpoints die with the runtime-unplug absence error
/// on their first run-loop wait — a device yanked mid-run (issue #105).
fn native_devices_unplugging(unplug: Vec<String>) -> FakeNativeDevices {
    FakeNativeDevices {
        unplug,
        ..native_devices_absent(Default::default(), Vec::new())
    }
}

/// A fake whose `hang` endpoints block their stream open on the returned
/// gate until the test releases it — the wedged-driver shape of issue #105.
fn native_devices_hanging(faults: Faults, hang: Vec<String>) -> (FakeNativeDevices, Gate) {
    let gate = Gate::default();
    (
        FakeNativeDevices {
            probe: Arc::default(),
            faults,
            absent: Vec::new(),
            absent_on_open: Vec::new(),
            unplug: Vec::new(),
            hang,
            hang_gate: gate.clone(),
            open_barrier: None,
            teardown_gate: Gate::default(),
        },
        gate,
    )
}

fn physical_device(role: ClockRole) -> DeviceOptions {
    DeviceOptions {
        backend: AudioBackend::Asio,
        mode: DeviceMode::Exclusive,
        hardware_sample_rate: Some(96_000),
        sample_format: SampleFormat::Float64,
        period_frames: Some(128),
        clock_role: role,
    }
}

fn endpoint(id: &str) -> EndpointSelector {
    EndpointSelector::PinnedEndpoint {
        endpoint_id: id.into(),
        stable_id: None,
    }
}

fn add_physical_output(project: &mut EngineProject, channels: usize) -> NodeId {
    let sink = project.graph.create_node(NodeKind::Sink, channels).unwrap();
    let source = *project.nodes.keys().next().unwrap();
    if channels == 2 && project.graph.get_node(source).unwrap().outputs()[0].channels() == 2 {
        project
            .graph
            .connect(
                project.graph.get_node(source).unwrap().outputs()[0].id(),
                project.graph.get_node(sink).unwrap().inputs()[0].id(),
                Default::default(),
            )
            .unwrap();
    }
    project.nodes.insert(
        sink,
        NodeConfig::Output(OutputConfig {
            target: OutputTarget::Physical(endpoint("native")),
            channels,
            device: physical_device(ClockRole::Master),
        }),
    );
    sink
}

fn replace_with_physical_capture(project: &mut EngineProject) -> NodeId {
    let source = *project.nodes.keys().next().unwrap();
    project.nodes.insert(
        source,
        NodeConfig::Input(InputConfig {
            source: InputSource::Physical(endpoint("native")),
            channels: 2,
            device: physical_device(ClockRole::Follower),
        }),
    );
    source
}

fn attach<S: ProcessingSample>(
    project: &EngineProject,
    prepared: PreparedBackend<S>,
    cancel: CancellationToken,
) -> Box<dyn BackendOwner<S>> {
    let mut compiled = compile(
        &project.graph,
        prepared.bindings,
        project.processing.compile_config(1, 1),
    )
    .unwrap();
    compiled.engine.enable_plan_switching(2).unwrap();
    prepared
        .transport
        .unwrap()
        .attach(compiled.engine, &compiled.bindings, cancel)
        .unwrap_or_else(|failure| panic!("attach failed: {}", failure.error))
}

fn assert_sessions_joined(probe: &Probe, expected: usize) {
    assert_eq!(probe.prepared.load(Ordering::Acquire), expected);
    assert_eq!(probe.joined.load(Ordering::Acquire), expected);
    assert_eq!(probe.dropped.load(Ordering::Acquire), expected);
    assert!(probe.cancelled.load(Ordering::Acquire) >= expected);
}

fn virtual_matrix<S: ProcessingSample>() {
    for rate in SAMPLE_RATES {
        for channels in [1, 2] {
            let mut project = virtual_project(channels, rate);
            for config in project.nodes.values_mut() {
                let device = match config {
                    NodeConfig::Input(input) => &mut input.device,
                    NodeConfig::Output(output) => &mut output.device,
                    _ => unreachable!(),
                };
                device.backend = AudioBackend::Asio;
                device.mode = DeviceMode::Exclusive;
                device.sample_format = SampleFormat::Float64;
                device.hardware_sample_rate = Some(48_000);
            }
            let probe = Arc::new(Probe::default());
            let native = native_devices(Default::default());
            let backend = backend::<S>(&probe);
            let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
            let (host, _rt) = bus.create_host(8).unwrap();
            let cancel = CancellationToken::default();
            let prepared = backend
                .prepare_with_native(request(&project, &host), &cancel, &native)
                .unwrap();
            assert_eq!(probe.activated.load(Ordering::Acquire), 0);
            assert_eq!(native.probe.opened.load(Ordering::Acquire), 0);
            let owner = attach(&project, prepared, cancel);
            assert_eq!(owner.timeline().unwrap().frame, 0);
            owner.activate().unwrap();
            let packet = [0.25, -0.5].repeat(480);
            let mut samples = [0.0; 1024];
            wait_until(|| {
                let mut writers = probe.playback.lock().unwrap();
                if let Some(writer) = writers.first_mut() {
                    while writer.capacity_frames() - writer.available_frames()
                        < writer.capacity_frames() * 3 / 4
                    {
                        if !writer.write_interleaved_exact(&packet).unwrap() {
                            break;
                        }
                    }
                }
                probe
                    .microphones
                    .lock()
                    .unwrap()
                    .first_mut()
                    .is_some_and(|reader| {
                        reader.read_interleaved(&mut samples).unwrap();
                        samples.as_chunks::<2>().0.iter().any(|pair| pair[0] > 0.1)
                    })
            });
            let returned = owner.stop_and_join();
            assert_eq!(returned.error, None);
            assert!(returned.engine.as_ref().unwrap().timeline() >= 512);
            assert_eq!(probe.clock_prepared.load(Ordering::Acquire), 1);
            assert_eq!(probe.activated.load(Ordering::Acquire), 2);
            assert_eq!(probe.requests.lock().unwrap().len(), 2);
            for request in probe.requests.lock().unwrap().iter() {
                assert_eq!(request.channels, channels);
                assert_eq!(request.engine_sample_rate, rate);
                assert_eq!(request.owner_generation, 7);
                assert_eq!(
                    request.max_block_frames,
                    project.processing.engine.max_block_frames
                );
            }
            if channels == 1 {
                assert!(samples.as_chunks::<2>().0.iter().all(|pair| pair[1] == 0.0));
            } else {
                assert!(samples.as_chunks::<2>().0.iter().any(|pair| pair[1] < -0.1));
            }
            drop(returned.engine);
            assert_sessions_joined(&probe, 2);
        }
    }
}

#[test]
fn virtual_owner_runs_f32_mono_and_stereo_at_all_professional_rates() {
    virtual_matrix::<f32>();
}
#[test]
fn virtual_owner_runs_f64_mono_and_stereo_at_all_professional_rates() {
    virtual_matrix::<f64>();
}

#[test]
fn absent_vad_does_not_prevent_the_physical_master_from_running() {
    let mut project = virtual_project(2, 48_000);
    add_physical_output(&mut project, 2);
    let native = native_devices(Default::default());
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let backend = ProfessionalBackend::<f64>::new().unwrap();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .unwrap();
    let owner = attach(&project, prepared, cancel);
    owner.activate().unwrap();
    wait_until(|| {
        owner.status() == OwnerStatus::Running && native.probe.written.load(Ordering::Acquire) > 0
    });
    let observations = backend.observations().snapshot().unwrap();
    assert_eq!(observations.streams.iter().filter(|s| s.absent).count(), 2);
    assert_eq!(observations.streams.iter().filter(|s| s.master).count(), 1);
    assert!(owner.stop_and_join().error.is_none());
}

#[test]
fn virtual_contract_and_native_constraints_are_validated_independently() {
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    for device in [
        DeviceOptions {
            hardware_sample_rate: Some(44_100),
            ..Default::default()
        },
        DeviceOptions {
            period_frames: Some(128),
            ..Default::default()
        },
        DeviceOptions {
            clock_role: ClockRole::Master,
            ..Default::default()
        },
    ] {
        let mut project = virtual_project(2, 48_000);
        let NodeConfig::Output(output) = project.nodes.values_mut().last().unwrap() else {
            unreachable!()
        };
        output.device = device;
        assert!(validate(&request(&project, &host)).is_err());
    }
    for device in [
        DeviceOptions {
            hardware_sample_rate: Some(32_000),
            ..physical_device(ClockRole::Master)
        },
        DeviceOptions {
            period_frames: Some(101),
            ..physical_device(ClockRole::Master)
        },
    ] {
        let mut project = virtual_project(2, 48_000);
        let sink = add_physical_output(&mut project, 2);
        let NodeConfig::Output(output) = project.nodes.get_mut(&sink).unwrap() else {
            unreachable!()
        };
        output.device = device;
        assert!(validate(&request(&project, &host)).is_ok());
        assert!(matches!(
            validation::validate_device(device),
            Err(BackendError::Unsupported { .. })
        ));
    }
    {
        // A follower output passes admission; the missing master is a clock
        // constraint, checked once endpoint presence is known.
        let mut project = virtual_project(2, 48_000);
        let sink = add_physical_output(&mut project, 2);
        let NodeConfig::Output(output) = project.nodes.get_mut(&sink).unwrap() else {
            unreachable!()
        };
        output.device = physical_device(ClockRole::Follower);
        let request = request(&project, &host);
        assert!(validate(&request).is_ok());
        assert!(matches!(
            requested_clock(&request),
            Err(BackendError::Unsupported { .. })
        ));
    }
    let mut mono = virtual_project(2, 48_000);
    add_physical_output(&mut mono, 1);
    assert!(validate(&request(&mono, &host)).is_err());
    let mut duplicate = virtual_project(2, 48_000);
    let NodeConfig::Output(output) = duplicate.nodes.values_mut().last().unwrap() else {
        unreachable!()
    };
    output.target = OutputTarget::VirtualMicrophone {
        endpoint_id: VirtualEndpointId::from_bytes([1; 16]),
    };
    assert!(matches!(validate(&request(&duplicate, &host)),
        Err(BackendError::Unsupported { detail, .. }) if detail.contains("duplicate virtual")));
}

#[test]
fn prepared_streams_record_their_service_endpoint_identities() {
    // Every registration site records the identity the graph bound — the
    // service-side catalog row id — not the canonical id a native open
    // resolves to. ASIO pins `asio:{CLSID}`; the observation must keep that
    // exact string or the devices page cannot attribute the stream.
    // (The process-loopback site is the fourth registrant; its identity is
    // the parsed `moiren:process:{pid}:{creation}` pair, which needs a real
    // foreign process to exercise and is covered by construction.)
    let mut project = virtual_project(2, 48_000);
    let physical_id = "asio:{01234567-89AB-CDEF-0123-456789ABCDEF}".to_string();
    let physical_source = project.graph.create_node(NodeKind::Source, 2).unwrap();
    let physical_sink = project.graph.create_node(NodeKind::Sink, 2).unwrap();
    project
        .graph
        .connect(
            project.graph.get_node(physical_source).unwrap().outputs()[0].id(),
            project.graph.get_node(physical_sink).unwrap().inputs()[0].id(),
            Default::default(),
        )
        .unwrap();
    project.nodes.insert(
        physical_source,
        NodeConfig::Input(InputConfig {
            source: InputSource::Physical(endpoint(&physical_id)),
            channels: 2,
            device: physical_device(ClockRole::Follower),
        }),
    );
    project.nodes.insert(
        physical_sink,
        NodeConfig::Output(OutputConfig {
            target: OutputTarget::Physical(endpoint(&physical_id)),
            channels: 2,
            device: physical_device(ClockRole::Master),
        }),
    );
    let probe = Arc::new(Probe::default());
    let native = native_devices(Default::default());
    let backend = backend::<f64>(&probe);
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .unwrap();
    let owner = attach(&project, prepared, cancel);
    owner.activate().unwrap();
    wait_until(|| {
        backend
            .observations()
            .snapshot()
            .is_some_and(|s| s.streams.len() == project.nodes.len())
    });
    let streams = &backend.observations().snapshot().unwrap().streams;
    let mut identities: Vec<(NodeId, StreamEndpoint)> = streams
        .iter()
        .map(|stream| (stream.node, stream.endpoint.clone()))
        .collect();
    identities.sort_by_key(|(node, _)| format!("{node:?}"));
    let mut expected = vec![
        (
            physical_source,
            StreamEndpoint::Physical(physical_id.clone()),
        ),
        (physical_sink, StreamEndpoint::Physical(physical_id)),
    ];
    for (node, config) in &project.nodes {
        let endpoint = match config {
            NodeConfig::Input(input) => match &input.source {
                InputSource::VirtualPlayback { endpoint_id } => {
                    StreamEndpoint::Virtual(*endpoint_id)
                }
                _ => continue,
            },
            NodeConfig::Output(output) => match &output.target {
                OutputTarget::VirtualMicrophone { endpoint_id } => {
                    StreamEndpoint::Virtual(*endpoint_id)
                }
                _ => continue,
            },
            _ => continue,
        };
        expected.push((*node, endpoint));
    }
    expected.sort_by_key(|(node, _)| format!("{node:?}"));
    assert_eq!(identities, expected);
    owner.cancel();
    let _ = owner.stop_and_join();
}

#[test]
fn virtual_prepare_and_activation_failures_are_local() {
    for case in 0..3 {
        let project = virtual_project(2, 48_000);
        let probe = Arc::new(Probe::default());
        let mut provider = FakeProvider::new(probe.clone());
        provider.fail_microphone = case == 0;
        provider.short_carrier = case == 1;
        probe.fail_activation.store(case == 2, Ordering::Release);
        let backend = ProfessionalBackend::<f32>::new()
            .unwrap()
            .with_virtual_provider(Arc::new(provider));
        let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
        let (host, _rt) = bus.create_host(8).unwrap();
        let cancel = CancellationToken::default();
        let owner = attach(
            &project,
            backend.prepare(request(&project, &host), &cancel).unwrap(),
            cancel,
        );
        owner.activate().unwrap();
        wait_until(|| {
            backend.observations().snapshot().is_some_and(|snapshot| {
                snapshot.streams.len() == 2 && snapshot.streams.iter().any(|s| !s.input && s.absent)
            })
        });
        wait_until(|| probe.prepared.load(Ordering::Acquire) != 0);
        assert_eq!(owner.status(), OwnerStatus::Running);
        assert!(owner.timeline().unwrap().frame > 0);
        assert_eq!(owner.stop_and_join().error, None);
    }
}

#[test]
fn native_rejections_do_not_claim_vad_before_render_and_keep_it_running() {
    let mut project = virtual_project(2, 88_200);
    add_physical_output(&mut project, 2);
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    for faults in [
        Faults {
            open: true,
            ..Default::default()
        },
        Faults {
            wrong_rate: true,
            ..Default::default()
        },
        Faults {
            wrong_format: true,
            ..Default::default()
        },
        Faults {
            wrong_period: true,
            ..Default::default()
        },
    ] {
        let probe = Arc::new(Probe::default());
        let native = native_devices(faults);
        let backend = backend::<f32>(&probe);
        let result = backend.prepare_with_native(
            request(&project, &host),
            &CancellationToken::default(),
            &native,
        );
        let prepared = result.expect("unusable master falls back to the virtual clock");
        assert_sessions_joined(&probe, 0);
        assert_eq!(probe.prepared.load(Ordering::Acquire), 0);
        assert_eq!(probe.clock_prepared.load(Ordering::Acquire), 1);
        assert_eq!(probe.activated.load(Ordering::Acquire), 0);
        assert_eq!(native.probe.started.load(Ordering::Acquire), 0);
        wait_until(|| native.probe.dropped.load(Ordering::Acquire) == usize::from(!faults.open));
        let owner = attach(&project, prepared, CancellationToken::default());
        owner.activate().unwrap();
        wait_until(|| {
            owner.status() == OwnerStatus::Running && probe.activated.load(Ordering::Acquire) == 2
        });
        assert!(owner.timeline().unwrap().frame > 0);
        assert_eq!(owner.stop_and_join().error, None);
    }
}

#[test]
fn physical_master_and_other_vad_keep_running_while_playback_recovers() {
    let mut project = virtual_project(2, 96_000);
    let physical = add_physical_output(&mut project, 2);
    let vad_edge = project.graph.edges().last().unwrap().id();
    project.graph.disconnect(vad_edge).unwrap();
    let marker = project.graph.create_node(NodeKind::Source, 2).unwrap();
    project.nodes.insert(
        marker,
        NodeConfig::Input(InputConfig {
            source: InputSource::Software {
                name: "moiren:tone:1000".into(),
            },
            channels: 2,
            device: Default::default(),
        }),
    );
    project
        .graph
        .connect(
            project.graph.get_node(marker).unwrap().outputs()[0].id(),
            project.graph.get_node(physical).unwrap().inputs()[0].id(),
            Default::default(),
        )
        .unwrap();
    let probe = Arc::new(Probe::default());
    let native = native_devices(Default::default());
    let backend = backend::<f64>(&probe);
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .unwrap();
    let owner = attach(&project, prepared, cancel);
    let virtual_absent = |absent| {
        backend.observations().snapshot().is_some_and(|s| {
            let streams: Vec<_> = s
                .streams
                .iter()
                .filter(|stream| matches!(stream.endpoint, StreamEndpoint::Virtual(_)))
                .collect();
            streams.len() == 2 && streams.iter().all(|s| s.absent == (s.input && absent))
        })
    };
    owner.activate().unwrap();
    wait_until(|| virtual_absent(false));
    probe.fail_playback.store(true, Ordering::Release);
    wait_until(|| virtual_absent(true));
    let mut before = None;
    wait_until(|| {
        before = owner.timeline();
        before.is_some()
    });
    let before = before.unwrap().frame;
    let marker_frames = native.probe.marker_frames.load(Ordering::Acquire);
    wait_until(|| {
        owner.timeline().is_some_and(|t| t.frame > before)
            && native.probe.marker_frames.load(Ordering::Acquire) > marker_frames + 512
    });
    assert_eq!(owner.status(), OwnerStatus::Running);
    wait_until(|| probe.joined.load(Ordering::Acquire) == 1);
    probe.fail_playback.store(false, Ordering::Release);
    wait_until(|| virtual_absent(false));
    assert_eq!(native.probe.started.load(Ordering::Acquire), 1);
    assert_eq!(native.probe.stopped.load(Ordering::Acquire), 0);
    assert_eq!(probe.clock_prepared.load(Ordering::Acquire), 1);
    assert!(owner.stop_and_join().error.is_none());
    assert_sessions_joined(&probe, 3);
}

#[test]
fn revoked_playback_never_replays_old_pcm_after_recovery() {
    use moiren_engine::boundary::audio_bridge;
    let mut project = virtual_project(2, 48_000);
    let source = *project.nodes.keys().next().unwrap();
    let probe = Arc::new(Probe::default());
    let backend = backend::<f32>(&probe);
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let prepared = backend
        .prepare(request(&project, &host), &CancellationToken::default())
        .unwrap();
    let PreparedBackend {
        mut bindings,
        transport: _transport,
    } = prepared;
    let diagnostic = project.graph.create_node(NodeKind::Sink, 2).unwrap();
    project
        .graph
        .connect(
            project.graph.get_node(source).unwrap().outputs()[0].id(),
            project.graph.get_node(diagnostic).unwrap().inputs()[0].id(),
            Default::default(),
        )
        .unwrap();
    let (writer, mut reader) = audio_bridge(2, 256, 1 << 20).unwrap();
    bindings.bind_sink(diagnostic, writer).unwrap();
    let mut engine = compile(
        &project.graph,
        bindings,
        project.processing.compile_config(1, 1),
    )
    .unwrap()
    .engine;
    let mut block = [0.0; 512];
    let mut render = || {
        engine.render(256).unwrap();
        reader.read_interleaved(&mut block).unwrap();
        block
    };
    assert!(render().iter().all(|&sample| sample == 0.0));
    wait_until(|| probe.activated.load(Ordering::Acquire) == 2);
    let mut saw_old = false;
    wait_until(|| {
        saw_old |= render()
            .as_chunks::<2>()
            .0
            .iter()
            .any(|frame| frame[0] > 0.1);
        saw_old
    });
    probe.fail_playback.store(true, Ordering::Release);
    assert!(
        render().iter().all(|&sample| sample == 0.0),
        "revocation must not wait for worker cleanup"
    );
    wait_until(|| probe.joined.load(Ordering::Acquire) >= 1);
    probe.fail_playback.store(false, Ordering::Release);
    wait_until(|| {
        let block = render();
        assert!(
            block
                .as_chunks::<2>()
                .0
                .iter()
                .all(|frame| frame[0] <= 0.01),
            "old PCM was replayed"
        );
        block.as_chunks::<2>().0.iter().any(|frame| frame[0] < -0.1)
    });
}

#[test]
fn virtual_master_runs_native_capture_as_follower_and_retains_actual_failure() {
    for faults in [
        Faults::default(),
        Faults {
            wait: true,
            recover: true,
            ..Default::default()
        },
        Faults {
            wait: true,
            recover: true,
            stop: true,
            ..Default::default()
        },
        Faults {
            wait: true,
            recover: true,
            release: true,
            ..Default::default()
        },
        Faults {
            wait: true,
            recover: true,
            drop: true,
            ..Default::default()
        },
    ] {
        let mut project = virtual_project(2, 44_100);
        replace_with_physical_capture(&mut project);
        let probe = Arc::new(Probe::default());
        let native = native_devices(faults);
        let backend = backend::<f64>(&probe);
        let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
        let (host, _rt) = bus.create_host(8).unwrap();
        let cancel = CancellationToken::default();
        let prepared = backend
            .prepare_with_native(request(&project, &host), &cancel, &native)
            .unwrap();
        let owner = attach(&project, prepared, cancel);
        owner.activate().unwrap();
        wait_until(|| native.probe.started.load(Ordering::Acquire) == 1);
        if faults.wait {
            wait_until(|| matches!(owner.status(), OwnerStatus::Failed(_)));
        } else {
            wait_until(|| owner.timeline().is_some_and(|t| t.frame >= 256));
        }
        if !faults.wait {
            wait_until(|| probe.activated.load(Ordering::Acquire) == 1);
        }
        owner.cancel();
        let returned = owner.stop_and_join();
        let expected = if faults.drop {
            Some(BackendError::WorkerPanicked)
        } else if faults.release {
            Some(native_error("release"))
        } else if faults.stop {
            Some(native_error("stop"))
        } else if faults.wait {
            Some(native_error("wait"))
        } else {
            None
        };
        assert_eq!(returned.error, expected);
        let can_recover = faults.recover && !faults.stop && !faults.release && !faults.drop;
        assert_eq!(backend.poll_resource().is_some(), can_recover);
        assert_eq!(probe.clock_prepared.load(Ordering::Acquire), 1);
        assert_eq!(native.probe.master_groups.load(Ordering::Acquire), 0);
        assert_eq!(native.probe.stopped.load(Ordering::Acquire), 1);
        assert_eq!(native.probe.released.load(Ordering::Acquire), 1);
        assert_eq!(native.probe.dropped.load(Ordering::Acquire), 1);
        drop(returned.engine);
        assert_sessions_joined(
            &probe,
            if faults.wait {
                probe.prepared.load(Ordering::Acquire)
            } else {
                1
            },
        );
    }
}

#[test]
fn capture_only_project_runs_on_the_virtual_clock_without_a_provider() {
    let mut project = virtual_project(2, 48_000);
    replace_with_physical_capture(&mut project);
    // Drop the virtual microphone sink: a capture-only project with no
    // outputs at all, paced purely by the QPC fallback clock.
    let sink = *project.nodes.keys().last().unwrap();
    project.nodes.remove(&sink);
    project.graph.remove_node(sink).unwrap();
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    // A provider is only an admission requirement for virtual endpoints, so
    // the capture-only project validates without one.
    assert_eq!(validate(&request(&project, &host)), Ok(48_000));
    let probe = Arc::new(Probe::default());
    let native = native_devices(Default::default());
    let backend = ProfessionalBackend::<f64>::new()
        .unwrap()
        .with_virtual_clock_factory(Arc::new(FakeClockFactory(probe.clone())));
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .unwrap();
    let owner = attach(&project, prepared, cancel);
    owner.activate().unwrap();
    wait_until(|| native.probe.started.load(Ordering::Acquire) == 1);
    wait_until(|| owner.timeline().is_some_and(|t| t.frame >= 256));
    owner.cancel();
    let returned = owner.stop_and_join();
    assert_eq!(returned.error, None);
    assert!(returned.engine.as_ref().unwrap().timeline() >= 256);
    assert_eq!(probe.clock_prepared.load(Ordering::Acquire), 1);
    assert_eq!(native.probe.master_groups.load(Ordering::Acquire), 0);
    assert_eq!(native.probe.stopped.load(Ordering::Acquire), 1);
    assert_eq!(native.probe.released.load(Ordering::Acquire), 1);
    assert_eq!(native.probe.dropped.load(Ordering::Acquire), 1);
    // The capture native session is the only joined resource: no virtual
    // boundary sessions exist to prepare.
    assert_sessions_joined(&probe, 0);
}

#[test]
fn empty_project_runs_on_the_virtual_clock_without_native_devices() {
    let mut project = EngineProject::default();
    project.processing.engine.processing_sr = 48_000.0;
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    assert_eq!(validate(&request(&project, &host)), Ok(48_000));
    let probe = Arc::new(Probe::default());
    let native = native_devices(Default::default());
    let backend = ProfessionalBackend::<f64>::new()
        .unwrap()
        .with_virtual_clock_factory(Arc::new(FakeClockFactory(probe.clone())));
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .unwrap();
    assert_eq!(native.probe.opened.load(Ordering::Acquire), 0);
    let owner = attach(&project, prepared, cancel);
    owner.activate().unwrap();
    wait_until(|| owner.timeline().is_some_and(|t| t.frame >= 256));
    owner.cancel();
    let returned = owner.stop_and_join();
    assert_eq!(returned.error, None);
    assert!(returned.engine.as_ref().unwrap().timeline() >= 256);
    assert_eq!(probe.clock_prepared.load(Ordering::Acquire), 1);
    assert_eq!(native.probe.opened.load(Ordering::Acquire), 0);
    assert_sessions_joined(&probe, 0);
}

#[test]
fn physical_master_allows_removing_the_virtual_microphone_at_a_plan_swap() {
    let mut project = virtual_project(2, 48_000);
    let virtual_sink = *project.nodes.keys().last().unwrap();
    add_physical_output(&mut project, 2);
    let probe = Arc::new(Probe::default());
    let native = native_devices(Default::default());
    let backend = backend::<f32>(&probe);
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let prepared = backend
        .prepare_with_native(
            request(&project, &host),
            &CancellationToken::default(),
            &native,
        )
        .unwrap();
    let mut compiled = compile(
        &project.graph,
        prepared.bindings,
        project.processing.compile_config(1, 1),
    )
    .unwrap();
    let mut plans = compiled.engine.enable_plan_switching(2).unwrap();
    let basis = compiled.engine.plan_snapshot();
    let owner = prepared
        .transport
        .unwrap()
        .attach(
            compiled.engine,
            &compiled.bindings,
            CancellationToken::default(),
        )
        .unwrap_or_else(|failure| panic!("{}", failure.error));
    let mut returned = owner.stop_and_join();
    assert_eq!(returned.error, None);
    project.graph.remove_node(virtual_sink).unwrap();
    project.nodes.remove(&virtual_sink);
    let reuse: Vec<_> = project
        .nodes
        .keys()
        .map(|&node| (node, compiled.bindings.node(node).unwrap()))
        .collect();
    let update = compile_update::<f32>(
        &project.graph,
        NodeBindings::new(),
        project.processing.compile_config(2, 1),
        &basis,
        &reuse,
        None,
    )
    .unwrap();
    plans
        .publish(update.plan)
        .unwrap_or_else(|_| panic!("publish candidate"));
    returned.engine.as_mut().unwrap().render(64).unwrap();
    assert_eq!(
        plans.active_revision(),
        2,
        "VAD is not a transport-owned sink"
    );
    assert!(plans.poll_retired().is_some());
    drop(returned);
}

#[test]
fn unchanged_virtual_io_update_reuses_bindings_without_new_sessions_or_clock() {
    let project = virtual_project(1, 96_000);
    let probe = Arc::new(Probe::default());
    let backend = backend::<f64>(&probe);
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let reuse: Vec<_> = project
        .nodes
        .keys()
        .enumerate()
        .map(|(index, &node)| (node, moiren_core::protocol::ProcessorId(index as u64)))
        .collect();
    let mut update = request(&project, &host);
    update.mode = PrepareMode::Update;
    update.reuse = &reuse;
    let prepared = backend
        .prepare(update, &CancellationToken::default())
        .unwrap();
    assert!(prepared.transport.is_none());
    assert!(
        project
            .nodes
            .keys()
            .all(|&node| !prepared.bindings.contains_node(node))
    );
    assert_eq!(probe.prepared.load(Ordering::Acquire), 0);
    assert_eq!(probe.clock_prepared.load(Ordering::Acquire), 0);
    let mut changed = request(&project, &host);
    changed.mode = PrepareMode::Update;
    let prepared = backend
        .prepare(changed, &CancellationToken::default())
        .unwrap();
    assert!(prepared.transport.is_none());
    assert!(
        project
            .nodes
            .keys()
            .all(|&node| prepared.bindings.contains_node(node))
    );
    assert_eq!(probe.prepared.load(Ordering::Acquire), 0);
}

#[test]
fn prepared_drop_and_cancelled_attach_do_not_start_vad_sessions() {
    for physical_master in [false, true] {
        for attach_failure in [false, true] {
            let mut project = virtual_project(2, 48_000);
            if physical_master {
                add_physical_output(&mut project, 2);
            }
            let probe = Arc::new(Probe::default());
            let backend = backend::<f32>(&probe);
            let native = native_devices(Default::default());
            let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
            let (host, _rt) = bus.create_host(8).unwrap();
            let prepared = backend
                .prepare_with_native(
                    request(&project, &host),
                    &CancellationToken::default(),
                    &native,
                )
                .unwrap();
            if attach_failure {
                let mut compiled = compile::<f32>(
                    &project.graph,
                    prepared.bindings,
                    project.processing.compile_config(1, 1),
                )
                .unwrap();
                compiled.engine.enable_plan_switching(2).unwrap();
                let cancel = CancellationToken::default();
                cancel.cancel();
                let failure = prepared
                    .transport
                    .unwrap()
                    .attach(compiled.engine, &compiled.bindings, cancel)
                    .err()
                    .expect("cancelled attach");
                assert_eq!(failure.error, BackendError::Cancelled);
            } else {
                drop(prepared);
            }
            assert_eq!(probe.activated.load(Ordering::Acquire), 0);
            assert_eq!(native.probe.started.load(Ordering::Acquire), 0);
            assert_sessions_joined(&probe, 0);
        }
    }
}

#[test]
fn virtual_clock_preparation_failure_retires_native_capture_and_virtual_resources() {
    struct FailedClock;
    impl VirtualClockFactory for FailedClock {
        fn prepare(
            &self,
            _: crate::StopSignal,
        ) -> Result<Box<dyn crate::virtual_owner::VirtualRealtimeClock>, BackendError> {
            Err(BackendError::ResourceUnavailable {
                kind: UnavailableKind::PlatformFailure,
                detail: "injected QPC preparation".into(),
            })
        }
    }
    let mut project = virtual_project(2, 88_200);
    replace_with_physical_capture(&mut project);
    let probe = Arc::new(Probe::default());
    let native = native_devices(Default::default());
    let backend = backend::<f64>(&probe).with_virtual_clock_factory(Arc::new(FailedClock));
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let result = backend.prepare_with_native(
        request(&project, &host),
        &CancellationToken::default(),
        &native,
    );
    assert!(matches!(
        result,
        Err(BackendError::ResourceUnavailable { detail, .. }) if detail.contains("QPC")
    ));
    assert_eq!(native.probe.started.load(Ordering::Acquire), 0);
    assert_eq!(native.probe.dropped.load(Ordering::Acquire), 1);
    assert_sessions_joined(&probe, 0);
}

#[test]
fn explicit_cancellation_fences_capture_follower_recovery_authorization() {
    let mut project = virtual_project(2, 48_000);
    replace_with_physical_capture(&mut project);
    let probe = Arc::new(Probe::default());
    let native = native_devices(Faults {
        wait: true,
        recover: true,
        ..Default::default()
    });
    let backend = backend::<f32>(&probe);
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .unwrap();
    let owner = attach(&project, prepared, cancel.clone());
    owner.activate().unwrap();
    wait_until(|| native.probe.dropped.load(Ordering::Acquire) == 1);
    cancel.cancel();
    let returned = owner.stop_and_join();
    assert_eq!(returned.error, Some(native_error("wait")));
    assert!(backend.poll_resource().is_none());
    assert_sessions_joined(&probe, 0);
}

#[test]
fn physical_asio_duplex_with_virtual_microphone_opens_one_native_session() {
    let mut project = virtual_project(2, 96_000);
    replace_with_physical_capture(&mut project);
    add_physical_output(&mut project, 2);
    let probe = Arc::new(Probe::default());
    let native = native_devices(Default::default());
    let backend = backend::<f64>(&probe);
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .unwrap();
    let owner = attach(&project, prepared, cancel);
    owner.activate().unwrap();
    wait_until(|| owner.timeline().is_some_and(|t| t.frame > 0));
    wait_until(|| probe.activated.load(Ordering::Acquire) == 1);
    owner.cancel();
    assert_eq!(owner.stop_and_join().error, None);
    assert_eq!(native.probe.opened.load(Ordering::Acquire), 1);
    assert_eq!(native.probe.master_groups.load(Ordering::Acquire), 1);
    assert_eq!(probe.clock_prepared.load(Ordering::Acquire), 1);
    assert_sessions_joined(&probe, 1);
}

#[test]
fn virtual_endpoints_publish_stream_observations() {
    let project = virtual_project(2, 48_000);
    let source = *project.nodes.keys().next().unwrap();
    let sink = *project.nodes.keys().last().unwrap();
    let probe = Arc::new(Probe::default());
    let native = native_devices(Default::default());
    let backend = backend::<f32>(&probe);
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .unwrap();
    let owner = attach(&project, prepared, cancel);
    owner.activate().unwrap();
    wait_until(|| owner.status() == OwnerStatus::Running);
    wait_until(|| {
        backend
            .observations()
            .snapshot()
            .is_some_and(|s| s.streams.len() == 2 && s.streams.iter().all(|s| !s.absent))
    });
    let snapshot = backend.observations().snapshot().unwrap();
    assert_eq!(snapshot.owner_generation, 7);
    assert!(snapshot.running);
    let by_node = |node: NodeId| {
        snapshot
            .streams
            .iter()
            .find(|stream| stream.node == node)
            .unwrap_or_else(|| panic!("missing observation for {node:?}"))
    };
    let playback = by_node(source);
    assert!(playback.input);
    assert!(!playback.master);
    assert_eq!(playback.actual.sample_rate, crate::NATIVE_SAMPLE_RATE);
    assert_eq!(playback.actual.channels, 2);
    assert_eq!(playback.actual.buffer_frames, 0);
    let microphone = by_node(sink);
    assert!(!microphone.input);
    assert!(!microphone.master);
    assert_eq!(microphone.actual.channels, 2);
    owner.cancel();
    assert_eq!(owner.stop_and_join().error, None);
    assert!(backend.observations().snapshot().is_none());
}

#[test]
fn mono_virtual_boundaries_can_follow_a_stereo_physical_master() {
    let mut project = virtual_project(1, 88_200);
    add_physical_output(&mut project, 2);
    let probe = Arc::new(Probe::default());
    let native = native_devices(Default::default());
    let backend = backend::<f32>(&probe);
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .unwrap();
    let owner = attach(&project, prepared, cancel);
    owner.activate().unwrap();
    wait_until(|| owner.timeline().is_some_and(|t| t.frame >= 512));
    wait_until(|| probe.activated.load(Ordering::Acquire) == 2);
    owner.cancel();
    assert_eq!(owner.stop_and_join().error, None);
    assert_eq!(probe.clock_prepared.load(Ordering::Acquire), 1);
    assert_sessions_joined(&probe, 2);
}

/// A stereo chain over the given endpoints: capture on `capture_endpoint`,
/// master render on `sink_endpoint`. Returns (source, sink).
fn absent_stream_project(
    capture_endpoint: &str,
    sink_endpoint: &str,
) -> (EngineProject, NodeId, NodeId) {
    let mut project = EngineProject::default();
    project.processing.engine.processing_sr = 96_000.0;
    let source = project.graph.create_node(NodeKind::Source, 2).unwrap();
    let sink = project.graph.create_node(NodeKind::Sink, 2).unwrap();
    project
        .graph
        .connect(
            project.graph.get_node(source).unwrap().outputs()[0].id(),
            project.graph.get_node(sink).unwrap().inputs()[0].id(),
            Default::default(),
        )
        .unwrap();
    project.nodes.insert(
        source,
        NodeConfig::Input(InputConfig {
            source: InputSource::Physical(endpoint(capture_endpoint)),
            channels: 2,
            device: physical_device(ClockRole::Follower),
        }),
    );
    project.nodes.insert(
        sink,
        NodeConfig::Output(OutputConfig {
            target: OutputTarget::Physical(endpoint(sink_endpoint)),
            channels: 2,
            device: physical_device(ClockRole::Master),
        }),
    );
    (project, source, sink)
}

/// The same duplex shape on WASAPI devices: two distinct endpoints resolve
/// to two independent groups (the ASIO variant is single-session by
/// validation), which is the layout the concurrent open wave exercises.
fn wasapi_stream_project(
    capture_endpoint: &str,
    sink_endpoint: &str,
) -> (EngineProject, NodeId, NodeId) {
    let mut project = EngineProject::default();
    project.processing.engine.processing_sr = 96_000.0;
    let source = project.graph.create_node(NodeKind::Source, 2).unwrap();
    let sink = project.graph.create_node(NodeKind::Sink, 2).unwrap();
    project
        .graph
        .connect(
            project.graph.get_node(source).unwrap().outputs()[0].id(),
            project.graph.get_node(sink).unwrap().inputs()[0].id(),
            Default::default(),
        )
        .unwrap();
    let follower = DeviceOptions {
        backend: AudioBackend::Wasapi,
        hardware_sample_rate: Some(96_000),
        ..physical_device(ClockRole::Follower)
    };
    let master = DeviceOptions {
        backend: AudioBackend::Wasapi,
        hardware_sample_rate: Some(96_000),
        ..physical_device(ClockRole::Master)
    };
    project.nodes.insert(
        source,
        NodeConfig::Input(InputConfig {
            source: InputSource::Physical(endpoint(capture_endpoint)),
            channels: 2,
            device: follower,
        }),
    );
    project.nodes.insert(
        sink,
        NodeConfig::Output(OutputConfig {
            target: OutputTarget::Physical(endpoint(sink_endpoint)),
            channels: 2,
            device: master,
        }),
    );
    (project, source, sink)
}

#[test]
fn concurrent_open_failures_keep_the_graph_running_and_report_both_requests() {
    struct RejectStreams;
    impl NativeDevices for RejectStreams {
        fn resolve(
            &self,
            selector: &EndpointSelector,
            device: DeviceOptions,
            input: bool,
        ) -> Result<Resolved, BackendError> {
            native_devices(Faults::default()).resolve(selector, device, input)
        }

        fn factory(&self, group: &Group, _: u32) -> Result<StreamFactory, BackendError> {
            let error = if group.input.is_some() {
                BackendError::ExclusiveFormatUnsupported {
                    sample_rate: 96_000,
                }
            } else {
                BackendError::ExclusiveBufferBelowMinimum {
                    requested_frames: 128,
                    minimum_frames: 288,
                    sample_rate: 96_000,
                    next_preset: Some(512),
                }
            };
            Ok(Box::new(move || Err(error.clone())))
        }
    }
    let (project, source, sink) = wasapi_stream_project("input", "output");
    let backend = ProfessionalBackend::<f64>::new().unwrap();
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let result = backend.prepare_with_native(
        request(&project, &host),
        &CancellationToken::default(),
        &RejectStreams,
    );
    let prepared = result.expect("native device errors must not prevent preparation");
    let owner = attach(&project, prepared, CancellationToken::default());
    owner.activate().unwrap();
    wait_until(|| {
        owner.status() == OwnerStatus::Running && owner.timeline().is_some_and(|t| t.frame > 0)
    });
    let snapshot = backend.observations().snapshot().unwrap();
    assert!(snapshot.running);
    assert_eq!(snapshot.streams.len(), 2);
    assert!(snapshot.streams.iter().all(|stream| stream.absent));
    let input = snapshot
        .streams
        .iter()
        .find(|stream| stream.node == source)
        .unwrap();
    assert!(input.input);
    assert_eq!(input.endpoint, StreamEndpoint::Physical("input".into()));
    assert_eq!(input.requested.hardware_sample_rate, Some(96_000));
    assert!(matches!(
        input.open_error,
        Some(BackendError::ExclusiveFormatUnsupported { .. })
    ));
    let output = snapshot
        .streams
        .iter()
        .find(|stream| stream.node == sink)
        .unwrap();
    assert!(!output.input && !output.master);
    assert_eq!(output.endpoint, StreamEndpoint::Physical("output".into()));
    assert_eq!(output.requested.period_frames, Some(128));
    assert!(matches!(
        output.open_error,
        Some(BackendError::ExclusiveBufferBelowMinimum {
            minimum_frames: 288,
            ..
        })
    ));
    assert_eq!(owner.stop_and_join().error, None);
}

#[test]
fn invalid_device_period_does_not_stop_a_healthy_master() {
    let (mut project, source, sink) = wasapi_stream_project("input", "output");
    let NodeConfig::Input(input) = project.nodes.get_mut(&source).unwrap() else {
        unreachable!()
    };
    input.device.period_frames = Some(129);
    let native = native_devices(Faults::default());
    let backend = ProfessionalBackend::<f64>::new().unwrap();
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .unwrap();
    let owner = attach(&project, prepared, cancel);
    owner.activate().unwrap();
    wait_until(|| {
        owner.status() == OwnerStatus::Running && native.probe.written.load(Ordering::Acquire) > 0
    });
    let streams = backend.observations().snapshot().unwrap().streams;
    assert!(
        streams
            .iter()
            .any(|stream| stream.node == source && stream.absent && stream.open_error.is_some())
    );
    assert!(
        streams
            .iter()
            .any(|stream| stream.node == sink && stream.master && !stream.absent)
    );
    assert_eq!(native.probe.opened.load(Ordering::Acquire), 1);
    assert_eq!(
        native.probe.marker_frames.load(Ordering::Acquire),
        0,
        "failed capture must supply silence"
    );
    assert_eq!(owner.stop_and_join().error, None);
}

#[test]
fn failed_native_start_switches_to_qpc_without_stopping_the_graph() {
    let mut project = virtual_project(2, 88_200);
    let output = add_physical_output(&mut project, 2);
    let probe = Arc::new(Probe::default());
    let backend = backend::<f32>(&probe);
    let native = native_devices(Faults {
        start: true,
        ..Default::default()
    });
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .unwrap();
    let owner = attach(&project, prepared, cancel);
    owner.activate().unwrap();
    wait_until(|| {
        owner.status() == OwnerStatus::Running && owner.timeline().is_some_and(|t| t.frame > 0)
    });
    let streams = backend.observations().snapshot().unwrap().streams;
    let stream = streams.iter().find(|stream| stream.node == output).unwrap();
    assert!(stream.absent);
    assert_eq!(stream.open_error, Some(native_error("start")));
    assert_eq!(native.probe.started.load(Ordering::Acquire), 0);
    assert_eq!(owner.stop_and_join().error, None);
}

#[test]
fn absent_capture_prepares_a_silent_null_stream() {
    // A missing device keeps its graph binding: the source binds constant
    // silence instead of failing the session, the observation carries the
    // absence, and only the present endpoint opens a native session
    // (audit 2026-11-11 AS-3: the graph never loses topology).
    let (project, source, sink) = absent_stream_project("{missing-input}", "native");
    let native = native_devices_absent(Default::default(), vec!["{missing-input}".into()]);
    let backend = ProfessionalBackend::<f64>::new().unwrap();
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .expect("an absent endpoint prepares as a null stream");
    let owner = attach(&project, prepared, cancel);
    owner.activate().unwrap();
    wait_until(|| native.probe.started.load(Ordering::Acquire) == 1);
    let streams = &backend.observations().snapshot().unwrap().streams;
    let absent: Vec<_> = streams.iter().filter(|stream| stream.absent).collect();
    assert_eq!(absent.len(), 1, "only the missing endpoint is absent");
    assert_eq!(absent[0].node, source);
    assert_eq!(
        absent[0].endpoint,
        StreamEndpoint::Physical("{missing-input}".into())
    );
    assert_eq!(absent[0].actual.buffer_frames, 0);
    assert!(
        streams
            .iter()
            .any(|stream| stream.node == sink && !stream.absent),
        "the present sink observes normally"
    );
    // Only the present sink opened a native session.
    assert_eq!(native.probe.opened.load(Ordering::Acquire), 1);
    owner.cancel();
    assert_eq!(owner.stop_and_join().error, None);
}

#[test]
fn missing_process_binds_silence_while_other_routes_activate() {
    assert_missing_process_binds_silence(CaptureIntent::PassiveTap, None, u32::MAX, 1);
}

#[test]
fn routed_process_with_buffer_request_prepares_as_silence_when_absent() {
    assert_missing_process_binds_silence(CaptureIntent::RoutedInput, Some(2048), u32::MAX, 1);
}

#[test]
fn recycled_process_id_is_absent_even_if_its_new_owner_would_be_a_feedback_target() {
    let pid = std::process::id();
    let live = crate::win32_raii::Process::open(pid).unwrap().identity;
    assert_missing_process_binds_silence(
        CaptureIntent::PassiveTap,
        None,
        pid,
        live.creation_time_100ns - 1,
    );
}

#[test]
fn process_device_invalidation_does_not_fail_its_auxiliary_owner() {
    use crate::capture::CaptureError;
    use windows::Win32::Media::Audio::AUDCLNT_E_DEVICE_INVALIDATED;

    let error = CaptureError::Api {
        stage: "Start(capture)",
        hresult: AUDCLNT_E_DEVICE_INVALIDATED.0,
    };
    let mut owner = process_owner_with_result(move || Err(error));
    assert_eq!(owner.status(), OwnerStatus::Running);
    let session = owner.capture.as_ref().unwrap();
    assert!(session.unavailable_flag().load(Ordering::Acquire));
    assert_eq!(session.outcome(), Some(Err(error)));
    assert_eq!(owner.join(Instant::now()), Ok(()));
}

#[test]
fn process_invalid_packet_and_worker_panic_remain_owner_failures() {
    use crate::capture::CaptureError;

    let mut owner = process_owner_with_result(|| Err(CaptureError::InvalidPacket));
    let invalid_packet = BackendError::Failed(CaptureError::InvalidPacket.to_string());
    assert_eq!(owner.status(), OwnerStatus::Failed(invalid_packet.clone()));
    assert_eq!(owner.join(Instant::now()), Err(invalid_packet));

    let mut owner = process_owner_with_result(|| panic!("injected capture worker panic"));
    assert_eq!(
        owner.status(),
        OwnerStatus::Failed(BackendError::WorkerPanicked)
    );
    assert_eq!(
        owner.join(Instant::now()),
        Err(BackendError::WorkerPanicked)
    );
}

fn process_owner_with_result(
    finish: impl FnOnce() -> crate::capture::wasapi::CaptureOutcome + Send + 'static,
) -> ProcessOwner {
    use crate::capture::{
        CaptureReport, CaptureSource,
        wasapi::{Startup, start_owner},
    };

    let stop = crate::StopSignal::new().unwrap();
    let gate = crate::ActivationGate::new(stop.clone()).unwrap();
    let worker_gate = gate.clone();
    let prepared = start_owner(stop.clone(), move |_, startup, _| {
        let (_ingress, source, observer) =
            crate::clock_bridge::capture_bridge(Default::default()).unwrap();
        startup
            .send(Ok(Startup {
                source,
                observer,
                sample_rate: 48_000,
                channels: 2,
                buffer_frames: Some(256),
            }))
            .unwrap();
        assert_eq!(worker_gate.wait().unwrap(), crate::Activation::Start);
        let report = CaptureReport::new(
            CaptureSource::ProcessLoopback,
            crate::SessionDuration::UntilStopped,
        );
        (report, finish())
    })
    .unwrap();
    let owner = ProcessOwner {
        capture: Some(prepared.session),
        gate,
        stop,
    };
    owner.activate().unwrap();
    wait_until(|| owner.capture.as_ref().unwrap().is_finished());
    owner
}

fn assert_missing_process_binds_silence(
    intent: CaptureIntent,
    period_frames: Option<usize>,
    pid: u32,
    creation_time_100ns: u64,
) {
    let (mut project, healthy_source, sink) = wasapi_stream_project("native-input", "native");
    let process = project.graph.create_node(NodeKind::Source, 2).unwrap();
    project.nodes.insert(
        process,
        NodeConfig::Input(InputConfig {
            source: InputSource::Application {
                executable: format!("moiren:process:{pid}:{creation_time_100ns}"),
                intent,
            },
            channels: 2,
            device: DeviceOptions {
                period_frames,
                ..DeviceOptions::default()
            },
        }),
    );
    let native = native_devices(Default::default());
    let backend = ProfessionalBackend::<f64>::new().unwrap();
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .expect("an exited process prepares as silence");
    let owner = attach(&project, prepared, cancel);
    owner.activate().unwrap();
    wait_until(|| matches!(owner.status(), OwnerStatus::Running));
    let streams = &backend.observations().snapshot().unwrap().streams;
    let process = streams
        .iter()
        .find(|stream| stream.node == process)
        .unwrap();
    assert!(process.absent);
    assert_eq!(
        process.endpoint,
        StreamEndpoint::Application {
            pid,
            creation_time_100ns
        }
    );
    assert_eq!(process.requested.period_frames, period_frames);
    assert_eq!(process.actual_buffer_frames(), None);
    for node in [healthy_source, sink] {
        assert!(
            streams
                .iter()
                .any(|stream| stream.node == node && !stream.absent)
        );
    }
    assert_eq!(native.probe.opened.load(Ordering::Acquire), 2);
    owner.cancel();
    assert_eq!(owner.stop_and_join().error, None);
}

#[test]
fn an_absent_master_output_degrades_to_the_virtual_clock() {
    // The only output's device is gone: the project still prepares and
    // runs, paced by the QPC fallback clock, with a discard sink bound to
    // the missing node and the present capture keeping its worker.
    let (project, _source, sink) = absent_stream_project("native", "{missing-output}");
    let probe = Arc::new(Probe::default());
    let native = native_devices_absent(Default::default(), vec!["{missing-output}".into()]);
    let backend = ProfessionalBackend::<f64>::new()
        .unwrap()
        .with_virtual_clock_factory(Arc::new(FakeClockFactory(probe.clone())));
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .expect("an absent master degrades to the virtual clock");
    assert_eq!(native.probe.opened.load(Ordering::Acquire), 1);
    let owner = attach(&project, prepared, cancel);
    owner.activate().unwrap();
    wait_until(|| owner.timeline().is_some_and(|t| t.frame >= 256));
    let streams = &backend.observations().snapshot().unwrap().streams;
    assert_eq!(
        streams.iter().filter(|stream| stream.absent).count(),
        1,
        "the absent output is the only absent stream"
    );
    assert!(
        streams
            .iter()
            .any(|stream| stream.node == sink && stream.absent)
    );
    owner.cancel();
    assert_eq!(owner.stop_and_join().error, None);
    assert_eq!(probe.clock_prepared.load(Ordering::Acquire), 1);
}

#[test]
fn device_lost_during_open_uses_the_same_fallback_as_a_missing_endpoint() {
    for (missing, drops_master) in [("{input}", false), ("{output}", true)] {
        let (project, source, sink) = wasapi_stream_project("{input}", "{output}");
        let missing_node = if drops_master { sink } else { source };
        let native = FakeNativeDevices {
            absent_on_open: vec![missing.into()],
            ..native_devices(Default::default())
        };
        let backend = backend::<f64>(&Arc::new(Probe::default()));
        let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
        let (host, _rt) = bus.create_host(8).unwrap();
        let cancel = CancellationToken::default();
        let prepared = backend
            .prepare_with_native(request(&project, &host), &cancel, &native)
            .expect("device loss during open must not block the graph");
        let owner = attach(&project, prepared, cancel);
        owner.activate().unwrap();
        wait_until(|| {
            owner.status() == OwnerStatus::Running
                && owner.timeline().is_some_and(|timeline| timeline.frame > 0)
        });
        let snapshot = backend.observations().snapshot().unwrap();
        let stream = snapshot
            .streams
            .iter()
            .find(|s| s.node == missing_node)
            .unwrap();
        assert!(stream.absent);
        assert!(!stream.master);
        assert_eq!(stream.actual_buffer_frames(), None);
        assert_eq!(stream.queued_boundary, None);
        assert_eq!(native.probe.started.load(Ordering::Acquire), 1);
        owner.cancel();
        assert_eq!(owner.stop_and_join().error, None);
    }
}

fn two_physical_outputs() -> (EngineProject, NodeId, NodeId) {
    let (mut project, source, master) = wasapi_stream_project("{input}", "{master}");
    let follower = project.graph.create_node(NodeKind::Sink, 2).unwrap();
    project
        .graph
        .connect(
            project.graph.get_node(source).unwrap().outputs()[0].id(),
            project.graph.get_node(follower).unwrap().inputs()[0].id(),
            Default::default(),
        )
        .unwrap();
    let NodeConfig::Output(master_config) = &project.nodes[&master] else {
        unreachable!();
    };
    let mut follower_config = master_config.clone();
    follower_config.device.clock_role = ClockRole::Follower;
    follower_config.target = OutputTarget::Physical(endpoint("{follower}"));
    project
        .nodes
        .insert(follower, NodeConfig::Output(follower_config));
    (project, master, follower)
}

#[test]
fn qpc_fallback_keeps_a_present_physical_output_running() {
    let (project, master, follower) = two_physical_outputs();
    let native = native_devices_absent(Default::default(), vec!["{master}".into()]);
    let probe = Arc::new(Probe::default());
    let backend = backend::<f64>(&probe);
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .expect("the active follower must admit QPC fallback");
    let owner = attach(&project, prepared, cancel);
    owner.activate().unwrap();
    wait_until(|| {
        owner.status() == OwnerStatus::Running
            && owner.timeline().is_some_and(|timeline| timeline.frame > 0)
    });
    let snapshot = backend.observations().snapshot().unwrap();
    assert!(
        snapshot
            .streams
            .iter()
            .any(|s| s.node == master && s.absent)
    );
    assert!(
        snapshot
            .streams
            .iter()
            .any(|s| s.node == follower && !s.absent && !s.master)
    );
    assert_eq!(probe.clock_prepared.load(Ordering::Acquire), 1);
    assert_eq!(native.probe.started.load(Ordering::Acquire), 2);
    owner.cancel();
    assert_eq!(owner.stop_and_join().error, None);
}

#[test]
fn a_returning_absent_endpoint_publishes_a_resource_event() {
    // When the return probe finds the device again, poll_resource emits the
    // event that drives the supervisor's stop-and-reprepare upgrade from
    // the null stream to the real device.
    let (project, source, _sink) = absent_stream_project("{missing-input}", "native");
    let native = native_devices_absent(Default::default(), vec!["{missing-input}".into()]);
    let backend = ProfessionalBackend::<f64>::new()
        .unwrap()
        .with_absence_probe(Arc::new(|_| Some("{returned}".into())));
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .unwrap();
    // The prepared transport is dropped without attaching; the absence watch
    // is a backend-level concern.
    drop(prepared);
    // The probe sweep runs off-thread (audit X9): the first poll spawns it,
    // a later poll harvests its event.
    let event = poll_resource_settled(&backend, Duration::from_millis(500))
        .expect("the returning device emits an event");
    assert_eq!(event.node, source);
    assert_eq!(event.configuration, project.nodes[&source]);
    assert!(event.available);
    assert!(
        poll_resource_settled(&backend, Duration::from_millis(200)).is_none(),
        "the entry released with its event"
    );
}

// ---------------------------------------------------------------------------
// Bounded opens, abandonment, and the stuck-endpoint degradation (issue #105)
// ---------------------------------------------------------------------------

use std::time::{Duration, Instant};

/// The absence re-plug tests shorten the production one-second probe interval
/// so their transitions are observed by deadline polling.
const TEST_ABSENCE_PROBE_INTERVAL: Duration = Duration::from_millis(20);

/// Poll `poll_resource` until the absence sweep settles: the event if one
/// was harvested, or `None` once the timeout passes with no verdict. The
/// fast test probes settle in milliseconds; the timeout only guards a
/// wedged sweep, which the watch itself abandons at its deadline.
fn poll_resource_settled(
    backend: &ProfessionalBackend<f64>,
    timeout: Duration,
) -> Option<moiren_engine::host::ResourceEvent> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(event) = backend.poll_resource() {
            return Some(event);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wedged_output_backend() -> ProfessionalBackend<f64> {
    ProfessionalBackend::<f64>::new()
        .unwrap()
        .with_open_timeout(Duration::from_millis(200))
        .with_virtual_clock_factory(Arc::new(FakeClockFactory(Arc::default())))
}

#[test]
fn a_timed_out_open_degrades_to_a_null_stream_and_runs_the_rest() {
    // D2: the wedged master output prepares as a discard-sink null stream,
    // the session starts on the QPC fallback clock with the healthy capture
    // worker live, and the transport stays fully usable.
    let (project, source, sink) = wasapi_stream_project("native", "{wedged-output}");
    let (native, gate) = native_devices_hanging(Faults::default(), vec!["{wedged-output}".into()]);
    let backend = wedged_output_backend();
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let started = Instant::now();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .expect("a wedged open prepares as a null stream");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "prepare must respect the open deadline"
    );
    let owner = attach(&project, prepared, cancel);
    owner.activate().unwrap();
    wait_until(|| owner.timeline().is_some_and(|t| t.frame >= 256));
    let streams = &backend.observations().snapshot().unwrap().streams;
    let wedged = streams
        .iter()
        .find(|stream| stream.node == sink)
        .expect("wedged sink keeps its observation");
    assert!(wedged.absent);
    assert_eq!(
        wedged.endpoint,
        StreamEndpoint::Physical("{wedged-output}".into())
    );
    assert_eq!(wedged.actual.buffer_frames, 0);
    assert_eq!(native.probe.started.load(Ordering::Acquire), 1);
    assert!(
        streams
            .iter()
            .any(|stream| stream.node == source && !stream.absent),
        "the healthy capture prepares normally"
    );
    owner.cancel();
    assert_eq!(owner.stop_and_join().error, None);
    gate.open();
}

#[test]
fn a_late_open_success_self_cleans_without_activation_or_failure() {
    // The abandoned worker's OS call finally returns: the fence keeps it out
    // of the run loop, its stream unwinds on its own thread, and the shared
    // run state never records a failure.
    let (project, _source, _sink) = wasapi_stream_project("native", "{wedged-output}");
    let (native, gate) = native_devices_hanging(Faults::default(), vec!["{wedged-output}".into()]);
    let backend = wedged_output_backend();
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .unwrap();
    // The settled capture stream drops with the unattached transport; the
    // abandoned wedged stream drops on its own thread once the gate opens.
    drop(prepared);
    wait_until(|| native.probe.dropped.load(Ordering::Acquire) == 1);
    gate.open();
    wait_until(|| native.probe.dropped.load(Ordering::Acquire) == 2);
    assert_eq!(native.probe.started.load(Ordering::Acquire), 0);
}

#[test]
fn cancellation_during_a_hanging_open_returns_promptly() {
    // Stop/graph edits/app exit cancel the prepare while an open hangs: the
    // wait must return immediately instead of joining the blocked worker.
    let (project, _source, _sink) = wasapi_stream_project("native", "{wedged-output}");
    let (native, gate) = native_devices_hanging(Faults::default(), vec!["{wedged-output}".into()]);
    let backend = wedged_output_backend();
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let cancel_timer = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        cancel_timer.cancel();
    });
    let started = Instant::now();
    let result = backend.prepare_with_native(request(&project, &host), &cancel, &native);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "cancel must not wait for the wedged open"
    );
    assert_eq!(result.err(), Some(BackendError::Cancelled));
    gate.open();
}

#[test]
fn stuck_endpoints_skip_reopens_until_the_device_is_seen_missing() {
    // D3: within one backend instance (one applied session) a timed-out
    // endpoint is not re-opened on re-prepare and the absence watch does not
    // report it back while it still enumerates; observing it missing clears
    // the verdict, and the next sighting emits the recovery event so the
    // following prepare opens the real stream again.
    let (project, _source, sink) = wasapi_stream_project("native", "{wedged-output}");
    let (native, gate) = native_devices_hanging(Faults::default(), vec!["{wedged-output}".into()]);
    let mut backend = ProfessionalBackend::<f64>::new()
        .unwrap()
        .with_open_timeout(Duration::from_millis(600));
    backend
        .absence
        .set_probe_interval(TEST_ABSENCE_PROBE_INTERVAL);
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    // First prepare: the healthy capture opens, the wedged master times out
    // (both factory invocations are counted; the wedged one was abandoned).
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .expect("the timed-out master prepares as a null stream");
    drop(prepared);
    gate.open();
    wait_until(|| native.probe.dropped.load(Ordering::Acquire) == 2);
    assert_eq!(native.probe.opened.load(Ordering::Acquire), 2);

    // Re-prepare with the same backend: the stuck endpoint is skipped — no
    // second open attempt, so no second bounded hang.
    let started = Instant::now();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .expect("the stuck endpoint prepares as a null stream again");
    assert!(
        started.elapsed() < Duration::from_millis(300),
        "the stuck endpoint must not re-open (a re-open would hang the full deadline)"
    );
    drop(prepared);
    assert_eq!(
        native.probe.opened.load(Ordering::Acquire),
        3,
        "only the healthy capture opened again"
    );

    // The device still enumerates: the watch must not report it back.
    let present = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let probe_present = present.clone();
    let backend = backend.with_absence_probe(Arc::new(move |_| {
        probe_present
            .load(Ordering::Acquire)
            .then(|| "{wedged-output}".to_owned())
    }));
    assert!(
        poll_resource_settled(&backend, Duration::from_millis(500)).is_none(),
        "a stuck endpoint that still enumerates has not returned"
    );

    // Re-plug cycle: missing once clears the verdict, present again emits
    // the recovery event for the wedged node. The shortened test interval is
    // observed by the deadline poll rather than waited out with a fixed sleep.
    present.store(false, Ordering::Release);
    assert!(
        poll_resource_settled(&backend, Duration::from_millis(500)).is_none(),
        "the missing observation clears the stuck verdict without an event"
    );
    present.store(true, Ordering::Release);
    let event = poll_resource_settled(&backend, Duration::from_secs(1))
        .expect("the re-plugged endpoint reports its return");
    assert_eq!(event.node, sink);
    assert_eq!(event.configuration, project.nodes[&sink]);
    assert!(event.available);

    // The recovery re-prepare opens the real stream: the gate is open, so
    // the open settles and both groups run natively.
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .expect("the recovered endpoint opens for real");
    assert_eq!(
        native.probe.opened.load(Ordering::Acquire),
        5,
        "the cleared endpoint is opened again"
    );
    let owner = attach(&project, prepared, cancel);
    owner.activate().unwrap();
    wait_until(|| native.probe.started.load(Ordering::Acquire) == 2);
    owner.cancel();
    assert_eq!(owner.stop_and_join().error, None);
}

#[test]
fn group_opens_run_concurrently() {
    // Two groups whose opens rendezvous on a barrier: a serial wave could
    // never satisfy both inside one deadline, so success proves bounded
    // parallelism (total latency is the max, not the sum).
    let (project, _source, _sink) = wasapi_stream_project("{parallel-capture}", "{parallel-sink}");
    let native = FakeNativeDevices {
        probe: Arc::default(),
        faults: Faults::default(),
        absent: Vec::new(),
        absent_on_open: Vec::new(),
        unplug: Vec::new(),
        hang: Vec::new(),
        hang_gate: Gate::default(),
        open_barrier: Some(Arc::new(std::sync::Barrier::new(2))),
        teardown_gate: Gate::default(),
    };
    let backend = ProfessionalBackend::<f64>::new()
        .unwrap()
        .with_open_timeout(Duration::from_secs(5));
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let started = Instant::now();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .expect("both rendezvous opens settle concurrently");
    // A serial wave would park the first open on the barrier until the 5 s
    // deadline degraded both groups; the concurrent wave settles in
    // milliseconds, and both streams must open natively (not degraded).
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "a serial wave would blow the open deadline on the barrier"
    );
    assert_eq!(native.probe.opened.load(Ordering::Acquire), 2);
    let owner = attach(&project, prepared, cancel);
    owner.activate().unwrap();
    wait_until(|| native.probe.started.load(Ordering::Acquire) == 2);
    owner.cancel();
    assert_eq!(owner.stop_and_join().error, None);
}

#[test]
fn prepare_progress_counts_settled_groups_during_the_open() {
    // While one group hangs, the observations channel carries live progress:
    // total groups, how many settled, and the endpoint still opening.
    let (project, _source, _sink) = wasapi_stream_project("native", "{wedged-output}");
    let (native, gate) = native_devices_hanging(Faults::default(), vec!["{wedged-output}".into()]);
    let backend = wedged_output_backend();
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let observations = backend.observations();
    let mut progress_seen = None;
    std::thread::scope(|scope| {
        let backend = &backend;
        let native = &native;
        let host = &host;
        let project = &project;
        let cancel = &cancel;
        scope.spawn(move || {
            let prepared = backend
                .prepare_with_native(request(project, host), cancel, native)
                .unwrap();
            drop(prepared);
        });
        // The healthy capture settles quickly; the wedged output holds the
        // wave open until its deadline. Sample the live progress in between.
        let deadline = Instant::now() + Duration::from_millis(500);
        while progress_seen.is_none() && Instant::now() < deadline {
            if let Some(progress) = observations.snapshot_progress()
                && progress.groups_opened == 1
            {
                progress_seen = Some(progress);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    gate.open();
    let progress = progress_seen.expect("the open wave publishes progress");
    assert_eq!(progress.owner_generation, 7);
    assert_eq!(progress.groups_total, 2);
    assert_eq!(progress.groups_opened, 1);
    assert_eq!(progress.endpoint.as_deref(), Some("{wedged-output}"));
    assert!(observations.snapshot_progress().is_none());
}

/// A fake whose stream `stop()` (or run-loop `wait()`, per the fault flag)
/// blocks on the returned gate — the wedged driver teardown of issue #105's
/// residual.
fn native_devices_wedged_teardown(faults: Faults) -> (FakeNativeDevices, Gate) {
    let gate = Gate::default();
    (
        FakeNativeDevices {
            probe: Arc::default(),
            faults,
            absent: Vec::new(),
            absent_on_open: Vec::new(),
            unplug: Vec::new(),
            hang: Vec::new(),
            hang_gate: Gate::default(),
            open_barrier: None,
            teardown_gate: gate.clone(),
        },
        gate,
    )
}

#[test]
fn a_wedged_stream_stop_is_abandoned_and_the_engine_still_returns() {
    // The retirement path's driver release is bounded: a stream wedged in
    // stop() past the teardown deadline is fenced and abandoned — Stop
    // completes with a fault instead of parking forever — and because the
    // runtime handoff precedes stop(), the Engine still comes back.
    let (project, _source, _sink) = wasapi_stream_project("native", "{wedged-output}");
    let (native, gate) = native_devices_wedged_teardown(Faults {
        hang_stop: true,
        ..Default::default()
    });
    let backend = ProfessionalBackend::<f64>::new().unwrap();
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .unwrap();
    let owner = attach(&project, prepared, cancel);
    owner.activate().unwrap();
    wait_until(|| native.probe.started.load(Ordering::Acquire) == 2);
    wait_until(|| owner.timeline().is_some_and(|t| t.frame >= 128));
    owner.cancel();
    let started = Instant::now();
    let returned = owner.stop_and_join();
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "a wedged stop must not park the cleanup lane"
    );
    let engine = returned
        .engine
        .expect("the runtime handoff precedes stop, so the Engine returns");
    assert!(engine.timeline() >= 128);
    assert!(
        matches!(&returned.error, Some(BackendError::ResourceUnavailable { detail, .. })
            if detail.contains("teardown")),
        "the abandonment is reported as a teardown fault: {:?}",
        returned.error
    );
    // The abandoned workers unwind on their own threads once released.
    gate.open();
    wait_until(|| native.probe.dropped.load(Ordering::Acquire) == 2);
}

#[test]
fn a_wedged_run_loop_owner_is_abandoned_without_the_engine() {
    // The narrow unrecoverable window: a master wedged mid-run still holds
    // the runtime when its teardown deadline expires. Stop still completes;
    // the missing engine is reported, and the abandoned worker drops the
    // runtime on its own thread when the driver call finally returns.
    let (project, _source, _sink) = wasapi_stream_project("native", "{wedged-output}");
    let (native, gate) = native_devices_wedged_teardown(Faults {
        hang_wait: true,
        ..Default::default()
    });
    let backend = ProfessionalBackend::<f64>::new().unwrap();
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .unwrap();
    let owner = attach(&project, prepared, cancel);
    owner.activate().unwrap();
    wait_until(|| native.probe.started.load(Ordering::Acquire) == 2);
    // Both workers must be inside the wedged wait before the stop: one that
    // observes the stop flag first would unwind cleanly and hand the
    // runtime back, which is the healthy path, not the one under test.
    wait_until(|| gate.entered() == 2);
    owner.cancel();
    let started = Instant::now();
    let returned = owner.stop_and_join();
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "a wedged run loop must not park the cleanup lane"
    );
    assert!(
        returned.engine.is_none(),
        "a master wedged mid-run cannot hand the runtime back"
    );
    assert!(returned.error.is_some());
    // Releasing the wedge lets the abandoned worker unwind — the runtime is
    // dropped there, nothing revives into shared state.
    gate.open();
    wait_until(|| native.probe.dropped.load(Ordering::Acquire) == 2);
    assert!(
        backend.poll_resource().is_none(),
        "an abandoned worker never spends a recovery ticket"
    );
}

// ---------------------------------------------------------------------------
// Runtime unplug: a running stream that dies of device removal degrades its
// endpoint to a null stream and upgrades it on the re-plug (issue #105)
// ---------------------------------------------------------------------------

/// A presence probe the test flips like a physical re-plug: `true` resolves
/// the endpoint to its native id, `false` reports it missing.
fn presence_probe(endpoint: &str, present: &Arc<std::sync::atomic::AtomicBool>) -> AbsenceProbe {
    let endpoint = endpoint.to_owned();
    let present = present.clone();
    Arc::new(move |_| present.load(Ordering::Acquire).then(|| endpoint.clone()))
}

#[test]
fn a_runtime_unplug_degrades_to_a_null_stream_and_upgrades_on_return() {
    // The capture device fails while it still enumerates. The master and
    // timeline continue until a confirmed return triggers re-prepare.
    let (project, source, sink) = wasapi_stream_project("{yanked-input}", "{sink}");
    let (mut native, teardown) = native_devices_wedged_teardown(Faults {
        hang_stop: true,
        ..Default::default()
    });
    native.unplug.push("{yanked-input}".into());
    let present = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let mut backend = ProfessionalBackend::<f64>::new()
        .unwrap()
        .with_absence_probe(presence_probe("{yanked-input}", &present));
    backend
        .absence
        .set_probe_interval(TEST_ABSENCE_PROBE_INTERVAL);
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .unwrap();
    let owner = attach(&project, prepared, cancel.clone());
    owner.activate().unwrap();
    wait_until(|| teardown.entered() == 1);
    wait_until(|| {
        let status = owner.status();
        assert!(!matches!(status, OwnerStatus::Failed(_)), "{status:?}");
        status == OwnerStatus::Running
            && owner.timeline().is_some_and(|timeline| timeline.frame > 0)
    });
    assert_eq!(native.probe.opened.load(Ordering::Acquire), 2);
    assert_eq!(native.probe.dropped.load(Ordering::Acquire), 0);
    let before = owner.timeline().unwrap();
    let streams = &backend.observations().snapshot().unwrap().streams;
    let degraded = streams
        .iter()
        .find(|stream| stream.node == source)
        .expect("the degraded endpoint keeps its observation");
    assert!(degraded.absent);
    assert_eq!(degraded.actual_buffer_frames(), None);
    assert!(
        streams
            .iter()
            .any(|stream| stream.node == sink && !stream.absent),
        "the healthy master keeps its native stream"
    );

    // A replug which occurs during teardown must not reopen a device still
    // owned by the retiring worker.
    present.store(false, Ordering::Release);
    assert!(poll_resource_settled(&backend, Duration::from_millis(50)).is_none());
    present.store(true, Ordering::Release);
    assert!(poll_resource_settled(&backend, Duration::from_millis(50)).is_none());
    teardown.open();
    wait_until(|| native.probe.dropped.load(Ordering::Acquire) == 1);

    // A still-enumerating endpoint has not "returned": the suppress verdict
    // holds, exactly like a stuck endpoint.
    assert!(
        poll_resource_settled(&backend, Duration::from_millis(500)).is_none(),
        "the still-enumerating endpoint is suppressed"
    );
    // Re-plug cycle: missing once clears the verdict, the return emits the
    // upgrade event. The shortened test interval is observed by deadline
    // polling rather than a fixed sleep.
    present.store(false, Ordering::Release);
    assert!(
        poll_resource_settled(&backend, Duration::from_millis(500)).is_none(),
        "the missing observation clears the verdict without an event"
    );
    present.store(true, Ordering::Release);
    let event = poll_resource_settled(&backend, Duration::from_secs(1))
        .expect("the re-plugged endpoint reports its return");
    assert_eq!(event.node, source);
    assert_eq!(event.configuration, project.nodes[&source]);
    assert!(event.available);
    assert_eq!(owner.status(), OwnerStatus::Running);
    let after = owner.timeline().unwrap();
    assert_eq!(after.epoch, before.epoch);
    assert!(after.frame > before.frame);
    assert_eq!(native.probe.dropped.load(Ordering::Acquire), 1);
    owner.cancel();
    assert_eq!(owner.stop_and_join().error, None);

    // The upgrade re-prepare opens the real stream again: both endpoints are
    // native and nothing is absent.
    let restored = native_devices(Default::default());
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &restored)
        .expect("the recovered endpoint opens for real");
    assert_eq!(restored.probe.opened.load(Ordering::Acquire), 2);
    let owner = attach(&project, prepared, cancel);
    owner.activate().unwrap();
    wait_until(|| restored.probe.started.load(Ordering::Acquire) == 2);
    let streams = &backend.observations().snapshot().unwrap().streams;
    assert!(
        streams.iter().all(|stream| !stream.absent),
        "the upgraded session runs fully native"
    );
    owner.cancel();
    assert_eq!(owner.stop_and_join().error, None);
}

#[test]
fn runtime_unplug_of_render_follower_keeps_master_writing() {
    let (project, _, follower) = two_physical_outputs();
    let native = native_devices_unplugging(vec!["{follower}".into()]);
    let backend = ProfessionalBackend::<f64>::new().unwrap();
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .unwrap();
    let owner = attach(&project, prepared, cancel);
    owner.activate().unwrap();
    wait_until(|| native.probe.dropped.load(Ordering::Acquire) > 0);
    let written = native.probe.written.load(Ordering::Acquire);
    wait_until(|| {
        let status = owner.status();
        assert!(!matches!(status, OwnerStatus::Failed(_)), "{status:?}");
        status == OwnerStatus::Running && native.probe.written.load(Ordering::Acquire) > written
    });
    let snapshot = backend.observations().snapshot().unwrap();
    assert!(snapshot.running);
    assert_eq!(
        snapshot
            .streams
            .iter()
            .filter(|s| s.absent)
            .map(|s| s.node)
            .collect::<Vec<_>>(),
        vec![follower]
    );
    assert_eq!(native.probe.dropped.load(Ordering::Acquire), 1);
    owner.cancel();
    assert_eq!(owner.stop_and_join().error, None);
}

#[test]
fn master_unplug_hands_over_the_same_engine_before_native_teardown() {
    let (project, master, follower) = two_physical_outputs();
    let gate = Gate::default();
    let native = FakeNativeDevices {
        faults: Faults {
            hang_stop: true,
            ..Default::default()
        },
        teardown_gate: gate.clone(),
        ..native_devices_unplugging(vec!["{master}".into()])
    };
    let present = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut backend = ProfessionalBackend::<f64>::new()
        .unwrap()
        .with_absence_probe(presence_probe("{master}", &present));
    backend
        .absence
        .set_probe_interval(TEST_ABSENCE_PROBE_INTERVAL);
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .unwrap();
    let owner = attach(&project, prepared, cancel);
    owner.activate().unwrap();
    wait_until(|| gate.entered() == 1 && owner.status() == OwnerStatus::Running);
    let previous = owner.timeline().unwrap();
    let written = native.probe.written.load(Ordering::Acquire);
    wait_until(|| {
        owner.timeline().is_some_and(|t| t.frame > previous.frame)
            && native.probe.written.load(Ordering::Acquire) > written
    });
    assert_eq!(owner.timeline().unwrap().epoch, previous.epoch);
    assert_eq!(native.probe.dropped.load(Ordering::Acquire), 0);
    assert!(backend.poll_resource().is_none());
    let snapshot = backend.observations().snapshot().unwrap();
    assert!(
        snapshot
            .streams
            .iter()
            .any(|s| s.node == master && s.absent && !s.master)
    );
    assert!(
        snapshot
            .streams
            .iter()
            .any(|s| s.node == follower && !s.absent)
    );
    gate.open();
    wait_until(|| native.probe.dropped.load(Ordering::Acquire) == 1);
    assert!(poll_resource_settled(&backend, Duration::from_millis(500)).is_none());
    present.store(true, Ordering::Release);
    let event = poll_resource_settled(&backend, Duration::from_secs(1))
        .expect("the original master returned");
    assert_eq!(event.node, master);
    assert_eq!(event.configuration, project.nodes[&master]);
    assert!(event.available);
    owner.cancel();
    let returned = owner.stop_and_join();
    assert!(
        returned
            .engine
            .is_some_and(|engine| engine.epoch() == previous.epoch)
    );
    assert_eq!(returned.error, None);
}

#[test]
fn a_generic_runtime_failure_keeps_the_reopen_contract() {
    // A non-absence runtime error never degrades: the endpoint is not
    // suppressed and the next prepare reopens the device for real. Only the
    // absence class enters the null-stream degrade.
    let (project, _source, _sink) = wasapi_stream_project("{flaky-input}", "{sink}");
    let native = native_devices(Faults {
        wait: true,
        ..Default::default()
    });
    let backend = ProfessionalBackend::<f64>::new().unwrap();
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &native)
        .unwrap();
    let owner = attach(&project, prepared, cancel.clone());
    owner.activate().unwrap();
    wait_until(|| owner.status() == OwnerStatus::Failed(native_error("wait")));
    assert_eq!(owner.stop_and_join().error, Some(native_error("wait")));

    // No suppress verdict was recorded: both endpoints reopen natively.
    let healthy = native_devices(Default::default());
    let prepared = backend
        .prepare_with_native(request(&project, &host), &cancel, &healthy)
        .expect("a generic failure keeps the ordinary reopen contract");
    assert_eq!(healthy.probe.opened.load(Ordering::Acquire), 2);
    let owner = attach(&project, prepared, cancel.clone());
    owner.activate().unwrap();
    wait_until(|| healthy.probe.started.load(Ordering::Acquire) == 2);
    let streams = &backend.observations().snapshot().unwrap().streams;
    assert!(streams.iter().all(|stream| !stream.absent));
    owner.cancel();
    assert_eq!(owner.stop_and_join().error, None);
    assert!(
        backend.poll_resource().is_none(),
        "no absence watch was registered for a generic failure"
    );
}

#[test]
fn the_over_budget_window_compares_the_worst_block_with_its_audio_time() {
    // 256 frames at 48 kHz is 53 333.33.. 100 ns ticks; integer division
    // floors to 53 333, and one tick above that is over budget while the
    // floor itself is exactly on schedule.
    assert!(!owner::window_over_budget(53_333, 256, 48_000));
    assert!(owner::window_over_budget(53_334, 256, 48_000));
    // A zero peak (the render clock was missing) is unmeasured, not overdue.
    assert!(!owner::window_over_budget(0, 256, 48_000));
}

fn unbound_io_project(channels: usize, source: InputSource, target: OutputTarget) -> EngineProject {
    let mut project = EngineProject::default();
    let input = project
        .graph
        .create_node(NodeKind::Source, channels)
        .unwrap();
    let output = project.graph.create_node(NodeKind::Sink, channels).unwrap();
    project
        .graph
        .connect(
            project.graph.get_node(input).unwrap().outputs()[0].id(),
            project.graph.get_node(output).unwrap().inputs()[0].id(),
            Default::default(),
        )
        .unwrap();
    project.nodes.insert(
        input,
        NodeConfig::Input(InputConfig {
            source,
            channels,
            device: Default::default(),
        }),
    );
    project.nodes.insert(
        output,
        NodeConfig::Output(OutputConfig {
            target,
            channels,
            device: Default::default(),
        }),
    );
    project
}

#[test]
fn unbound_software_io_runs_on_the_virtual_clock_without_native_streams() {
    for (channels, source) in [
        (
            2,
            InputSource::Software {
                name: "moiren:tone:440".into(),
            },
        ),
        (
            1,
            InputSource::Software {
                name: UNBOUND_SOFTWARE_NAME.into(),
            },
        ),
    ] {
        let project = unbound_io_project(
            channels,
            source,
            OutputTarget::Software {
                name: UNBOUND_SOFTWARE_NAME.into(),
            },
        );
        let probe = Arc::new(Probe::default());
        let native = native_devices(Default::default());
        let backend = backend::<f32>(&probe);
        let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
        let (host, _rt) = bus.create_host(8).unwrap();
        let req = request(&project, &host);
        assert_eq!(validate(&req), Ok(48_000));
        assert_eq!(requested_clock(&req), Ok(ProjectClock::VirtualRealtime));
        let cancel = CancellationToken::default();
        let prepared = backend
            .prepare_with_native(req, &cancel, &native)
            .expect("unbound software IO prepares cleanly");
        assert_eq!(native.probe.opened.load(Ordering::Acquire), 0);
        let owner = attach(&project, prepared, cancel);
        owner.activate().unwrap();
        wait_until(|| owner.timeline().is_some_and(|t| t.frame > 0));
        assert_eq!(owner.stop_and_join().error, None);
    }
}

#[test]
fn unbound_output_alongside_physical_output_keeps_the_physical_master() {
    let mut project = unbound_io_project(
        2,
        InputSource::Software {
            name: UNBOUND_SOFTWARE_NAME.into(),
        },
        OutputTarget::Software {
            name: UNBOUND_SOFTWARE_NAME.into(),
        },
    );
    let physical = add_physical_output(&mut project, 2);
    let probe = Arc::new(Probe::default());
    let native = native_devices(Default::default());
    let backend = backend::<f32>(&probe);
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let req = request(&project, &host);
    assert_eq!(validate(&req), Ok(48_000));
    assert_eq!(requested_clock(&req), Ok(ProjectClock::Physical(physical)));
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(req, &cancel, &native)
        .expect("mixed unbound and physical outputs prepare cleanly");
    assert_eq!(native.probe.opened.load(Ordering::Acquire), 1);
    let owner = attach(&project, prepared, cancel);
    owner.activate().unwrap();
    wait_until(|| native.probe.started.load(Ordering::Acquire) == 1);
    owner.cancel();
    assert_eq!(owner.stop_and_join().error, None);
}

#[test]
fn unbound_output_master_and_arbitrary_software_output_are_rejected() {
    let mut project = unbound_io_project(
        2,
        InputSource::Software {
            name: UNBOUND_SOFTWARE_NAME.into(),
        },
        OutputTarget::Software {
            name: UNBOUND_SOFTWARE_NAME.into(),
        },
    );
    let sink = project
        .graph
        .nodes()
        .iter()
        .find(|n| n.kind() == NodeKind::Sink)
        .unwrap()
        .id();
    if let Some(NodeConfig::Output(output)) = project.nodes.get_mut(&sink) {
        output.device.clock_role = ClockRole::Master;
    }
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    assert!(validate(&request(&project, &host)).is_err());

    if let Some(NodeConfig::Output(output)) = project.nodes.get_mut(&sink) {
        output.device.clock_role = ClockRole::Follower;
        output.target = OutputTarget::Software {
            name: "other".into(),
        };
    }
    assert!(validate(&request(&project, &host)).is_err());
}
