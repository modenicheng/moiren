use super::support::*;
use moiren_core::{
    graph::{NodeId, NodeKind, SendParams},
    protocol::ParamValue,
};
use moiren_engine::{
    host::*,
    processor::{
        Compressor, CompressorSettings, DuckerSettings, EffectiveSource, ExpanderSettings,
        GateSettings, LimiterSettings, SidechainSettings, SidechainSource,
    },
};
use std::{
    sync::atomic::Ordering,
    thread,
    time::{Duration, Instant},
};

/// Replaces the default gain with one dynamics node chained input → node →
/// output: the same project shape as the reduction tests.
fn dynamics_project(kind: NodeKind, config: NodeConfig) -> (EngineProject, NodeId, NodeId, NodeId) {
    let (mut project, input, gain, output) = project();
    project.graph.remove_node(gain).unwrap();
    project.nodes.remove(&gain);
    let node = project.graph.create_node(kind, 1).unwrap();
    project.nodes.insert(node, config);
    for (origin, to) in [(input, node), (node, output)] {
        let from = project.graph.get_node(origin).unwrap().outputs()[0].id();
        let to = project.graph.get_node(to).unwrap().inputs()[0].id();
        project
            .graph
            .connect(from, to, SendParams::default())
            .unwrap();
    }
    (project, input, node, output)
}

/// Waits until the fake owner's timeline stops advancing: the pause took
/// effect and the in-flight block (with its publication) has drained, so a
/// subscription taken afterwards observes a quiet bus instead of racing the
/// last block's publication.
fn wait_audio_paused(observer: &EngineObserver) {
    let mut previous = observer
        .snapshot()
        .timeline
        .expect("running owner has a timeline")
        .frame;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        thread::sleep(Duration::from_millis(2));
        let frame = observer
            .snapshot()
            .timeline
            .expect("running owner has a timeline")
            .frame;
        if frame == previous {
            return;
        }
        previous = frame;
        assert!(Instant::now() < deadline, "audio did not pause");
    }
}

#[test]
fn effective_sources_list_exactly_the_confirmed_dynamics_nodes() {
    let (mut project, input, gain, output) = project();
    project.graph.remove_node(gain).unwrap();
    project.nodes.remove(&gain);
    let compressor = project.graph.create_node(NodeKind::Compressor, 1).unwrap();
    project.nodes.insert(
        compressor,
        NodeConfig::Compressor(CompressorSettings::default()),
    );
    let gate = project.graph.create_node(NodeKind::Gate, 1).unwrap();
    project
        .nodes
        .insert(gate, NodeConfig::Gate(GateSettings::default()));
    let limiter = project.graph.create_node(NodeKind::Limiter, 1).unwrap();
    project
        .nodes
        .insert(limiter, NodeConfig::Limiter(LimiterSettings::default()));
    let chain = [input, compressor, gate, limiter, output];
    for (from, to) in chain.iter().copied().zip(chain.iter().copied().skip(1)) {
        let source = project.graph.get_node(from).unwrap().outputs()[0].id();
        let destination = project.graph.get_node(to).unwrap().inputs()[0].id();
        project
            .graph
            .connect(source, destination, SendParams::default())
            .unwrap();
    }
    let host =
        EngineHost::<f64>::open(HostConfig::default(), project, FakeBackend::default()).unwrap();
    let observer = host.observer();
    wait(&observer, |snapshot| {
        snapshot.execution == ExecutionState::Running
    });
    let sources = observer.effective_sources();
    assert_eq!(sources.len(), 3);
    assert_eq!(sources[&compressor].kind(), NodeKind::Compressor);
    assert_eq!(sources[&gate].kind(), NodeKind::Gate);
    assert_eq!(sources[&limiter].kind(), NodeKind::Limiter);
    // Nothing is wired into the builtin nodes' declared sidechain ports, so
    // every kernel detects internally — including the chained middle nodes.
    for node in [compressor, gate, limiter] {
        let mut reading = sources[&node].subscribe().unwrap();
        let source = wait_until("effective source did not publish", TIMEOUT, || {
            reading.read_latest()
        });
        assert_eq!(source, EffectiveSource::Internal);
    }
}

#[test]
fn expander_point_uses_the_conditioned_external_key_not_the_main_level() {
    let (mut project, input, node, _) = dynamics_project(
        NodeKind::Expander,
        NodeConfig::Expander(moiren_engine::processor::ExpanderSettings {
            threshold_db: -12.,
            ratio: 2.,
            knee_db: 0.,
            attack_ms: 0.,
            release_ms: 0.,
            hold_ms: 0.,
            ..Default::default()
        }),
    );
    let from = project.graph.get_node(input).unwrap().outputs()[0].id();
    let to = project.graph.get_node(node).unwrap().inputs()[1].id();
    project
        .graph
        .connect(
            from,
            to,
            SendParams {
                gain: 0.1,
                ..Default::default()
            },
        )
        .unwrap();
    let host =
        EngineHost::<f64>::open(HostConfig::default(), project, FakeBackend::default()).unwrap();
    let observer = host.observer();
    wait(&observer, |s| s.execution == ExecutionState::Running);
    let mut points = observer.gain_reduction_sources()[&node]
        .subscribe_work_point()
        .unwrap();
    let point = wait_until("missing expander point", TIMEOUT, || points.read_latest()).unwrap();
    assert_eq!(point.source, EffectiveSource::External);
    assert!((point.input_db + 20.).abs() < 1e-4);
    assert!((point.reduction_db - 8.).abs() < 1e-4);
}

#[test]
fn ducker_reports_the_external_peak_separately_from_fixed_depth() {
    for key_gain in [None, Some(0.125), Some(0.75)] {
        let (mut project, input, node, _) = dynamics_project(
            NodeKind::Ducker,
            NodeConfig::Ducker(moiren_engine::processor::DuckerSettings {
                attack_ms: 0.0,
                ..Default::default()
            }),
        );
        if let Some(gain) = key_gain {
            let from = project.graph.get_node(input).unwrap().outputs()[0].id();
            let to = project.graph.get_node(node).unwrap().inputs()[1].id();
            project
                .graph
                .connect(
                    from,
                    to,
                    SendParams {
                        gain,
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        let host = EngineHost::<f64>::open(HostConfig::default(), project, FakeBackend::default())
            .unwrap();
        let observer = host.observer();
        wait(&observer, |state| {
            state.execution == ExecutionState::Running
        });
        let sources = observer.gain_reduction_sources();
        let source = &sources[&node];
        let mut detector = source.subscribe_detector_level().unwrap();
        let mut reduction = source.subscribe().unwrap();
        let mut effective = observer.effective_sources()[&node].subscribe().unwrap();
        let level = wait_until("missing detector peak", TIMEOUT, || detector.read_latest());
        let depth = wait_until("missing ducker reduction", TIMEOUT, || {
            reduction.read_latest()
        });
        let observed = wait_until("missing ducker source", TIMEOUT, || effective.read_latest());
        let mut points = source.subscribe_work_point().unwrap();
        let point = wait_until("missing ducker work point", TIMEOUT, || {
            points.read_latest()
        });
        if let Some(gain) = key_gain {
            let point = point.unwrap();
            assert_eq!(point.source, EffectiveSource::External);
            assert!((f64::from(point.input_db) - 20. * gain.log10()).abs() < 1e-4);
            assert_eq!(point.reduction_db, 12.);
        } else {
            assert_eq!(point, None);
        }
        assert!((f64::from(level) - key_gain.unwrap_or_default()).abs() < 1e-5);
        if key_gain.is_some() {
            assert_eq!(observed, EffectiveSource::External);
            assert!((depth - 12.0).abs() < 1e-4);
        } else {
            assert_eq!(observed, EffectiveSource::ExternalSilent);
            assert_eq!(depth, 0.0);
        }
        drop(host);
        assert!(!detector.publisher_present());
        assert!(source.subscribe_detector_level().is_err());
    }
}

#[test]
fn external_requested_without_a_wired_sidechain_reads_external_silent() {
    let external = SidechainSettings {
        source: SidechainSource::External,
        ..Default::default()
    };
    for (kind, config) in [
        (
            NodeKind::Compressor,
            NodeConfig::Compressor(CompressorSettings {
                sidechain: external,
                ..Default::default()
            }),
        ),
        (
            NodeKind::Gate,
            NodeConfig::Gate(GateSettings {
                sidechain: external,
                ..Default::default()
            }),
        ),
        (
            NodeKind::Limiter,
            NodeConfig::Limiter(LimiterSettings {
                sidechain: external,
                ..Default::default()
            }),
        ),
    ] {
        let (project, _input, node, _output) = dynamics_project(kind, config);
        let host = EngineHost::<f64>::open(HostConfig::default(), project, FakeBackend::default())
            .unwrap();
        let observer = host.observer();
        wait(&observer, |snapshot| {
            snapshot.execution == ExecutionState::Running
        });
        let sources = observer.effective_sources();
        let mut reading = sources[&node].subscribe().unwrap();
        let source = wait_until("effective source did not publish", TIMEOUT, || {
            reading.read_latest()
        });
        assert_eq!(source, EffectiveSource::ExternalSilent, "{kind:?}");
        drop(host);
        assert!(!reading.publisher_present());
    }
}

#[test]
fn the_effective_source_follows_a_parameter_edit_without_resubscribing() {
    let (project, _input, node, _output) = dynamics_project(
        NodeKind::Compressor,
        NodeConfig::Compressor(CompressorSettings::default()),
    );
    let host =
        EngineHost::<f64>::open(HostConfig::default(), project, FakeBackend::default()).unwrap();
    let observer = host.observer();
    wait(&observer, |snapshot| {
        snapshot.execution == ExecutionState::Running
    });
    let sources = observer.effective_sources();
    let mut reading = sources[&node].subscribe().unwrap();
    let source = wait_until("effective source did not publish", TIMEOUT, || {
        reading.read_latest()
    });
    assert_eq!(source, EffectiveSource::Internal);
    // Request the external sidechain through the existing parameter path:
    // the node's sidechain port is declared but unwired, so the detector
    // observes silence.
    let requested = host
        .control()
        .parameter(
            ParameterTarget::Node {
                node,
                parameter: Compressor::SC_SOURCE,
            },
            ParamValue::Int(2),
            ParameterTiming::NextBlock,
            0,
        )
        .unwrap();
    assert!(matches!(
        requested.wait(TIMEOUT),
        ParameterOutcome::Applied(_)
    ));
    // `read_latest` keeps returning the previous block's value until the
    // edited parameter reaches a published block, so the poll filters for
    // the expected observation instead of accepting any reading.
    let source = wait_until("effective source did not switch", TIMEOUT, || {
        reading
            .read_latest()
            .filter(|source| *source == EffectiveSource::ExternalSilent)
    });
    assert_eq!(source, EffectiveSource::ExternalSilent);
    // Forcing internal detection flips the observation back on the same
    // subscription.
    let forced = host
        .control()
        .parameter(
            ParameterTarget::Node {
                node,
                parameter: Compressor::SC_SOURCE,
            },
            ParamValue::Int(1),
            ParameterTiming::NextBlock,
            0,
        )
        .unwrap();
    assert!(matches!(forced.wait(TIMEOUT), ParameterOutcome::Applied(_)));
    let source = wait_until("effective source did not switch back", TIMEOUT, || {
        reading
            .read_latest()
            .filter(|source| *source == EffectiveSource::Internal)
    });
    assert_eq!(source, EffectiveSource::Internal);
}

#[test]
fn a_subscription_does_not_count_values_published_before_it() {
    let (project, _input, node, _output) = dynamics_project(
        NodeKind::Compressor,
        NodeConfig::Compressor(CompressorSettings {
            sidechain: SidechainSettings {
                source: SidechainSource::External,
                ..Default::default()
            },
            ..Default::default()
        }),
    );
    let backend = FakeBackend::default();
    let state = backend.0.clone();
    let host = EngineHost::<f64>::open(HostConfig::default(), project, backend).unwrap();
    let observer = host.observer();
    wait(&observer, |snapshot| {
        snapshot.execution == ExecutionState::Running
    });
    let sources = observer.effective_sources();
    let mut first = sources[&node].subscribe().unwrap();
    let source = wait_until("effective source did not publish", TIMEOUT, || {
        first.read_latest()
    });
    assert_eq!(source, EffectiveSource::ExternalSilent);
    // A quiet bus makes "before the next block publishes" observable: the
    // drained pause guarantees no publication between the subscribe and the
    // read below.
    state.pause_audio.store(true, Ordering::SeqCst);
    wait_audio_paused(&observer);
    let mut second = sources[&node].subscribe().unwrap();
    // The topic still holds the pre-subscription publication; the watermark
    // must keep it from counting as a reading.
    assert_eq!(second.read_latest(), None);
    state.pause_audio.store(false, Ordering::SeqCst);
    let source = wait_until(
        "effective source did not publish after resume",
        TIMEOUT,
        || second.read_latest(),
    );
    assert_eq!(source, EffectiveSource::ExternalSilent);
}

#[test]
fn removing_the_node_unlists_it_and_starves_its_subscription() {
    let (project, input, node, output) = dynamics_project(
        NodeKind::Compressor,
        NodeConfig::Compressor(CompressorSettings::default()),
    );
    let host =
        EngineHost::<f64>::open(HostConfig::default(), project, FakeBackend::default()).unwrap();
    let observer = host.observer();
    wait(&observer, |snapshot| {
        snapshot.execution == ExecutionState::Running
    });
    let sources = observer.effective_sources();
    let mut reading = sources[&node].subscribe().unwrap();
    wait_until("effective source did not publish", TIMEOUT, || {
        reading.read_latest()
    });
    let edit = host
        .control()
        .edit(move |project| {
            project.graph.remove_node(node)?;
            project.graph.connect(
                project.graph.get_node(input)?.outputs()[0].id(),
                project.graph.get_node(output)?.inputs()[0].id(),
                SendParams::default(),
            )?;
            Ok(())
        })
        .unwrap();
    assert!(matches!(edit.wait(TIMEOUT), EditOutcome::Activated { .. }));
    assert!(!observer.effective_sources().contains_key(&node));
    // The retired topic stops publishing: the reader goes quiet and the
    // source refuses new subscriptions, like the host-drop case of the
    // reduction test.
    wait_until("effective source publisher did not retire", TIMEOUT, || {
        (!reading.publisher_present()).then_some(())
    });
    assert_eq!(reading.read_latest(), None);
    assert!(sources[&node].subscribe().is_err());
}

#[test]
fn a_graph_without_dynamics_nodes_has_no_effective_sources() {
    let (project, _input, _gain, _output) = project();
    let host =
        EngineHost::<f64>::open(HostConfig::default(), project, FakeBackend::default()).unwrap();
    let observer = host.observer();
    wait(&observer, |snapshot| {
        snapshot.execution == ExecutionState::Running
    });
    assert!(observer.effective_sources().is_empty());
}

/// Every builtin dynamics kind binds through preparation: the paired
/// publishers, the work point and the reduction/effective-source readings
/// all appear on the confirmed node's topics. Ducker's default external
/// detector has no wired sidechain key, so its effective source reads
/// `ExternalSilent` and its work point carries no dot.
#[test]
fn every_dynamics_kind_binds_with_paired_publishers() {
    let cases: [(NodeKind, NodeConfig, EffectiveSource); 5] = [
        (
            NodeKind::Compressor,
            NodeConfig::Compressor(CompressorSettings::default()),
            EffectiveSource::Internal,
        ),
        (
            NodeKind::Ducker,
            NodeConfig::Ducker(DuckerSettings::default()),
            EffectiveSource::ExternalSilent,
        ),
        (
            NodeKind::Expander,
            NodeConfig::Expander(ExpanderSettings::default()),
            EffectiveSource::Internal,
        ),
        (
            NodeKind::Gate,
            NodeConfig::Gate(GateSettings::default()),
            EffectiveSource::Internal,
        ),
        (
            NodeKind::Limiter,
            NodeConfig::Limiter(LimiterSettings::default()),
            EffectiveSource::Internal,
        ),
    ];
    for (kind, config, expected_source) in cases {
        let (project, _input, node, _output) = dynamics_project(kind, config);
        let host = EngineHost::<f64>::open(HostConfig::default(), project, FakeBackend::default())
            .unwrap();
        let observer = host.observer();
        wait(&observer, |snapshot| {
            snapshot.execution == ExecutionState::Running
        });
        let sources = observer.effective_sources();
        assert_eq!(sources[&node].kind(), kind, "{kind:?}");
        let mut effective = sources[&node].subscribe().unwrap();
        let source = wait_until("effective source did not publish", TIMEOUT, || {
            effective.read_latest()
        });
        assert_eq!(source, expected_source, "{kind:?}");
        let reduction = &observer.gain_reduction_sources()[&node];
        let mut reading = reduction.subscribe().unwrap();
        let value = wait_until("gain reduction did not publish", TIMEOUT, || {
            reading.read_latest()
        });
        assert!(value.is_finite(), "{kind:?}: {value}");
        let mut points = reduction.subscribe_work_point().unwrap();
        let point = wait_until("work point did not publish", TIMEOUT, || {
            points.read_latest()
        });
        if kind == NodeKind::Ducker {
            assert_eq!(point, None, "{kind:?}");
        } else {
            assert!(point.is_some(), "{kind:?}");
        }
        drop(host);
    }
}
