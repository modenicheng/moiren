use super::*;

/// Fixture epoch source moved next to its only consumer (audit 2026-11-09
/// APP-5). This crate's production paths never build a `CompileConfig`
/// themselves — the managed engine host owns real epochs — so nothing here
/// has a production caller.
mod timeline {
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_EPOCH: AtomicU64 = AtomicU64::new(1);

    pub(crate) fn next_epoch() -> Option<u64> {
        allocate_epoch(&NEXT_EPOCH)
    }

    fn allocate_epoch(next: &AtomicU64) -> Option<u64> {
        next.try_update(Ordering::Relaxed, Ordering::Relaxed, |epoch| {
            epoch.checked_add(1)
        })
        .ok()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn exhaustion_never_wraps_or_reuses_an_epoch() {
            let next = AtomicU64::new(u64::MAX - 1);
            assert_eq!(allocate_epoch(&next), Some(u64::MAX - 1));
            assert_eq!(allocate_epoch(&next), None);
            assert_eq!(allocate_epoch(&next), None);
            assert_eq!(next.load(Ordering::Relaxed), u64::MAX);
        }

        #[test]
        fn concurrent_preparations_receive_distinct_epochs() {
            let next = AtomicU64::new(1);
            let mut epochs = std::thread::scope(|scope| {
                let preparations: Vec<_> = (0..8)
                    .map(|_| {
                        scope.spawn(|| {
                            (0..64)
                                .map(|_| allocate_epoch(&next).unwrap())
                                .collect::<Vec<_>>()
                        })
                    })
                    .collect();
                preparations
                    .into_iter()
                    .flat_map(|preparation| preparation.join().unwrap())
                    .collect::<Vec<_>>()
            });
            epochs.sort_unstable();
            assert_eq!(epochs, (1..=512).collect::<Vec<_>>());
        }
    }
}

#[test]
fn builtin_settings_default_by_kind_and_invalid_edits_are_atomic() {
    use moiren_engine::processor::{ChannelMapperSettings, EqBand, EqSettings};

    let mut service = ServiceGraph::default();
    for kind in [
        NodeKind::Eq,
        NodeKind::Gate,
        NodeKind::Limiter,
        NodeKind::Delay,
        NodeKind::ChannelMapper,
        NodeKind::Recorder,
        NodeKind::Meter,
        NodeKind::SpectrumAnalyzer,
        NodeKind::ChannelSplitter,
    ] {
        service
            .edit(GraphEdit::AddNode { kind, channels: 2 })
            .unwrap();
    }

    let snapshot = service.snapshot();
    for node in snapshot.graph.nodes().iter().skip(2) {
        assert_eq!(
            snapshot.node(node.id()).unwrap().builtin,
            BuiltinState::for_kind(node.kind())
        );
    }

    let eq = snapshot
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Eq)
        .unwrap()
        .id();
    let before = service.snapshot();
    for invalid in [
        BuiltinState::Eq(EqSettings {
            bands: vec![EqBand {
                q: 0.,
                ..EqBand::default()
            }],
        }),
        BuiltinState::ChannelMapper(ChannelMapperSettings::default()),
    ] {
        assert!(
            service
                .edit(GraphEdit::SetBuiltin {
                    node: eq,
                    state: invalid,
                })
                .is_err()
        );
        assert_eq!(
            service.snapshot().candidate_revision,
            before.candidate_revision
        );
        assert_eq!(service.snapshot().nodes, before.nodes);
    }

    service
        .edit(GraphEdit::SetBuiltin {
            node: eq,
            state: BuiltinState::None,
        })
        .unwrap();
    assert_eq!(
        service.snapshot().node(eq).unwrap().builtin,
        BuiltinState::for_kind(NodeKind::Eq)
    );
}

#[test]
fn card_edits_preserve_other_parameters_and_routes() {
    use moiren_engine::processor::{ChannelMapperSettings, DelaySettings};

    let mut service = ServiceGraph::default();
    for kind in [NodeKind::Delay, NodeKind::ChannelMapper] {
        service
            .edit(GraphEdit::AddNode { kind, channels: 2 })
            .unwrap();
    }
    let snapshot = service.snapshot();
    let id = |kind| {
        snapshot
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == kind)
            .unwrap()
            .id()
    };
    let delay = id(NodeKind::Delay);
    for (parameter, value) in [
        (BuiltinParameter::DelayTime, 680.),
        (BuiltinParameter::DelayMix, 0.24),
    ] {
        let structural = service
            .edit(GraphEdit::SetBuiltinParameter {
                node: delay,
                parameter,
                value,
            })
            .unwrap();
        assert!(!structural);
    }
    assert_eq!(
        service.snapshot().node(delay).unwrap().builtin.delay(),
        Some(&DelaySettings {
            delay_ms: 680.,
            mix: 0.24,
            ..DelaySettings::default()
        })
    );

    let mapper = id(NodeKind::ChannelMapper);
    service
        .edit(GraphEdit::SetBuiltin {
            node: mapper,
            state: BuiltinState::ChannelMapper(ChannelMapperSettings {
                mapping: vec![],
                matrix: vec![vec![0.3, 0.], vec![0., -0.75]],
            }),
        })
        .unwrap();
    assert!(
        service
            .edit(GraphEdit::ToggleChannelRoute {
                node: mapper,
                output: 0,
                input: 1
            })
            .unwrap()
    );
    assert_eq!(
        service
            .snapshot()
            .node(mapper)
            .unwrap()
            .builtin
            .channel_mapper()
            .unwrap()
            .matrix,
        vec![vec![0.3, 1.], vec![0., -0.75]]
    );
    assert!(
        service
            .edit(GraphEdit::ToggleChannelRoute {
                node: mapper,
                output: 0,
                input: 2
            })
            .is_err()
    );
}

#[test]
fn compressor_edits_are_node_local_and_reject_invalid_domains_transactionally() {
    let mut service = ServiceGraph::default();
    for _ in 0..2 {
        service
            .edit(GraphEdit::AddNode {
                kind: NodeKind::Compressor,
                channels: 2,
            })
            .unwrap();
    }
    let nodes = service.snapshot().nodes;
    let id = nodes[2].id;
    for parameter in CompressorParameter::ALL {
        let (min, max) = parameter.range();
        let value = (min + max) * 0.5;
        service
            .edit(GraphEdit::SetCompressor {
                node: id,
                parameter,
                value,
            })
            .unwrap();
        assert_eq!(
            service
                .snapshot()
                .node(id)
                .unwrap()
                .compressor
                .value(parameter),
            value
        );
        let before = service.snapshot();
        for value in [f64::NAN, f64::INFINITY, min - 1., max + 1.] {
            assert!(
                service
                    .edit(GraphEdit::SetCompressor {
                        node: id,
                        parameter,
                        value
                    })
                    .is_err()
            );
            assert_eq!(
                service.snapshot().candidate_revision,
                before.candidate_revision
            );
            assert_eq!(service.snapshot().nodes, before.nodes);
        }
        assert!(
            service
                .edit(GraphEdit::SetCompressor {
                    node: nodes[1].id,
                    parameter,
                    value
                })
                .is_err()
        );
    }
    assert_eq!(
        service.snapshot().node(nodes[3].id).unwrap().compressor,
        CompressorState::default()
    );
}

/// The non-default probe value each sidechain parameter round trips with.
fn sidechain_probe(parameter: SidechainParameter) -> BuiltinValue {
    match parameter {
        SidechainParameter::Source => BuiltinValue::Int(2),
        SidechainParameter::Audition
        | SidechainParameter::HpfEnabled
        | SidechainParameter::LpfEnabled => BuiltinValue::Bool(true),
        SidechainParameter::HpfFreq => BuiltinValue::Float(120.0),
        SidechainParameter::LpfFreq => BuiltinValue::Float(8000.0),
        SidechainParameter::Link => BuiltinValue::Float(0.25),
    }
}

fn dynamics_node(service: &mut ServiceGraph, kind: NodeKind) -> moiren_core::graph::NodeId {
    service
        .edit(GraphEdit::AddNode { kind, channels: 2 })
        .unwrap();
    service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == kind)
        .unwrap()
        .id()
}

fn sidechain_state(
    service: &ServiceGraph,
    node: moiren_core::graph::NodeId,
    processor: DynamicsProcessor,
) -> moiren_engine::processor::SidechainSettings {
    let snapshot = service.snapshot();
    let state = snapshot.node(node).unwrap();
    match processor {
        DynamicsProcessor::Compressor => state.compressor.sidechain,
        DynamicsProcessor::Gate => state.builtin.gate().unwrap().sidechain,
        DynamicsProcessor::Expander => state.builtin.expander().unwrap().sidechain,
        DynamicsProcessor::Ducker => state.builtin.ducker().unwrap().sidechain,
        DynamicsProcessor::Limiter => state.builtin.limiter().unwrap().sidechain,
    }
}

#[test]
fn sidechain_edits_round_trip_for_every_dynamics_processor() {
    use moiren_core::protocol::ParamValue;
    use moiren_engine::host::ParameterTarget;
    use moiren_engine::processor::{Compressor, Ducker, Expander, Gate, Limiter};

    let mut service = ServiceGraph::default();
    let owners = [
        (NodeKind::Compressor, DynamicsProcessor::Compressor),
        (NodeKind::Gate, DynamicsProcessor::Gate),
        (NodeKind::Expander, DynamicsProcessor::Expander),
        (NodeKind::Ducker, DynamicsProcessor::Ducker),
        (NodeKind::Limiter, DynamicsProcessor::Limiter),
    ];
    let expected_id = |processor, parameter| match (processor, parameter) {
        (DynamicsProcessor::Compressor, SidechainParameter::Source) => Compressor::SC_SOURCE,
        (DynamicsProcessor::Compressor, SidechainParameter::Audition) => Compressor::SC_AUDITION,
        (DynamicsProcessor::Compressor, SidechainParameter::HpfEnabled) => {
            Compressor::SC_HPF_ENABLED
        }
        (DynamicsProcessor::Compressor, SidechainParameter::HpfFreq) => Compressor::SC_HPF_FREQ,
        (DynamicsProcessor::Compressor, SidechainParameter::LpfEnabled) => {
            Compressor::SC_LPF_ENABLED
        }
        (DynamicsProcessor::Compressor, SidechainParameter::LpfFreq) => Compressor::SC_LPF_FREQ,
        (DynamicsProcessor::Compressor, SidechainParameter::Link) => Compressor::SC_LINK,
        (DynamicsProcessor::Gate, SidechainParameter::Source) => Gate::SC_SOURCE,
        (DynamicsProcessor::Gate, SidechainParameter::Audition) => Gate::SC_AUDITION,
        (DynamicsProcessor::Gate, SidechainParameter::HpfEnabled) => Gate::SC_HPF_ENABLED,
        (DynamicsProcessor::Gate, SidechainParameter::HpfFreq) => Gate::SC_HPF_FREQ,
        (DynamicsProcessor::Gate, SidechainParameter::LpfEnabled) => Gate::SC_LPF_ENABLED,
        (DynamicsProcessor::Gate, SidechainParameter::LpfFreq) => Gate::SC_LPF_FREQ,
        (DynamicsProcessor::Gate, SidechainParameter::Link) => Gate::SC_LINK,
        (DynamicsProcessor::Expander, SidechainParameter::Source) => Expander::SC_SOURCE,
        (DynamicsProcessor::Expander, SidechainParameter::Audition) => Expander::SC_AUDITION,
        (DynamicsProcessor::Expander, SidechainParameter::HpfEnabled) => Expander::SC_HPF_ENABLED,
        (DynamicsProcessor::Expander, SidechainParameter::HpfFreq) => Expander::SC_HPF_FREQ,
        (DynamicsProcessor::Expander, SidechainParameter::LpfEnabled) => Expander::SC_LPF_ENABLED,
        (DynamicsProcessor::Expander, SidechainParameter::LpfFreq) => Expander::SC_LPF_FREQ,
        (DynamicsProcessor::Expander, SidechainParameter::Link) => Expander::SC_LINK,
        (DynamicsProcessor::Ducker, SidechainParameter::Source) => Ducker::SC_SOURCE,
        (DynamicsProcessor::Ducker, SidechainParameter::Audition) => Ducker::SC_AUDITION,
        (DynamicsProcessor::Ducker, SidechainParameter::HpfEnabled) => Ducker::SC_HPF_ENABLED,
        (DynamicsProcessor::Ducker, SidechainParameter::HpfFreq) => Ducker::SC_HPF_FREQ,
        (DynamicsProcessor::Ducker, SidechainParameter::LpfEnabled) => Ducker::SC_LPF_ENABLED,
        (DynamicsProcessor::Ducker, SidechainParameter::LpfFreq) => Ducker::SC_LPF_FREQ,
        (DynamicsProcessor::Ducker, SidechainParameter::Link) => Ducker::SC_LINK,
        (DynamicsProcessor::Limiter, SidechainParameter::Source) => Limiter::SC_SOURCE,
        (DynamicsProcessor::Limiter, SidechainParameter::Audition) => Limiter::SC_AUDITION,
        (DynamicsProcessor::Limiter, SidechainParameter::HpfEnabled) => Limiter::SC_HPF_ENABLED,
        (DynamicsProcessor::Limiter, SidechainParameter::HpfFreq) => Limiter::SC_HPF_FREQ,
        (DynamicsProcessor::Limiter, SidechainParameter::LpfEnabled) => Limiter::SC_LPF_ENABLED,
        (DynamicsProcessor::Limiter, SidechainParameter::LpfFreq) => Limiter::SC_LPF_FREQ,
        (DynamicsProcessor::Limiter, SidechainParameter::Link) => Limiter::SC_LINK,
    };
    for (kind, processor) in owners {
        let node = dynamics_node(&mut service, kind);
        for parameter in SidechainParameter::ALL {
            let value = sidechain_probe(parameter);
            let edit = GraphEdit::SetSidechainParameter {
                node,
                processor,
                parameter,
                value,
            };
            let structural = service.edit(edit.clone()).unwrap();
            assert!(!structural, "{processor:?} {parameter:?} is a value edit");
            let got = sidechain_state(&service, node, processor);
            assert_eq!(
                parameter.get(&got),
                value,
                "{processor:?} {parameter:?} state"
            );
            // Exactly one live parameter intent per edit, keyed by the
            // engine's named constant and the value's own kind.
            let mut values = edit_parameter_values(&edit);
            let (target, mapped) = (values.len() == 1)
                .then(|| values.remove(0))
                .expect("one parameter intent per sidechain edit");
            assert_eq!(
                target,
                ParameterTarget::Node {
                    node,
                    parameter: expected_id(processor, parameter),
                }
            );
            assert_eq!(mapped, value.param_value());
            match (parameter, mapped) {
                (SidechainParameter::Source, ParamValue::Int(_))
                | (
                    SidechainParameter::Audition
                    | SidechainParameter::HpfEnabled
                    | SidechainParameter::LpfEnabled,
                    ParamValue::Bool(_),
                )
                | (
                    SidechainParameter::HpfFreq
                    | SidechainParameter::LpfFreq
                    | SidechainParameter::Link,
                    ParamValue::Float(_),
                ) => {}
                _ => panic!("value kind mismatch for {parameter:?}"),
            }
        }
    }
}

#[test]
fn expander_controls_are_live_undoable_and_distinct_from_gate() {
    use BuiltinParameter::*;
    use moiren_core::protocol::ParamValue;
    use moiren_engine::{
        host::ParameterTarget,
        processor::{Expander, ExpanderSettings},
    };

    let mut service = ServiceGraph::default();
    let node = dynamics_node(&mut service, NodeKind::Expander);
    let settings = |s: &ServiceGraph| *s.snapshot().node(node).unwrap().builtin.expander().unwrap();
    assert_eq!(settings(&service), ExpanderSettings::default());
    let edit = |parameter, value| GraphEdit::SetBuiltinParameter {
        node,
        parameter,
        value,
    };
    for (parameter, id, value) in [
        (ExpanderThreshold, Expander::THRESHOLD, -45.0),
        (ExpanderAttack, Expander::ATTACK, 10.0),
        (ExpanderRelease, Expander::RELEASE, 300.0),
        (ExpanderHold, Expander::HOLD, 120.0),
        (ExpanderRange, Expander::RANGE, -36.0),
        (ExpanderRatio, Expander::RATIO, 4.0),
        (ExpanderKnee, Expander::KNEE, 9.0),
    ] {
        let control = edit(parameter, value);
        assert!(!service.edit(control.clone()).unwrap());
        assert_eq!(
            edit_parameter_values(&control),
            [(
                ParameterTarget::Node {
                    node,
                    parameter: id
                },
                ParamValue::Float(value)
            )]
        );
    }
    assert_eq!(settings(&service).knee_db, 9.0);
    assert!(service.undo());
    let expected = ExpanderSettings {
        threshold_db: -45.0,
        attack_ms: 10.0,
        release_ms: 300.0,
        hold_ms: 120.0,
        range_db: -36.0,
        ratio: 4.0,
        knee_db: 6.0,
        sidechain: Default::default(),
    };
    assert_eq!(settings(&service), expected);
    for rejected in [
        edit(ExpanderRatio, 21.0),
        edit(GateRatio, 3.0),
        GraphEdit::SetGateDuck {
            node,
            enabled: true,
        },
    ] {
        assert!(service.edit(rejected).is_err());
        assert_eq!(settings(&service), expected);
    }
}

#[test]
fn ducker_controls_are_live_external_only_and_undoable() {
    use BuiltinParameter::*;
    use moiren_core::protocol::ParamValue;
    use moiren_engine::{host::ParameterTarget, processor::Ducker};

    let mut service = ServiceGraph::default();
    let node = dynamics_node(&mut service, NodeKind::Ducker);
    let target = |parameter| ParameterTarget::Node { node, parameter };
    for (parameter, id, value) in [
        (DuckerThreshold, Ducker::THRESHOLD, -27.0),
        (DuckerAttack, Ducker::ATTACK, 10.0),
        (DuckerHold, Ducker::HOLD, 200.0),
        (DuckerRelease, Ducker::RELEASE, 350.0),
        (DuckerDepth, Ducker::DEPTH, 20.0),
        (DuckerHysteresis, Ducker::HYSTERESIS, 4.0),
    ] {
        let edit = GraphEdit::SetBuiltinParameter {
            node,
            parameter,
            value,
        };
        assert!(!service.edit(edit.clone()).unwrap());
        assert_eq!(
            edit_parameter_values(&edit),
            [(target(id), ParamValue::Float(value))]
        );
    }
    let bypass = GraphEdit::SetDuckerBypass {
        node,
        enabled: true,
    };
    assert!(!service.edit(bypass.clone()).unwrap());
    assert_eq!(
        edit_parameter_values(&bypass),
        [(target(Ducker::BYPASS), ParamValue::Bool(true))]
    );
    let settings = |service: &ServiceGraph| {
        *service
            .snapshot()
            .node(node)
            .unwrap()
            .builtin
            .ducker()
            .unwrap()
    };
    assert!(settings(&service).bypass);
    assert!(service.undo());
    let expected = moiren_engine::processor::DuckerSettings {
        threshold_db: -27.0,
        attack_ms: 10.0,
        hold_ms: 200.0,
        release_ms: 350.0,
        depth_db: 20.0,
        hysteresis_db: 4.0,
        ..Default::default()
    };
    assert_eq!(settings(&service), expected);
    for source in [0, 1] {
        assert!(
            service
                .edit(GraphEdit::SetSidechainParameter {
                    node,
                    processor: DynamicsProcessor::Ducker,
                    parameter: SidechainParameter::Source,
                    value: BuiltinValue::Int(source),
                })
                .is_err()
        );
    }
    assert!(
        service
            .edit(GraphEdit::SetBuiltinParameter {
                node,
                parameter: DuckerDepth,
                value: -1.0,
            })
            .is_err()
    );
    assert_eq!(settings(&service), expected);
}

#[test]
fn sidechain_edits_reject_owner_and_value_mismatches_transactionally() {
    let mut service = ServiceGraph::default();
    let node = dynamics_node(&mut service, NodeKind::Compressor);
    let (source, _) = io_ids(&service);
    let edit = |processor, parameter, value| GraphEdit::SetSidechainParameter {
        node,
        processor,
        parameter,
        value,
    };
    let before = service.snapshot();
    let source_edit = GraphEdit::SetSidechainParameter {
        node: source,
        processor: DynamicsProcessor::Compressor,
        parameter: SidechainParameter::Link,
        value: BuiltinValue::Float(0.5),
    };
    for rejected in [
        // The named owner must agree with the node kind, and non-dynamics
        // nodes carry no detector at all.
        edit(
            DynamicsProcessor::Gate,
            SidechainParameter::Link,
            BuiltinValue::Float(0.5),
        ),
        source_edit,
        // Float parameters take floats; switches and the source take their
        // own kinds; the source domain is exactly 0..=2 with no fallback.
        edit(
            DynamicsProcessor::Compressor,
            SidechainParameter::HpfFreq,
            BuiltinValue::Bool(true),
        ),
        edit(
            DynamicsProcessor::Compressor,
            SidechainParameter::LpfFreq,
            BuiltinValue::Int(1),
        ),
        edit(
            DynamicsProcessor::Compressor,
            SidechainParameter::Link,
            BuiltinValue::Bool(true),
        ),
        edit(
            DynamicsProcessor::Compressor,
            SidechainParameter::Audition,
            BuiltinValue::Float(1.0),
        ),
        edit(
            DynamicsProcessor::Compressor,
            SidechainParameter::HpfEnabled,
            BuiltinValue::Int(1),
        ),
        edit(
            DynamicsProcessor::Compressor,
            SidechainParameter::Source,
            BuiltinValue::Float(1.0),
        ),
        edit(
            DynamicsProcessor::Compressor,
            SidechainParameter::Source,
            BuiltinValue::Bool(true),
        ),
        edit(
            DynamicsProcessor::Compressor,
            SidechainParameter::Source,
            BuiltinValue::Int(-1),
        ),
        edit(
            DynamicsProcessor::Compressor,
            SidechainParameter::Source,
            BuiltinValue::Int(3),
        ),
    ] {
        assert!(service.edit(rejected).is_err(), "edit must be rejected");
        assert_eq!(service.snapshot().nodes, before.nodes, "state unchanged");
        assert_eq!(
            service.snapshot().candidate_revision,
            before.candidate_revision
        );
    }
    // Each rejection cause has its own message.
    let kind = service
        .edit(edit(
            DynamicsProcessor::Compressor,
            SidechainParameter::HpfFreq,
            BuiltinValue::Bool(true),
        ))
        .unwrap_err();
    assert!(kind.contains("kind"), "{kind}");
    let source = service
        .edit(edit(
            DynamicsProcessor::Compressor,
            SidechainParameter::Source,
            BuiltinValue::Int(3),
        ))
        .unwrap_err();
    assert!(source.contains("source"), "{source}");
    // The settings keep every default value after the rejected storm.
    assert_eq!(
        sidechain_state(&service, node, DynamicsProcessor::Compressor),
        moiren_engine::processor::SidechainSettings::default()
    );
}

#[test]
fn sidechain_edits_coalesce_per_parameter_and_stay_non_structural() {
    let mut service = ServiceGraph::default();
    let node = dynamics_node(&mut service, NodeKind::Compressor);
    let edit = |parameter, value| GraphEdit::SetSidechainParameter {
        node,
        processor: DynamicsProcessor::Compressor,
        parameter,
        value,
    };
    // Value edits never prepare anything, matching SetCompressor: the set
    // still holds exactly what the node's own structural add marked.
    assert_eq!(service.snapshot().preparing_nodes, vec![node]);
    service
        .edit(edit(
            SidechainParameter::HpfFreq,
            BuiltinValue::Float(120.0),
        ))
        .unwrap();
    assert_eq!(service.snapshot().preparing_nodes, vec![node]);
    // A different parameter opens a new undo step; undo of the link edit
    // leaves the hpf frequency in place.
    service
        .edit(edit(SidechainParameter::Link, BuiltinValue::Float(0.5)))
        .unwrap();
    assert!(service.undo());
    let state = sidechain_state(&service, node, DynamicsProcessor::Compressor);
    assert_eq!(state.hpf_freq_hz, 120.0);
    assert_eq!(state.stereo_link, 1.0);
    // Rapid same-parameter edits coalesce into one undo step.
    service
        .edit(edit(
            SidechainParameter::HpfFreq,
            BuiltinValue::Float(200.0),
        ))
        .unwrap();
    service
        .edit(edit(
            SidechainParameter::HpfFreq,
            BuiltinValue::Float(300.0),
        ))
        .unwrap();
    assert!(service.undo());
    let state = sidechain_state(&service, node, DynamicsProcessor::Compressor);
    assert_eq!(state.hpf_freq_hz, 120.0);
}

#[test]
fn compressor_prepares_the_sidechain_initial_values_from_state() {
    use moiren_engine::host::{NodeConfig, ParameterTarget};
    use moiren_engine::processor::Compressor;

    let mut service = ServiceGraph::default();
    let compressor = dynamics_node(&mut service, NodeKind::Compressor);
    for (parameter, value) in [
        (SidechainParameter::Source, BuiltinValue::Int(1)),
        (SidechainParameter::Audition, BuiltinValue::Bool(true)),
        (SidechainParameter::HpfEnabled, BuiltinValue::Bool(true)),
        (SidechainParameter::HpfFreq, BuiltinValue::Float(120.0)),
        (SidechainParameter::LpfEnabled, BuiltinValue::Bool(true)),
        (SidechainParameter::LpfFreq, BuiltinValue::Float(8000.0)),
        (SidechainParameter::Link, BuiltinValue::Float(0.5)),
    ] {
        service
            .edit(GraphEdit::SetSidechainParameter {
                node: compressor,
                processor: DynamicsProcessor::Compressor,
                parameter,
                value,
            })
            .unwrap();
    }
    let (_, sink) = io_ids(&service);
    service
        .edit(GraphEdit::BindOutput {
            node: sink,
            endpoint_id: "output".into(),
        })
        .unwrap();
    let project = service.preparation().engine_project(256).unwrap();
    let NodeConfig::Compressor(_) = &project.nodes[&compressor] else {
        panic!("compressor config");
    };
    // The ten existing float parameters, then the seven sidechain values,
    // all straight from the state.
    let sidechain = service
        .snapshot()
        .node(compressor)
        .unwrap()
        .compressor
        .sidechain;
    let expected: Vec<_> = SidechainParameter::ALL
        .into_iter()
        .map(|parameter| {
            (
                parameter.id(DynamicsProcessor::Compressor),
                parameter.get(&sidechain).param_value(),
            )
        })
        .collect();
    let prepared: Vec<_> = project
        .parameters
        .iter()
        .filter_map(|desired| match desired.target {
            ParameterTarget::Node { node, parameter } if node == compressor => {
                Some((parameter, desired.value))
            }
            _ => None,
        })
        .collect();
    assert_eq!(prepared.len(), CompressorParameter::ALL.len() + 7);
    assert!(expected.iter().all(|pair| prepared.contains(pair)));
    assert_eq!(
        prepared.last().copied().unwrap().0,
        Compressor::SC_LINK,
        "the sidechain parameters follow the float parameters"
    );
}

#[test]
fn gate_and_limiter_prepare_full_initial_values_from_state() {
    use moiren_core::protocol::ParamValue;
    use moiren_engine::host::{NodeConfig, ParameterTarget};
    use moiren_engine::processor::{Gate, Limiter};

    let mut service = ServiceGraph::default();
    let gate = dynamics_node(&mut service, NodeKind::Gate);
    let limiter = dynamics_node(&mut service, NodeKind::Limiter);
    // Push every kernel parameter off its default: the seven direct Gate
    // floats, the invert switch, the three Limiter floats, and both
    // sidechain fronts.
    for (node, parameter, value) in [
        (gate, BuiltinParameter::GateThreshold, -35.0),
        (gate, BuiltinParameter::GateAttack, 3.0),
        (gate, BuiltinParameter::GateRelease, 250.0),
        (gate, BuiltinParameter::GateHold, 30.0),
        (gate, BuiltinParameter::GateRange, -60.0),
        (gate, BuiltinParameter::GateRatio, 4.0),
        (gate, BuiltinParameter::GateKnee, 12.0),
        (limiter, BuiltinParameter::LimiterThreshold, -4.0),
        (limiter, BuiltinParameter::LimiterRelease, 200.0),
        (limiter, BuiltinParameter::LimiterInputGain, 3.0),
    ] {
        service
            .edit(GraphEdit::SetBuiltinParameter {
                node,
                parameter,
                value,
            })
            .unwrap();
    }
    service
        .edit(GraphEdit::SetGateDuck {
            node: gate,
            enabled: true,
        })
        .unwrap();
    for (node, processor) in [
        (gate, DynamicsProcessor::Gate),
        (limiter, DynamicsProcessor::Limiter),
    ] {
        for (parameter, value) in [
            (SidechainParameter::Source, BuiltinValue::Int(2)),
            (SidechainParameter::Audition, BuiltinValue::Bool(true)),
            (SidechainParameter::HpfEnabled, BuiltinValue::Bool(true)),
            (SidechainParameter::HpfFreq, BuiltinValue::Float(120.0)),
            (SidechainParameter::LpfEnabled, BuiltinValue::Bool(true)),
            (SidechainParameter::LpfFreq, BuiltinValue::Float(8000.0)),
            (SidechainParameter::Link, BuiltinValue::Float(0.5)),
        ] {
            service
                .edit(GraphEdit::SetSidechainParameter {
                    node,
                    processor,
                    parameter,
                    value,
                })
                .unwrap();
        }
    }
    let (_, sink) = io_ids(&service);
    service
        .edit(GraphEdit::BindOutput {
            node: sink,
            endpoint_id: "output".into(),
        })
        .unwrap();
    let project = service.preparation().engine_project(256).unwrap();
    let NodeConfig::Gate(_) = &project.nodes[&gate] else {
        panic!("gate config");
    };
    let NodeConfig::Limiter(_) = &project.nodes[&limiter] else {
        panic!("limiter config");
    };
    // Literal expectations, keyed by the engine's named constants in the
    // kernels' own table order: fifteen Gate entries, ten Limiter entries,
    // nothing else targeting these nodes.
    let expected_gate = vec![
        (Gate::THRESHOLD, ParamValue::Float(-35.0)),
        (Gate::ATTACK, ParamValue::Float(3.0)),
        (Gate::RELEASE, ParamValue::Float(250.0)),
        (Gate::HOLD, ParamValue::Float(30.0)),
        (Gate::RANGE, ParamValue::Float(-60.0)),
        (Gate::RATIO, ParamValue::Float(4.0)),
        (Gate::KNEE, ParamValue::Float(12.0)),
        (Gate::DUCK, ParamValue::Bool(true)),
        (Gate::SC_SOURCE, ParamValue::Int(2)),
        (Gate::SC_AUDITION, ParamValue::Bool(true)),
        (Gate::SC_HPF_ENABLED, ParamValue::Bool(true)),
        (Gate::SC_HPF_FREQ, ParamValue::Float(120.0)),
        (Gate::SC_LPF_ENABLED, ParamValue::Bool(true)),
        (Gate::SC_LPF_FREQ, ParamValue::Float(8000.0)),
        (Gate::SC_LINK, ParamValue::Float(0.5)),
    ];
    let expected_limiter = vec![
        (Limiter::THRESHOLD, ParamValue::Float(-4.0)),
        (Limiter::RELEASE, ParamValue::Float(200.0)),
        (Limiter::INPUT_GAIN, ParamValue::Float(3.0)),
        (Limiter::SC_SOURCE, ParamValue::Int(2)),
        (Limiter::SC_AUDITION, ParamValue::Bool(true)),
        (Limiter::SC_HPF_ENABLED, ParamValue::Bool(true)),
        (Limiter::SC_HPF_FREQ, ParamValue::Float(120.0)),
        (Limiter::SC_LPF_ENABLED, ParamValue::Bool(true)),
        (Limiter::SC_LPF_FREQ, ParamValue::Float(8000.0)),
        (Limiter::SC_LINK, ParamValue::Float(0.5)),
    ];
    let prepared = |node| {
        project
            .parameters
            .iter()
            .filter_map(|desired| match desired.target {
                ParameterTarget::Node {
                    node: target,
                    parameter,
                } if target == node => Some((parameter, desired.value)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(prepared(gate), expected_gate);
    assert_eq!(prepared(limiter), expected_limiter);
}

#[test]
fn gate_and_limiter_configs_stay_static_across_parameter_edits() {
    use moiren_core::protocol::ParamValue;
    use moiren_engine::host::ParameterTarget;
    use moiren_engine::processor::{Gate, Limiter};

    let mut service = ServiceGraph::default();
    let gate = dynamics_node(&mut service, NodeKind::Gate);
    let limiter = dynamics_node(&mut service, NodeKind::Limiter);
    let (_, sink) = io_ids(&service);
    service
        .edit(GraphEdit::BindOutput {
            node: sink,
            endpoint_id: "output".into(),
        })
        .unwrap();
    let prepare = |service: &ServiceGraph| service.preparation().engine_project(256).unwrap();
    let baseline = prepare(&service);
    let gate_config = baseline.nodes[&gate].clone();
    let limiter_config = baseline.nodes[&limiter].clone();
    // A float, another float, a bool and a sidechain value are all live
    // edits: none may change the prepared static shape, or any structural
    // rebuild and full prepare would drop the processors' state.
    let edits = [
        (
            GraphEdit::SetBuiltinParameter {
                node: gate,
                parameter: BuiltinParameter::GateThreshold,
                value: -30.0,
            },
            ParameterTarget::Node {
                node: gate,
                parameter: Gate::THRESHOLD,
            },
            ParamValue::Float(-30.0),
        ),
        (
            GraphEdit::SetBuiltinParameter {
                node: gate,
                parameter: BuiltinParameter::GateRatio,
                value: 4.0,
            },
            ParameterTarget::Node {
                node: gate,
                parameter: Gate::RATIO,
            },
            ParamValue::Float(4.0),
        ),
        (
            GraphEdit::SetGateDuck {
                node: gate,
                enabled: true,
            },
            ParameterTarget::Node {
                node: gate,
                parameter: Gate::DUCK,
            },
            ParamValue::Bool(true),
        ),
        (
            GraphEdit::SetSidechainParameter {
                node: limiter,
                processor: DynamicsProcessor::Limiter,
                parameter: SidechainParameter::Link,
                value: BuiltinValue::Float(0.5),
            },
            ParameterTarget::Node {
                node: limiter,
                parameter: Limiter::SC_LINK,
            },
            ParamValue::Float(0.5),
        ),
    ];
    for (edit, target, value) in edits {
        service.edit(edit.clone()).unwrap();
        let project = prepare(&service);
        assert_eq!(project.nodes[&gate], gate_config, "{edit:?}");
        assert_eq!(project.nodes[&limiter], limiter_config, "{edit:?}");
        assert!(
            gate_config.same_structure(&project.nodes[&gate]),
            "{edit:?}"
        );
        let desired = project
            .parameters
            .iter()
            .find(|desired| desired.target == target)
            .unwrap_or_else(|| panic!("{target:?} missing after {edit:?}"));
        assert_eq!(desired.value, value, "{edit:?}");
    }
}

#[test]
fn builtin_state_none_prepares_default_gate_and_limiter_shapes_and_values() {
    use moiren_core::protocol::ParamValue;
    use moiren_engine::host::{NodeConfig, ParameterTarget};
    use moiren_engine::processor::{Gate, GateSettings, Limiter, LimiterSettings};

    let mut service = ServiceGraph::default();
    let gate = dynamics_node(&mut service, NodeKind::Gate);
    let limiter = dynamics_node(&mut service, NodeKind::Limiter);
    let (_, sink) = io_ids(&service);
    service
        .edit(GraphEdit::BindOutput {
            node: sink,
            endpoint_id: "output".into(),
        })
        .unwrap();
    // Older documents store no builtin state. Rebuild the candidate with
    // `None` states so preparation resolves the defaults through
    // `BuiltinState::resolved`.
    let snapshot = service.snapshot();
    let mut nodes = snapshot.nodes.clone();
    for state in &mut nodes {
        if state.id == gate || state.id == limiter {
            state.builtin = BuiltinState::None;
        }
    }
    service.replace(snapshot.graph, nodes).unwrap();
    assert_eq!(
        service.snapshot().node(gate).unwrap().builtin,
        BuiltinState::None
    );

    let project = service.preparation().engine_project(256).unwrap();
    assert_eq!(
        project.nodes[&gate],
        NodeConfig::Gate(GateSettings::default())
    );
    assert_eq!(
        project.nodes[&limiter],
        NodeConfig::Limiter(LimiterSettings::default())
    );
    let expected_gate = vec![
        (Gate::THRESHOLD, ParamValue::Float(-40.0)),
        (Gate::ATTACK, ParamValue::Float(1.0)),
        (Gate::RELEASE, ParamValue::Float(100.0)),
        (Gate::HOLD, ParamValue::Float(10.0)),
        (Gate::RANGE, ParamValue::Float(-80.0)),
        (Gate::RATIO, ParamValue::Float(100.0)),
        (Gate::KNEE, ParamValue::Float(0.0)),
        (Gate::DUCK, ParamValue::Bool(false)),
        (Gate::SC_SOURCE, ParamValue::Int(0)),
        (Gate::SC_AUDITION, ParamValue::Bool(false)),
        (Gate::SC_HPF_ENABLED, ParamValue::Bool(false)),
        (Gate::SC_HPF_FREQ, ParamValue::Float(80.0)),
        (Gate::SC_LPF_ENABLED, ParamValue::Bool(false)),
        (Gate::SC_LPF_FREQ, ParamValue::Float(12_000.0)),
        (Gate::SC_LINK, ParamValue::Float(1.0)),
    ];
    let expected_limiter = vec![
        (Limiter::THRESHOLD, ParamValue::Float(-1.0)),
        (Limiter::RELEASE, ParamValue::Float(50.0)),
        (Limiter::INPUT_GAIN, ParamValue::Float(0.0)),
        (Limiter::SC_SOURCE, ParamValue::Int(0)),
        (Limiter::SC_AUDITION, ParamValue::Bool(false)),
        (Limiter::SC_HPF_ENABLED, ParamValue::Bool(false)),
        (Limiter::SC_HPF_FREQ, ParamValue::Float(80.0)),
        (Limiter::SC_LPF_ENABLED, ParamValue::Bool(false)),
        (Limiter::SC_LPF_FREQ, ParamValue::Float(12_000.0)),
        (Limiter::SC_LINK, ParamValue::Float(1.0)),
    ];
    let prepared = |node| {
        project
            .parameters
            .iter()
            .filter_map(|desired| match desired.target {
                ParameterTarget::Node {
                    node: target,
                    parameter,
                } if target == node => Some((parameter, desired.value)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(prepared(gate), expected_gate);
    assert_eq!(prepared(limiter), expected_limiter);
}

#[test]
fn validate_node_state_still_rejects_invalid_gate_and_limiter_settings() {
    use moiren_engine::processor::{GateSettings, LimiterSettings};
    let mut service = ServiceGraph::default();
    let gate = dynamics_node(&mut service, NodeKind::Gate);
    let limiter = dynamics_node(&mut service, NodeKind::Limiter);
    // Probes are real nodes' states carrying non-default valid settings, so
    // a rejection below can only come from the settings themselves: static
    // default configs never relaxed the validation.
    let mut gate_probe = service.snapshot().node(gate).unwrap().clone();
    gate_probe.builtin = BuiltinState::Gate(GateSettings {
        threshold_db: -35.0,
        ratio: 4.0,
        ..GateSettings::default()
    });
    let mut limiter_probe = service.snapshot().node(limiter).unwrap().clone();
    limiter_probe.builtin = BuiltinState::Limiter(LimiterSettings {
        threshold_db: -4.0,
        ..LimiterSettings::default()
    });
    let validate_gate = |state: &GraphNodeState| validate_node_state(state, NodeKind::Gate, 2, 2);
    let validate_limiter =
        |state: &GraphNodeState| validate_node_state(state, NodeKind::Limiter, 2, 2);
    assert!(validate_gate(&gate_probe).is_ok());
    assert!(validate_limiter(&limiter_probe).is_ok());
    let gate_settings = *gate_probe.builtin.gate().unwrap();
    let limiter_settings = *limiter_probe.builtin.limiter().unwrap();
    for ratio in [0.5, 101.0] {
        let mut state = gate_probe.clone();
        state.builtin = BuiltinState::Gate(GateSettings {
            ratio,
            ..gate_settings
        });
        assert!(validate_gate(&state).is_err(), "ratio {ratio}");
    }
    let mut state = gate_probe.clone();
    state.builtin = BuiltinState::Gate(GateSettings {
        threshold_db: f64::NAN,
        ..gate_settings
    });
    assert!(validate_gate(&state).is_err(), "NaN threshold");
    let mut state = limiter_probe.clone();
    state.builtin = BuiltinState::Limiter(LimiterSettings {
        threshold_db: f64::NAN,
        ..limiter_settings
    });
    assert!(validate_limiter(&state).is_err(), "NaN threshold");
}

#[test]
fn validate_node_state_rejects_invalid_sidechain_settings() {
    use moiren_engine::processor::{GateSettings, SidechainSettings};
    let mut service = ServiceGraph::default();
    let compressor = dynamics_node(&mut service, NodeKind::Compressor);
    let gate = dynamics_node(&mut service, NodeKind::Gate);
    let snapshot = service.snapshot();
    // Probe states taken from real nodes of the right kind, so a rejection
    // below can only come from the sidechain settings.
    let compressor_state = snapshot.node(compressor).unwrap().clone();
    let gate_state = snapshot.node(gate).unwrap().clone();
    let validate = |state: &GraphNodeState, kind| validate_node_state(state, kind, 2, 2);
    assert!(validate(&compressor_state, NodeKind::Compressor).is_ok());
    assert!(validate(&gate_state, NodeKind::Gate).is_ok());
    for sidechain in [
        SidechainSettings {
            hpf_freq_hz: 10.0,
            ..Default::default()
        },
        SidechainSettings {
            stereo_link: 1.5,
            ..Default::default()
        },
        SidechainSettings {
            stereo_link: f64::NAN,
            ..Default::default()
        },
    ] {
        let mut state = compressor_state.clone();
        state.compressor.sidechain = sidechain;
        assert!(
            validate(&state, NodeKind::Compressor).is_err(),
            "{sidechain:?}"
        );
        // Dynamics processors with builtin settings share the same contract.
        let mut state = gate_state.clone();
        state.builtin = BuiltinState::Gate(GateSettings {
            sidechain,
            ..Default::default()
        });
        assert!(validate(&state, NodeKind::Gate).is_err(), "{sidechain:?}");
    }
}

#[test]
fn gate_ratio_and_knee_edits_update_state_and_the_realtime_channel() {
    use moiren_core::protocol::ParamValue;
    use moiren_engine::{host::ParameterTarget, processor::Gate};

    let mut service = ServiceGraph::default();
    let gate = dynamics_node(&mut service, NodeKind::Gate);
    let edit = |parameter, value| GraphEdit::SetBuiltinParameter {
        node: gate,
        parameter,
        value,
    };

    let ratio = edit(BuiltinParameter::GateRatio, 4.0);
    assert!(
        !service.edit(ratio.clone()).unwrap(),
        "ratio is a value edit"
    );
    let state = *service
        .snapshot()
        .node(gate)
        .unwrap()
        .builtin
        .gate()
        .unwrap();
    assert_eq!(state.ratio, 4.0);
    assert_eq!(state.knee_db, 0.0);
    // Exactly one live intent, keyed by the engine's named constant.
    assert_eq!(
        edit_parameter_values(&ratio),
        vec![(
            ParameterTarget::Node {
                node: gate,
                parameter: Gate::RATIO
            },
            ParamValue::Float(4.0)
        )]
    );

    let knee = edit(BuiltinParameter::GateKnee, 12.0);
    assert!(!service.edit(knee.clone()).unwrap(), "knee is a value edit");
    let state = *service
        .snapshot()
        .node(gate)
        .unwrap()
        .builtin
        .gate()
        .unwrap();
    assert_eq!(state.knee_db, 12.0);
    assert_eq!(state.ratio, 4.0, "the ratio edit survives the knee edit");
    assert_eq!(
        edit_parameter_values(&knee),
        vec![(
            ParameterTarget::Node {
                node: gate,
                parameter: Gate::KNEE
            },
            ParamValue::Float(12.0)
        )]
    );
}

#[test]
fn gate_parameter_edits_reject_other_nodes_and_processors_transactionally() {
    let mut service = ServiceGraph::default();
    let limiter = dynamics_node(&mut service, NodeKind::Limiter);
    let compressor = dynamics_node(&mut service, NodeKind::Compressor);
    let (source, _) = io_ids(&service);
    let before = service.snapshot();
    for rejected in [
        // The gate ratio and knee belong to no other processor, and
        // non-dynamics nodes carry no gate at all.
        GraphEdit::SetBuiltinParameter {
            node: limiter,
            parameter: BuiltinParameter::GateRatio,
            value: 4.0,
        },
        GraphEdit::SetBuiltinParameter {
            node: source,
            parameter: BuiltinParameter::GateKnee,
            value: 12.0,
        },
        // The duck switch exists only on Gate nodes.
        GraphEdit::SetGateDuck {
            node: limiter,
            enabled: true,
        },
        GraphEdit::SetGateDuck {
            node: compressor,
            enabled: true,
        },
        GraphEdit::SetGateDuck {
            node: source,
            enabled: true,
        },
    ] {
        assert!(service.edit(rejected).is_err(), "edit must be rejected");
        assert_eq!(service.snapshot().nodes, before.nodes, "state unchanged");
        assert_eq!(
            service.snapshot().candidate_revision,
            before.candidate_revision
        );
    }
    // The duck rejection names the switch and the only node kind that has it.
    let cause = service
        .edit(GraphEdit::SetGateDuck {
            node: compressor,
            enabled: true,
        })
        .unwrap_err();
    assert!(cause.contains("Duck"), "{cause}");
}

#[test]
fn gate_ratio_knee_and_duck_edits_stay_non_structural_with_own_undo_steps() {
    let mut service = ServiceGraph::default();
    let gate = dynamics_node(&mut service, NodeKind::Gate);
    // Value edits never prepare anything, matching SetCompressor: the set
    // still holds exactly what the node's own structural add marked.
    assert_eq!(service.snapshot().preparing_nodes, vec![gate]);
    let preparing = service.snapshot().preparing_nodes.clone();
    for edit in [
        GraphEdit::SetBuiltinParameter {
            node: gate,
            parameter: BuiltinParameter::GateRatio,
            value: 4.0,
        },
        GraphEdit::SetBuiltinParameter {
            node: gate,
            parameter: BuiltinParameter::GateKnee,
            value: 12.0,
        },
        GraphEdit::SetGateDuck {
            node: gate,
            enabled: true,
        },
    ] {
        assert!(!service.edit(edit).unwrap(), "value edit");
        assert_eq!(
            service.snapshot().preparing_nodes,
            preparing,
            "preparing set unchanged"
        );
    }
    // Ratio, knee and duck carry distinct undo keys, so one undo only takes
    // the duck switch back and keeps the two expander parameters.
    assert!(service.undo());
    let state = *service
        .snapshot()
        .node(gate)
        .unwrap()
        .builtin
        .gate()
        .unwrap();
    assert!(!state.duck);
    assert_eq!(state.ratio, 4.0);
    assert_eq!(state.knee_db, 12.0);
}

#[test]
fn gate_ratio_and_knee_undo_keys_differ_from_each_other_and_from_duck() {
    let mut graph = moiren_core::graph::LogicalGraph::new();
    let node = graph
        .create_node(NodeKind::Gate, 2)
        .expect("throwaway gate node");
    let ratio = GraphEdit::SetBuiltinParameter {
        node,
        parameter: BuiltinParameter::GateRatio,
        value: 4.0,
    }
    .undo_key()
    .expect("value edits coalesce");
    let knee = GraphEdit::SetBuiltinParameter {
        node,
        parameter: BuiltinParameter::GateKnee,
        value: 12.0,
    }
    .undo_key()
    .expect("value edits coalesce");
    let duck = GraphEdit::SetGateDuck {
        node,
        enabled: true,
    }
    .undo_key()
    .expect("value edits coalesce");
    assert_ne!(ratio, knee);
    assert_ne!(ratio, duck);
    assert_ne!(knee, duck);
}

#[test]
fn validate_node_state_rejects_gate_ratio_and_knee_outside_their_domains() {
    use moiren_engine::processor::GateSettings;
    let mut service = ServiceGraph::default();
    let gate = dynamics_node(&mut service, NodeKind::Gate);
    // The probe is the real Gate node's state, so a rejection below can only
    // come from the ratio / knee domains.
    let probe = service.snapshot().node(gate).unwrap().clone();
    let validate = |state: &GraphNodeState| validate_node_state(state, NodeKind::Gate, 2, 2);
    assert!(validate(&probe).is_ok());
    for ratio in [0.5, 101.0] {
        let mut state = probe.clone();
        state.builtin = BuiltinState::Gate(GateSettings {
            ratio,
            ..Default::default()
        });
        assert!(validate(&state).is_err(), "ratio {ratio}");
    }
    for knee in [-1.0, 61.0] {
        let mut state = probe.clone();
        state.builtin = BuiltinState::Gate(GateSettings {
            knee_db: knee,
            ..Default::default()
        });
        assert!(validate(&state).is_err(), "knee {knee}");
    }
}

#[test]
fn default_project_resolves_processing_rate_and_profile_buffers() {
    use crate::service::{AudioLatencyProfile, AudioSettings};
    use moiren_engine::host::NodeConfig;
    let mut service = ServiceGraph::default();
    let (source, sink) = io_ids(&service);
    service
        .edit(GraphEdit::BindSource {
            node: source,
            source: InputSelection::Physical {
                endpoint_id: "native-44100-capture".into(),
            },
        })
        .unwrap();
    service
        .edit(GraphEdit::BindOutput {
            node: sink,
            endpoint_id: "native-render".into(),
        })
        .unwrap();
    let preparation = service.preparation();
    let project = preparation.engine_project(256).unwrap();
    let NodeConfig::Input(input) = &project.nodes[&source] else {
        panic!("input");
    };
    let NodeConfig::Output(output) = &project.nodes[&sink] else {
        panic!("output");
    };
    assert_eq!(input.device.hardware_sample_rate, Some(48_000));
    assert_eq!(output.device.hardware_sample_rate, Some(48_000));
    assert_eq!(input.device.period_frames, None);
    assert_eq!(output.device.period_frames, None);
    // Profiles map to a device buffer request on the power-of-two presets.
    let balanced = preparation
        .configured_engine_project(
            256,
            &AudioSettings::default(),
            AudioLatencyProfile::Balanced,
        )
        .unwrap();
    let NodeConfig::Input(input) = &balanced.nodes[&source] else {
        panic!("input");
    };
    let NodeConfig::Output(output) = &balanced.nodes[&sink] else {
        panic!("output");
    };
    assert_eq!(input.device.period_frames, Some(512));
    assert_eq!(output.device.period_frames, Some(512));
    // Explicit device buffers win over the profile mapping.
    let mut explicit = AudioSettings::default();
    explicit.output.buffer_frames = Some(128);
    let mixed = preparation
        .configured_engine_project(256, &explicit, AudioLatencyProfile::Low)
        .unwrap();
    let NodeConfig::Input(input) = &mixed.nodes[&source] else {
        panic!("input");
    };
    let NodeConfig::Output(output) = &mixed.nodes[&sink] else {
        panic!("output");
    };
    assert_eq!(input.device.period_frames, Some(256));
    assert_eq!(output.device.period_frames, Some(128));
    let mut settings = AudioSettings::default();
    settings.processing.sample_rate = 96_000;
    let professional = preparation
        .configured_engine_project(256, &settings, AudioLatencyProfile::Compatible)
        .unwrap();
    let NodeConfig::Input(input) = &professional.nodes[&source] else {
        panic!("input");
    };
    let NodeConfig::Output(output) = &professional.nodes[&sink] else {
        panic!("output");
    };
    assert_eq!(input.device.hardware_sample_rate, Some(96_000));
    assert_eq!(output.device.hardware_sample_rate, Some(96_000));
}

#[test]
fn capture_only_and_empty_graphs_prepare_without_a_sink_or_summary() {
    use crate::service::{AudioLatencyProfile, AudioSettings};
    let mut service = ServiceGraph::default();
    let (source, sink) = io_ids(&service);
    service
        .edit(GraphEdit::BindSource {
            node: source,
            source: InputSelection::Tone {
                frequency_hz: 440.0,
            },
        })
        .unwrap();
    service.edit(GraphEdit::RemoveNode(sink)).unwrap();
    let preparation = service.preparation();
    // An output-free graph is a valid always-on project: it prepares for the
    // virtual clock and carries no two-endpoint legacy summary.
    preparation
        .configured_engine_project(
            256,
            &AudioSettings::default(),
            AudioLatencyProfile::Compatible,
        )
        .unwrap();
    assert_eq!(
        preparation.primary_io_nodes().unwrap(),
        (Some(source), None)
    );
    assert_eq!(
        service.managed_session_spec(None).unwrap(),
        None,
        "a virtual-clock project has no legacy summary"
    );
    // Dropping the input side as well still prepares: an empty graph runs.
    service.edit(GraphEdit::RemoveNode(source)).unwrap();
    let preparation = service.preparation();
    preparation
        .configured_engine_project(
            256,
            &AudioSettings::default(),
            AudioLatencyProfile::Compatible,
        )
        .unwrap();
    assert_eq!(preparation.primary_io_nodes().unwrap(), (None, None));
    assert_eq!(service.managed_session_spec(None).unwrap(), None);
}

#[test]
fn configured_project_resolves_each_endpoint_and_preserves_clock_roles() {
    use crate::service::{
        AudioBackend, AudioLatencyProfile, AudioSettings, SampleFormat, StreamSettings,
    };
    use moiren_engine::{
        boundary::ClockRole,
        host::NodeConfig,
        node::{DeviceMode, InputSource},
    };
    let driver = "asio:{01234567-89AB-CDEF-0123-456789ABCDEF}";
    let mut service = ServiceGraph::default();
    let (source, sink) = io_ids(&service);
    service
        .edit(GraphEdit::BindSource {
            node: source,
            source: InputSelection::Physical {
                endpoint_id: driver.into(),
            },
        })
        .unwrap();
    service
        .edit(GraphEdit::BindOutput {
            node: sink,
            endpoint_id: driver.into(),
        })
        .unwrap();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Sink,
            channels: 2,
        })
        .unwrap();
    let second = service.snapshot().graph.nodes()[2].id();
    service
        .edit(GraphEdit::BindOutput {
            node: second,
            endpoint_id: "follower".into(),
        })
        .unwrap();
    let mut settings = AudioSettings {
        backend: AudioBackend::Wasapi,
        ..AudioSettings::default()
    };
    settings.processing.sample_rate = 88_200;
    settings.input = StreamSettings {
        sample_rate: Some(44_100),
        format: SampleFormat::Pcm16,
        buffer_frames: Some(128),
        mode: DeviceMode::Exclusive,
    };
    settings.output.format = SampleFormat::Float32;
    let input_override = StreamSettings {
        sample_rate: Some(96_000),
        format: SampleFormat::Pcm24,
        buffer_frames: Some(512),
        mode: DeviceMode::Exclusive,
    };
    let output_override = StreamSettings {
        sample_rate: Some(48_000),
        format: SampleFormat::Pcm32,
        buffer_frames: Some(1024),
        mode: DeviceMode::Exclusive,
    };
    settings
        .input_overrides
        .insert(driver.into(), input_override);
    settings
        .output_overrides
        .insert(driver.into(), output_override);
    let preparation = service.preparation();
    let project = preparation
        .configured_engine_project(256, &settings, AudioLatencyProfile::Compatible)
        .unwrap();
    assert_eq!(project.processing.engine.processing_sr, 88_200.0);
    assert_eq!(project.processing.engine.max_block_frames, 256);
    let NodeConfig::Input(input) = &project.nodes[&source] else {
        panic!("physical input");
    };
    assert!(matches!(input.source, InputSource::Physical(_)));
    assert_eq!(
        input.device,
        input_override.device_options(AudioBackend::Asio, 88_200, ClockRole::Follower)
    );
    for (node, backend, stream, role) in [
        (sink, AudioBackend::Asio, output_override, ClockRole::Master),
        (
            second,
            AudioBackend::Wasapi,
            settings.output,
            ClockRole::Follower,
        ),
    ] {
        let NodeConfig::Output(output) = &project.nodes[&node] else {
            panic!("physical output");
        };
        assert_eq!(output.device, stream.device_options(backend, 88_200, role));
    }
    settings.backend = AudioBackend::Asio;
    let unchanged = preparation
        .configured_engine_project(256, &settings, AudioLatencyProfile::Compatible)
        .unwrap();
    assert_eq!(unchanged.nodes, project.nodes);
    settings.input_overrides.remove(driver);
    let reset = preparation
        .configured_engine_project(256, &settings, AudioLatencyProfile::Compatible)
        .unwrap();
    let NodeConfig::Input(input) = &reset.nodes[&source] else {
        panic!("physical input");
    };
    assert_eq!(
        input.device,
        settings
            .input
            .device_options(AudioBackend::Asio, 88_200, ClockRole::Follower)
    );
}

#[test]
fn configured_project_reports_the_second_asio_driver_at_its_node() {
    use crate::service::{AudioLatencyProfile, AudioSettings};

    let mut service = ServiceGraph::default();
    let (source, sink) = io_ids(&service);
    service
        .edit(GraphEdit::BindSource {
            node: source,
            source: InputSelection::Physical {
                endpoint_id: "asio:{01234567-89AB-CDEF-0123-456789ABCDEF}".into(),
            },
        })
        .unwrap();
    service
        .edit(GraphEdit::BindOutput {
            node: sink,
            endpoint_id: "asio:{11234567-89AB-CDEF-0123-456789ABCDEF}".into(),
        })
        .unwrap();
    let failure = service
        .preparation()
        .configured_engine_project(
            256,
            &AudioSettings::default(),
            AudioLatencyProfile::Compatible,
        )
        .unwrap_err();
    assert_eq!(failure.node, Some(sink));
    assert_eq!(failure.cause, "Only one ASIO driver can be used in a graph");
}

#[test]
fn software_tone_does_not_inherit_physical_stream_options() {
    use crate::service::{
        AudioBackend, AudioLatencyProfile, AudioSettings, SampleFormat, StreamSettings,
    };
    use moiren_engine::{host::NodeConfig, node::DeviceMode};
    let mut service = ServiceGraph::default();
    let (source, sink) = io_ids(&service);
    service
        .edit(GraphEdit::BindOutput {
            node: sink,
            endpoint_id: "render".into(),
        })
        .unwrap();
    let mut settings = AudioSettings {
        backend: AudioBackend::Asio,
        ..AudioSettings::default()
    };
    settings.processing.sample_rate = 44_100;
    settings.input = StreamSettings {
        mode: DeviceMode::Exclusive,
        sample_rate: Some(96_000),
        format: SampleFormat::Pcm24,
        buffer_frames: Some(64),
    };
    service
        .edit(GraphEdit::BindSource {
            node: source,
            source: InputSelection::Tone {
                frequency_hz: 440.0,
            },
        })
        .unwrap();
    let project = service
        .preparation()
        .configured_engine_project(256, &settings, AudioLatencyProfile::Compatible)
        .unwrap();
    assert_eq!(project.processing.engine.processing_sr, 44_100.0);
    let NodeConfig::Input(input) = &project.nodes[&source] else {
        panic!("input");
    };
    assert_eq!(input.device.backend, AudioBackend::Wasapi);
    assert_eq!(input.device.mode, DeviceMode::Shared);
    assert_eq!(input.device.period_frames, None);
    assert_eq!(input.device.hardware_sample_rate, None);
    assert_eq!(input.device.sample_format, SampleFormat::Native);
}

#[test]
fn managed_project_translates_every_io_and_stereo_parameter() {
    use moiren_core::protocol::ParamValue;
    use moiren_engine::host::{NodeConfig, ParameterTarget};
    use moiren_engine::processor::Pan;
    let mut service = ServiceGraph::default();
    let (_, sink) = io_ids(&service);
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Pan,
            channels: 2,
        })
        .unwrap();
    let pan = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|n| n.kind() == NodeKind::Pan)
        .unwrap()
        .id();
    service
        .edit(GraphEdit::BindOutput {
            node: sink,
            endpoint_id: "first".into(),
        })
        .unwrap();
    service
        .edit(GraphEdit::SetMono {
            node: pan,
            mono: true,
        })
        .unwrap();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Source,
            channels: 2,
        })
        .unwrap();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Sink,
            channels: 2,
        })
        .unwrap();
    let snapshot = service.snapshot();
    let extra_source = snapshot.graph.nodes()[3].id();
    let extra_sink = snapshot.graph.nodes()[4].id();
    service
        .edit(GraphEdit::BindSource {
            node: extra_source,
            source: InputSelection::Physical {
                endpoint_id: "capture".into(),
            },
        })
        .unwrap();
    service
        .edit(GraphEdit::BindOutput {
            node: extra_sink,
            endpoint_id: "second".into(),
        })
        .unwrap();
    let project = service.preparation().engine_project(256).unwrap();
    assert_eq!(
        project
            .nodes
            .values()
            .filter(|n| matches!(n, NodeConfig::Input(_)))
            .count(),
        2
    );
    assert_eq!(
        project
            .nodes
            .values()
            .filter(|n| matches!(n, NodeConfig::Output(_)))
            .count(),
        2
    );
    assert!(project.parameters.iter().any(|p| p.target
        == ParameterTarget::Node {
            node: pan,
            parameter: Pan::MONO
        }
        && p.value == ParamValue::Bool(true)));
    project.validate().unwrap();
}

#[test]
fn create_virtual_playback_and_bind_is_one_undo_step() {
    let mut service = ServiceGraph::default();
    let (source, sink) = io_ids(&service);
    let endpoint_id = moiren_engine::node::VirtualEndpointId::from_bytes([0x43; 16]);
    let create = |node| GraphEdit::CreateVirtualPlayback {
        endpoint_id,
        node,
        name: "Moiren Games".into(),
    };
    assert!(service.edit(create(sink)).is_err());
    assert!(service.snapshot().exports.is_empty());
    let previous = service.snapshot().node(source).unwrap().source.clone();
    assert_eq!(service.edit(create(source)), Ok(true));
    let snapshot = service.snapshot();
    assert_eq!(snapshot.exports[0].binding, Some(source));
    assert_eq!(snapshot.node(source).unwrap().source, None);
    assert!(service.undo());
    let restored = service.snapshot();
    assert!(restored.exports.is_empty());
    assert_eq!(restored.node(source).unwrap().source, previous);
}

#[test]
fn clearing_virtual_io_releases_the_export_binding() {
    use crate::service::ExportDirection;
    for direction in [ExportDirection::Playback, ExportDirection::Microphone] {
        let mut service = ServiceGraph::default();
        let (source, sink) = io_ids(&service);
        let node = if direction == ExportDirection::Playback {
            source
        } else {
            sink
        };
        service
            .edit(GraphEdit::SetExports(vec![ExportIntent {
                endpoint_id: moiren_engine::node::VirtualEndpointId::from_bytes([0x42; 16]),
                direction,
                name: "Virtual IO".into(),
                channels: 2,
                enabled: true,
                binding: Some(node),
            }]))
            .unwrap();
        service.edit(GraphEdit::ClearBinding(node)).unwrap();
        assert_eq!(service.snapshot().exports[0].binding, None);
    }
}

#[test]
fn vad_exports_bind_to_opposite_app_io_directions_and_replace_physical_bindings_atomically() {
    use crate::service::{ExportDirection, ExportIntent};
    use moiren_engine::{
        host::NodeConfig,
        node::{InputSource, OutputTarget, VirtualEndpointId},
    };

    let mut service = ServiceGraph::default();
    let (source, sink) = io_ids(&service);
    service
        .edit(GraphEdit::BindSource {
            node: source,
            source: InputSelection::Physical {
                endpoint_id: "capture-device".into(),
            },
        })
        .unwrap();
    service
        .edit(GraphEdit::BindOutput {
            node: sink,
            endpoint_id: "render-device".into(),
        })
        .unwrap();

    let playback = VirtualEndpointId::from_bytes([0xa1; 16]);
    let microphone = VirtualEndpointId::from_bytes([0xa2; 16]);
    service
        .edit(GraphEdit::SetExports(vec![
            ExportIntent {
                endpoint_id: playback,
                direction: ExportDirection::Playback,
                name: "VAD Speaker".into(),
                channels: 2,
                enabled: true,
                binding: None,
            },
            ExportIntent {
                endpoint_id: microphone,
                direction: ExportDirection::Microphone,
                name: "VAD MIC".into(),
                channels: 2,
                enabled: true,
                binding: None,
            },
        ]))
        .unwrap();
    service
        .edit(GraphEdit::BindExport {
            endpoint_id: playback,
            node: Some(source),
        })
        .unwrap();
    service
        .edit(GraphEdit::BindExport {
            endpoint_id: microphone,
            node: Some(sink),
        })
        .unwrap();

    let snapshot = service.snapshot();
    assert_eq!(snapshot.node(source).unwrap().source, None);
    assert_eq!(snapshot.node(sink).unwrap().output_endpoint_id, None);
    assert_eq!(snapshot.exports[0].binding, Some(source));
    assert_eq!(snapshot.exports[1].binding, Some(sink));
    let project = service.preparation().engine_project(256).unwrap();
    let NodeConfig::Input(input) = &project.nodes[&source] else {
        panic!("expected input node");
    };
    assert!(
        matches!(input.source, InputSource::VirtualPlayback { endpoint_id } if endpoint_id == playback)
    );
    let NodeConfig::Output(output) = &project.nodes[&sink] else {
        panic!("expected output node");
    };
    assert!(
        matches!(output.target, OutputTarget::VirtualMicrophone { endpoint_id } if endpoint_id == microphone)
    );

    service
        .edit(GraphEdit::BindSource {
            node: source,
            source: InputSelection::Tone {
                frequency_hz: 440.0,
            },
        })
        .unwrap();
    service
        .edit(GraphEdit::BindOutput {
            node: sink,
            endpoint_id: "physical-output-again".into(),
        })
        .unwrap();
    assert!(
        service
            .snapshot()
            .exports
            .iter()
            .all(|export| export.binding.is_none())
    );
    let project = service.preparation().engine_project(256).unwrap();
    let NodeConfig::Output(output) = &project.nodes[&sink] else {
        panic!("expected physical output");
    };
    assert!(
        matches!(&output.target, OutputTarget::Physical(moiren_engine::node::EndpointSelector::PinnedEndpoint { endpoint_id, .. }) if endpoint_id == "physical-output-again")
    );
}

#[test]
fn vad_export_binding_rejects_wrong_node_shape_without_partial_changes() {
    use crate::service::{ExportDirection, ExportIntent};
    use moiren_engine::node::VirtualEndpointId;

    let mut service = ServiceGraph::default();
    let (source, sink) = io_ids(&service);
    let playback = VirtualEndpointId::from_bytes([0xb1; 16]);
    service
        .edit(GraphEdit::SetExports(vec![ExportIntent {
            endpoint_id: playback,
            direction: ExportDirection::Playback,
            name: "VAD Speaker".into(),
            channels: 2,
            enabled: true,
            binding: None,
        }]))
        .unwrap();
    let before = service.snapshot();
    assert!(
        service
            .edit(GraphEdit::BindExport {
                endpoint_id: playback,
                node: Some(sink),
            })
            .is_err()
    );
    let after = service.snapshot();
    assert_eq!(after.exports, before.exports);
    assert_eq!(after.nodes, before.nodes);
    assert_eq!(after.candidate_revision, before.candidate_revision);
    assert_ne!(source, sink);
}

fn io_ids(service: &ServiceGraph) -> (NodeId, NodeId) {
    let nodes = service.snapshot.graph.nodes();
    (nodes[0].id(), nodes[1].id())
}

fn splice_nodes(service: &mut ServiceGraph, kinds: &[NodeKind]) -> Vec<NodeId> {
    let (source, sink) = io_ids(service);
    let edge = service.snapshot.graph.edges()[0].id();
    service.edit(GraphEdit::Disconnect(edge)).unwrap();
    let mut added = Vec::with_capacity(kinds.len());
    for &kind in kinds {
        service
            .edit(GraphEdit::AddNode { kind, channels: 2 })
            .unwrap();
        added.push(service.snapshot.graph.nodes().last().unwrap().id());
    }
    let mut chain = Vec::with_capacity(kinds.len() + 2);
    chain.push(source);
    chain.extend_from_slice(&added);
    chain.push(sink);
    for pair in chain.windows(2) {
        let graph = &service.snapshot.graph;
        let out_port = graph.get_node(pair[0]).unwrap().outputs()[0].id();
        let in_port = graph.get_node(pair[1]).unwrap().inputs()[0].id();
        service
            .edit(GraphEdit::Connect {
                source: out_port,
                destination: in_port,
            })
            .unwrap();
    }
    service.clear_history();
    added
}

/// The default Sink strip starts muted; tests of downstream signal paths set
/// it back to unity so the rendered output reflects the path under test.
fn unmute_sink(service: &mut ServiceGraph) {
    let (_, sink) = io_ids(service);
    service
        .edit(GraphEdit::SetMixer {
            node: sink,
            state: MixerState::default(),
        })
        .unwrap();
}

#[test]
fn default_graph_is_direct_source_to_sink_and_mutes_sink_on_configure_session() {
    let mut service = ServiceGraph::default();
    let snapshot = service.snapshot();
    assert_eq!(snapshot.graph.nodes().len(), 2);
    assert_eq!(snapshot.graph.nodes()[0].kind(), NodeKind::Source);
    assert_eq!(snapshot.graph.nodes()[1].kind(), NodeKind::Sink);
    assert_eq!(snapshot.graph.edges().len(), 1);
    assert_eq!(
        snapshot.graph.edges()[0].src(),
        snapshot.graph.nodes()[0].id()
    );
    assert_eq!(
        snapshot.graph.edges()[0].dst(),
        snapshot.graph.nodes()[1].id()
    );
    assert!(snapshot.node_of_kind(NodeKind::Gain).is_none());
    assert!(snapshot.node_of_kind(NodeKind::Pan).is_none());

    let sink = snapshot.graph.nodes()[1].id();
    let spec = SessionSpec {
        source: InputSelection::Physical {
            endpoint_id: "input".into(),
        },
        output_endpoint_id: "output".into(),
        gain: 0.0,
        pan: -0.25,
        max_block_frames: 256,
    };
    service.configure_session(&spec).unwrap();
    let sink_state = service.snapshot().node(sink).unwrap().clone();
    assert_eq!(sink_state.mixer.gain, 0.0);
    assert_eq!(sink_state.mixer.balance, -0.25);
    let summary = service.session_spec(None).unwrap();
    assert_eq!(summary.gain, 0.0);
    assert_eq!(summary.pan, -0.25);
}

#[test]
fn default_graph_startup_is_muted_until_a_session_is_configured() {
    let service = ServiceGraph::default();
    let snapshot = service.snapshot();
    let source = snapshot.node_of_kind(NodeKind::Source).unwrap().1;
    let sink = snapshot.node_of_kind(NodeKind::Sink).unwrap().1;
    assert_eq!(
        source.mixer,
        MixerState::default(),
        "the source strip keeps the default mixer state"
    );
    assert_eq!(
        sink.mixer.gain, 0.0,
        "startup paths that skip configure_session must still start muted"
    );
    assert_eq!(sink.mixer.balance, 0.0);
}

fn render(service: &ServiceGraph) -> Vec<f32> {
    use moiren_engine::boundary::ConstantSource;
    use moiren_engine::{
        boundary::audio_bridge,
        compiler::{CompileConfig, compile},
        runtime::EngineConfig,
    };
    let preparation = service.preparation();
    let (Some(input), Some(sink)) = preparation.primary_io_nodes().expect("io nodes") else {
        panic!("io nodes");
    };
    let (writer, mut output) = audio_bridge(2, 32, 8 * 1024 * 1024).unwrap();
    let mut bindings = moiren_engine::compiler::NodeBindings::new();
    bindings
        .bind_source(
            input,
            ConstantSource {
                channels: 2,
                value: 1.0,
            },
        )
        .unwrap();
    bindings.bind_sink(sink, writer).unwrap();
    // Test-only binding for the kernels these tests exercise. Production
    // binding goes through the managed EngineHost project; Bus and IO kinds
    // need no kernel binding here.
    for (node, config) in preparation.mixer_configs() {
        bindings.bind_strip(node, config);
    }
    for node in preparation.graph.nodes() {
        let state = preparation
            .nodes
            .iter()
            .find(|state| state.id == node.id())
            .expect("validated node state");
        match node.kind() {
            NodeKind::Gain => bindings.bind_gain(node.id(), state.gain).unwrap(),
            NodeKind::Pan => {
                bindings
                    .bind_pan_with_stereo(node.id(), state.pan, state.mono, state.swap)
                    .unwrap();
            }
            _ => {}
        }
    }
    let config = CompileConfig {
        engine: EngineConfig {
            processing_sr: 48_000.0,
            max_block_frames: 32,
            max_events_per_block: 64,
        },
        audio_byte_budget: 8 * 1024 * 1024,
        plan_revision: service.snapshot.candidate_revision,
        timeline_epoch: timeline::next_epoch().expect("epoch"),
        control_capacity: 64,
        control_horizon_frames: 48_000,
    };
    let mut compiled = compile(&preparation.graph, bindings, config).unwrap();
    assert_eq!(
        compiled.engine.revision(),
        service.snapshot.candidate_revision
    );
    compiled.engine.render(8).unwrap();
    let mut samples = vec![0.0; 16];
    assert_eq!(
        output
            .read_interleaved(&mut samples)
            .unwrap()
            .transferred_frames,
        8
    );
    samples
}

#[test]
fn rejected_edits_are_atomic_and_do_not_consume_revision_or_node_ids() {
    let mut service = ServiceGraph::default();
    let (source, sink) = io_ids(&service);
    let before = service.snapshot();
    let output = before.graph.get_node(source).unwrap().outputs()[0].id();
    let input = before.graph.get_node(sink).unwrap().inputs()[0].id();
    assert!(
        service
            .edit(GraphEdit::Connect {
                source: output,
                destination: input
            })
            .is_err()
    );
    let after = service.snapshot();
    assert_eq!(before.graph, after.graph);
    assert_eq!(before.nodes, after.nodes);
    assert_eq!(before.candidate_revision, after.candidate_revision);
    assert!(after.last_error.is_some());
    assert!(
        service
            .edit(GraphEdit::SetMixer {
                node: sink,
                state: MixerState {
                    gain: f64::NAN,
                    ..Default::default()
                },
            })
            .is_err()
    );
    assert_eq!(before.graph, service.snapshot.graph);
}

#[test]
fn core_graph_rejections_record_category_keys_not_core_display_text() {
    let mut service = ServiceGraph::default();
    let (source, sink) = io_ids(&service);
    let before = service.snapshot();
    let source_out = before.graph.get_node(source).unwrap().outputs()[0].id();
    let sink_in = before.graph.get_node(sink).unwrap().inputs()[0].id();

    // Core `InputAlreadyConnected` used to reach the fault cause as its
    // developer Display sentence ("the input port already has an incoming
    // edge"); the closed rejection now projects to the catalogued category key.
    let cause = service
        .edit(GraphEdit::Connect {
            source: source_out,
            destination: sink_in,
        })
        .unwrap_err();
    assert_eq!(cause, "The route conflicts with the existing wiring");
    let after = service.snapshot();
    assert_eq!(after.last_error.as_deref(), Some(cause.as_str()));
    assert!(after.faults.iter().any(|fault| {
        fault.subject == GraphSubject::Route(source_out, sink_in) && fault.cause == cause
    }));
    assert_eq!(before.graph, after.graph);
    assert_eq!(before.nodes, after.nodes);
    assert_eq!(before.candidate_revision, after.candidate_revision);

    // The port helper's kind check yields core `FixedPortLayout`.
    let cause = service.edit(GraphEdit::AddBusInput(sink)).unwrap_err();
    assert_eq!(
        cause,
        "Only Bus inputs can be added or removed independently"
    );
    assert_eq!(
        service.snapshot().last_error.as_deref(),
        Some(cause.as_str())
    );
    assert!(
        service
            .snapshot()
            .faults
            .iter()
            .any(|fault| { fault.subject == GraphSubject::Node(sink) && fault.cause == cause })
    );

    // A missing node is `NodeNotFound`, categorised as a missing reference.
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Bus,
            channels: 2,
        })
        .unwrap();
    let gone = service.snapshot().graph.nodes().last().unwrap().id();
    service.edit(GraphEdit::RemoveNode(gone)).unwrap();
    let cause = service.edit(GraphEdit::RemoveNode(gone)).unwrap_err();
    assert_eq!(
        cause,
        "The edit names a node, port or route that is not in the graph"
    );

    // Hand-written arm sentences still print verbatim.
    let cause = service
        .edit(GraphEdit::SetGateDuck {
            node: sink,
            enabled: true,
        })
        .unwrap_err();
    assert_eq!(cause, "Duck only applies to Gate nodes");
}

#[test]
fn connect_replacing_displaces_the_occupied_input_in_one_revision() {
    let mut service = ServiceGraph::default();
    let (source, sink) = io_ids(&service);
    let mid = splice_nodes(&mut service, &[NodeKind::Gain])[0];
    let snapshot = service.snapshot();
    let source_out = snapshot.graph.get_node(source).unwrap().outputs()[0].id();
    let sink_in = snapshot.graph.get_node(sink).unwrap().inputs()[0].id();
    service
        .edit(GraphEdit::ConnectReplacing {
            source: source_out,
            destination: sink_in,
        })
        .unwrap();
    let snapshot = service.snapshot();
    let mut routes: Vec<_> = snapshot
        .graph
        .edges()
        .iter()
        .map(|edge| (edge.src(), edge.dst()))
        .collect();
    routes.sort();
    assert_eq!(routes, vec![(source, sink), (source, mid)]);
    // The displaced input kept exactly one incoming edge: the new one.
    let feeding_sink: Vec<_> = snapshot
        .graph
        .edges()
        .iter()
        .filter(|edge| edge.dst() == sink)
        .collect();
    assert_eq!(feeding_sink.len(), 1);
    assert_eq!(feeding_sink[0].src(), source);
    // One undo step covers the whole displacement.
    assert!(service.undo());
    let snapshot = service.snapshot();
    let mut routes: Vec<_> = snapshot
        .graph
        .edges()
        .iter()
        .map(|edge| (edge.src(), edge.dst()))
        .collect();
    routes.sort();
    assert_eq!(routes, vec![(source, mid), (mid, sink)]);
}
#[test]
fn failed_connect_replacing_leaves_the_displaced_edge_intact() {
    let mut service = ServiceGraph::default();
    let mid = splice_nodes(&mut service, &[NodeKind::Gain, NodeKind::Pan]);
    let (first, second) = (mid[0], mid[1]);
    let before = service.snapshot();
    let second_out = before.graph.get_node(second).unwrap().outputs()[0].id();
    let first_in = before.graph.get_node(first).unwrap().inputs()[0].id();
    // Displacing first's input from second closes the second -> first -> second cycle,
    // so the connect half fails and the whole candidate rolls back.
    assert!(
        service
            .edit(GraphEdit::ConnectReplacing {
                source: second_out,
                destination: first_in,
            })
            .is_err()
    );
    let after = service.snapshot();
    assert_eq!(before.graph, after.graph);
    assert_eq!(before.candidate_revision, after.candidate_revision);
    assert!(after.last_error.is_some());
    assert!(
        after
            .faults
            .iter()
            .any(|fault| fault.subject == GraphSubject::Route(second_out, first_in))
    );
}

fn routes(service: &ServiceGraph) -> Vec<(NodeId, NodeId)> {
    let snapshot = service.snapshot();
    let mut routes: Vec<_> = snapshot
        .graph
        .edges()
        .iter()
        .map(|edge| (edge.src(), edge.dst()))
        .collect();
    routes.sort();
    routes
}

#[test]
fn reconnect_moves_the_edge_and_displaces_the_targets_feeder_in_one_step() {
    let mut service = ServiceGraph::default();
    let (source, sink) = io_ids(&service);
    let mid = splice_nodes(&mut service, &[NodeKind::Gain, NodeKind::Pan]);
    let (gain, pan) = (mid[0], mid[1]);
    let snapshot = service.snapshot();
    let moved = snapshot
        .graph
        .edges()
        .iter()
        .find(|edge| edge.src() == source && edge.dst() == gain)
        .unwrap()
        .id();
    let pan_in = snapshot.graph.get_node(pan).unwrap().inputs()[0].id();
    // Picking source -> gain up off gain and dropping it on pan: the edge
    // leaves gain, lands on pan, and gain -> pan (pan's old feeder) goes.
    service
        .edit(GraphEdit::Reconnect {
            edge: moved,
            destination: pan_in,
        })
        .unwrap();
    assert_eq!(routes(&service), vec![(source, pan), (pan, sink)]);
    // Every card the engine re-prepares: both ends of the new route and
    // the input the edge departed from.
    let preparing = service.snapshot().preparing_nodes;
    for node in [source, pan, gain] {
        assert!(
            preparing.contains(&node),
            "{node:?} missing in {preparing:?}"
        );
    }
    assert!(service.undo());
    assert_eq!(
        routes(&service),
        vec![(source, gain), (gain, pan), (pan, sink)]
    );
}

#[test]
fn reconnect_rolls_back_whole_when_the_move_would_cycle() {
    let mut service = ServiceGraph::default();
    let (_, sink) = io_ids(&service);
    let mid = splice_nodes(&mut service, &[NodeKind::Gain, NodeKind::Pan]);
    let (gain, pan) = (mid[0], mid[1]);
    let before = service.snapshot();
    let moved = before
        .graph
        .edges()
        .iter()
        .find(|edge| edge.src() == pan && edge.dst() == sink)
        .unwrap()
        .id();
    let gain_in = before.graph.get_node(gain).unwrap().inputs()[0].id();
    // pan -> sink onto gain's input would close gain -> pan -> gain: the
    // displaced source -> gain and the moved edge both stay put.
    assert!(
        service
            .edit(GraphEdit::Reconnect {
                edge: moved,
                destination: gain_in,
            })
            .is_err()
    );
    let after = service.snapshot();
    assert_eq!(before.graph, after.graph);
    assert_eq!(before.candidate_revision, after.candidate_revision);
    assert!(after.last_error.is_some());
}

#[test]
fn reconnect_onto_its_own_input_keeps_the_edge() {
    let mut service = ServiceGraph::default();
    let (source, sink) = io_ids(&service);
    let snapshot = service.snapshot();
    let moved = snapshot
        .graph
        .edges()
        .iter()
        .find(|edge| edge.src() == source && edge.dst() == sink)
        .unwrap()
        .id();
    let sink_in = snapshot.graph.get_node(sink).unwrap().inputs()[0].id();
    service
        .edit(GraphEdit::Reconnect {
            edge: moved,
            destination: sink_in,
        })
        .unwrap();
    assert_eq!(routes(&service), vec![(source, sink)]);
}

#[test]
fn bus_inputs_follow_connections_and_replacement_keeps_the_target_port() {
    let mut service = ServiceGraph::default();
    let (source, _) = io_ids(&service);
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Source,
            channels: 2,
        })
        .unwrap();
    let feeder_b = service.snapshot.graph.nodes().last().unwrap().id();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Source,
            channels: 2,
        })
        .unwrap();
    let feeder_c = service.snapshot.graph.nodes().last().unwrap().id();
    let output = |service: &ServiceGraph, node| {
        service.snapshot.graph.get_node(node).unwrap().outputs()[0].id()
    };
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Bus,
            channels: 2,
        })
        .unwrap();
    let bus = service.snapshot.graph.nodes().last().unwrap().id();
    let inputs = |service: &ServiceGraph| {
        service
            .snapshot
            .graph
            .get_node(bus)
            .unwrap()
            .inputs()
            .iter()
            .map(|port| port.id())
            .collect::<Vec<_>>()
    };
    assert!(inputs(&service).is_empty());
    let before = service.snapshot.graph.clone();
    let revision = service.snapshot.candidate_revision;
    service
        .edit(GraphEdit::ConnectBusInput {
            source: output(&service, source),
            bus,
        })
        .unwrap();
    assert_eq!(service.snapshot.candidate_revision, revision + 1);
    let first = inputs(&service)[0];
    assert!(service.undo());
    assert_eq!(service.snapshot.graph, before);
    assert!(service.redo());
    assert_eq!(inputs(&service), [first]);

    service
        .edit(GraphEdit::ConnectBusInput {
            source: output(&service, feeder_b),
            bus,
        })
        .unwrap();
    let second = inputs(&service)[1];
    service
        .edit(GraphEdit::ConnectReplacing {
            source: output(&service, feeder_c),
            destination: first,
        })
        .unwrap();
    assert_eq!(inputs(&service), [first, second]);
    let replaced = service
        .snapshot
        .graph
        .edges()
        .iter()
        .find(|edge| edge.dst_port() == first)
        .unwrap();
    assert_eq!(replaced.src(), feeder_c);

    let before = service.snapshot.graph.clone();
    service.edit(GraphEdit::Disconnect(replaced.id())).unwrap();
    assert_eq!(inputs(&service), [second]);
    assert!(service.undo());
    assert_eq!(service.snapshot.graph, before);
    assert!(service.redo());
    service.edit(GraphEdit::RemoveNode(feeder_b)).unwrap();
    assert!(
        inputs(&service).is_empty(),
        "deleting the feeder also releases its Bus input"
    );
}

#[test]
fn bus_reroute_releases_only_the_old_socket_and_rolls_back_on_failure() {
    let mut service = ServiceGraph::default();
    let (source, _) = io_ids(&service);
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Source,
            channels: 2,
        })
        .unwrap();
    let second_source = service.snapshot.graph.nodes().last().unwrap().id();
    let output = |service: &ServiceGraph, node| {
        service.snapshot.graph.get_node(node).unwrap().outputs()[0].id()
    };
    let mut add_bus = |channels| {
        service
            .edit(GraphEdit::AddNode {
                kind: NodeKind::Bus,
                channels,
            })
            .unwrap();
        service.snapshot.graph.nodes().last().unwrap().id()
    };
    let bus = add_bus(2);
    let mono_bus = add_bus(1);
    for node in [source, second_source] {
        service
            .edit(GraphEdit::ConnectBusInput {
                source: output(&service, node),
                bus,
            })
            .unwrap();
    }
    let graph = &service.snapshot.graph;
    let ports = graph.get_node(bus).unwrap().inputs();
    let (old_port, target_port) = (ports[0].id(), ports[1].id());
    let edge = graph
        .edges()
        .iter()
        .find(|edge| edge.dst_port() == old_port)
        .unwrap()
        .id();
    let params = SendParams {
        gain: 0.5,
        ..Default::default()
    };
    service.edit(GraphEdit::SetSend { edge, params }).unwrap();
    let before = service.snapshot.graph.clone();
    let revision = service.snapshot.candidate_revision;
    assert!(
        service
            .edit(GraphEdit::ReconnectBusInput {
                edge,
                bus: mono_bus
            })
            .is_err()
    );
    assert!(
        service
            .edit(GraphEdit::ConnectBusInput {
                source: output(&service, bus),
                bus
            })
            .is_err()
    );
    assert_eq!(service.snapshot.graph, before);
    assert_eq!(service.snapshot.candidate_revision, revision);

    service
        .edit(GraphEdit::Reconnect {
            edge,
            destination: target_port,
        })
        .unwrap();
    let graph = &service.snapshot.graph;
    assert!(graph.get_port(old_port).is_err());
    assert_eq!(graph.get_node(bus).unwrap().inputs()[0].id(), target_port);
    let replacement = graph
        .edges()
        .iter()
        .find(|edge| edge.dst_port() == target_port)
        .unwrap();
    assert_eq!(replacement.src(), source);
    assert_eq!(*replacement.params(), params);
    service
        .edit(GraphEdit::ReconnectBusInput {
            edge: replacement.id(),
            bus,
        })
        .unwrap();
    let graph = &service.snapshot.graph;
    assert_eq!(graph.get_node(bus).unwrap().inputs().len(), 1);
    assert!(graph.get_port(target_port).is_err());
    assert_eq!(*graph.edges().last().unwrap().params(), params);
}

#[test]
fn node_tint_edits_roundtrip_documents_and_reject_unknown_indices() {
    let mut service = ServiceGraph::default();
    let (source, _) = io_ids(&service);
    service
        .edit(GraphEdit::SetNodeTint {
            node: source,
            tint: Some(3),
        })
        .unwrap();
    assert_eq!(service.snapshot().node(source).unwrap().tint, Some(3));
    // Presentation-only: no preparing state, and it never counts as
    // structural.
    assert!(service.snapshot().preparing_nodes.is_empty());
    // Out-of-palette indices are rejected atomically.
    let before = service.snapshot();
    assert!(
        service
            .edit(GraphEdit::SetNodeTint {
                node: source,
                tint: Some(super::NODE_TINT_COUNT),
            })
            .is_err()
    );
    assert_eq!(service.snapshot().nodes, before.nodes);
    // None restores the category tint; rapid same-key edits coalesce, so
    // one undo step returns to the pre-tint state.
    service
        .edit(GraphEdit::SetNodeTint {
            node: source,
            tint: None,
        })
        .unwrap();
    assert_eq!(service.snapshot().node(source).unwrap().tint, None);
    assert!(service.undo());
    assert_eq!(service.snapshot().node(source).unwrap().tint, None);
    // The tint persists through the project document.
    service
        .edit(GraphEdit::SetNodeTint {
            node: source,
            tint: Some(5),
        })
        .unwrap();
    let snapshot = service.snapshot();
    let document =
        moiren_project::GraphDocument::from_parts(&snapshot.graph, &snapshot.nodes).unwrap();
    let persisted = document
        .nodes
        .iter()
        .find(|node| node.kind == moiren_project::GraphNodeKind::Source)
        .unwrap();
    assert_eq!(persisted.tint, Some(5));
}
#[test]
fn structural_edits_track_preparing_nodes_until_activation() {
    let mut service = ServiceGraph::default();
    let (source, sink) = io_ids(&service);
    // Value edits never prepare anything.
    service
        .edit(GraphEdit::SetMixer {
            node: sink,
            state: MixerState {
                gain: 0.5,
                ..Default::default()
            },
        })
        .unwrap();
    assert!(service.snapshot().preparing_nodes.is_empty());
    // A structural add marks the new node.
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Eq,
            channels: 2,
        })
        .unwrap();
    let snapshot = service.snapshot();
    let eq = snapshot
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Eq)
        .unwrap()
        .id();
    assert_eq!(snapshot.preparing_nodes, vec![eq]);
    // A connect marks both endpoints and keeps the pending Eq.
    let source_out = snapshot.graph.get_node(source).unwrap().outputs()[0].id();
    let eq_in = snapshot.graph.get_node(eq).unwrap().inputs()[0].id();
    service
        .edit(GraphEdit::ConnectReplacing {
            source: source_out,
            destination: eq_in,
        })
        .unwrap();
    let preparing: std::collections::BTreeSet<_> =
        service.snapshot().preparing_nodes.into_iter().collect();
    assert_eq!(preparing, [source, eq].into_iter().collect());
    // Activation clears the whole set; undo of a topology step re-marks
    // what changed instead of inheriting a stale set.
    let revision = service.snapshot().candidate_revision;
    service.preparing(SessionGeneration(1), revision);
    service.running(SessionGeneration(1), revision);
    assert!(service.snapshot().preparing_nodes.is_empty());
    assert!(service.undo());
    let snapshot = service.snapshot();
    assert_eq!(
        snapshot.preparing_nodes,
        vec![source, eq],
        "undo of the connect re-prepares both endpoints"
    );
    assert!(snapshot.graph.get_node(eq).is_ok());
}

#[test]
fn candidate_edit_does_not_claim_native_application_and_stale_start_cannot_confirm_it() {
    let mut service = ServiceGraph::default();
    let old = service.snapshot.candidate_revision;
    service.preparing(SessionGeneration(1), old);
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Bus,
            channels: 2,
        })
        .unwrap();
    assert_eq!(service.snapshot.active_revision, None);
    service.running(SessionGeneration(2), old);
    assert_eq!(service.snapshot.active_revision, None);
    service.running(SessionGeneration(1), old);
    assert_eq!(service.snapshot.active_revision, Some(old));
    assert_ne!(
        service.snapshot.active_revision,
        Some(service.snapshot.candidate_revision)
    );
    service.stopped();
    assert_eq!(service.snapshot.active_revision, None);
}
#[test]
fn edited_gain_pan_and_edge_send_reach_real_compiled_audio() {
    let mut service = ServiceGraph::default();
    unmute_sink(&mut service);
    let mid = splice_nodes(&mut service, &[NodeKind::Gain, NodeKind::Pan]);
    let (gain, pan) = (mid[0], mid[1]);
    service
        .edit(GraphEdit::SetGain {
            node: gain,
            gain: 0.5,
        })
        .unwrap();
    service
        .edit(GraphEdit::SetPan {
            node: pan,
            pan: 0.5,
        })
        .unwrap();
    assert_eq!(render(&service), [0.25, 0.5].repeat(8));
    let edge = service.snapshot.graph.edges()[2].id();
    service
        .edit(GraphEdit::SetSend {
            edge,
            params: SendParams {
                mute: true,
                ..Default::default()
            },
        })
        .unwrap();
    assert_eq!(render(&service), vec![0.0; 16]);
    service.edit(GraphEdit::Disconnect(edge)).unwrap();
    assert_eq!(render(&service), vec![0.0; 16]);
}
#[test]
fn deleting_processors_and_reconnecting_a_direct_route_changes_audio() {
    let mut service = ServiceGraph::default();
    unmute_sink(&mut service);
    let (source, sink) = io_ids(&service);
    let gain = splice_nodes(&mut service, &[NodeKind::Gain])[0];
    service
        .edit(GraphEdit::SetGain {
            node: gain,
            gain: 0.0,
        })
        .unwrap();
    assert_eq!(render(&service), vec![0.0; 16]);
    service.edit(GraphEdit::RemoveNode(gain)).unwrap();
    let graph = &service.snapshot.graph;
    let source = graph.get_node(source).unwrap().outputs()[0].id();
    let destination = graph.get_node(sink).unwrap().inputs()[0].id();
    service
        .edit(GraphEdit::Connect {
            source,
            destination,
        })
        .unwrap();
    assert_eq!(service.preparation().gain_pan_nodes(), None);
    assert_eq!(render(&service), vec![1.0; 16]);
}

/// `RemoveNodes` is one transaction and one undo step. The batch removes
/// every target in a stable order (duplicates collapse), and each target
/// takes with it exactly what a single `RemoveNode` would have released —
/// its edges, its state and the Bus input its outgoing wire occupied —
/// inside one candidate revision. A target that no longer exists rejects
/// the whole batch with the candidate untouched, and one undo brings the
/// entire batch back.
#[test]
fn remove_nodes_is_one_atomic_edit_and_one_undo_step() {
    let mut service = ServiceGraph::default();
    let (source, sink) = io_ids(&service);
    let mid = splice_nodes(&mut service, &[NodeKind::Gain, NodeKind::Pan]);
    let (gain, pan) = (mid[0], mid[1]);
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Bus,
            channels: 2,
        })
        .unwrap();
    let bus = service.snapshot.graph.nodes().last().unwrap().id();
    service.edit(GraphEdit::AddBusInput(bus)).unwrap();
    service.edit(GraphEdit::AddBusInput(bus)).unwrap();
    let (pan_out, bus_extra_in) = {
        let graph = &service.snapshot.graph;
        (
            graph.get_node(pan).unwrap().outputs()[0].id(),
            graph.get_node(bus).unwrap().inputs()[1].id(),
        )
    };
    service
        .edit(GraphEdit::Connect {
            source: pan_out,
            destination: bus_extra_in,
        })
        .unwrap();
    let before = service.snapshot();
    assert_eq!(before.graph.edges().len(), 4);
    assert_eq!(before.graph.get_node(bus).unwrap().inputs().len(), 2);

    // Duplicate targets and selection order do not change the edit.
    let structural = service
        .edit(GraphEdit::RemoveNodes(vec![pan, gain, pan]))
        .unwrap();
    assert!(structural, "a batch removal rebuilds the plan");
    let after = service.snapshot();
    assert_eq!(
        after.candidate_revision,
        before.candidate_revision + 1,
        "the batch is one candidate revision"
    );
    for gone in [gain, pan] {
        assert!(after.graph.get_node(gone).is_err(), "{gone:?} removed");
        assert!(after.nodes.iter().all(|state| state.id != gone));
        assert!(!after.preparing_nodes.contains(&gone));
    }
    assert!(after.graph.get_node(source).is_ok());
    assert!(after.graph.get_node(sink).is_ok());
    assert!(
        after.graph.edges().is_empty(),
        "every edge either removed node touched went with it"
    );
    assert_eq!(
        after.graph.get_node(bus).unwrap().inputs().len(),
        1,
        "pan's wire released the Bus input it occupied"
    );
    for neighbour in [bus, sink] {
        assert!(
            after.preparing_nodes.contains(&neighbour),
            "{neighbour:?} lost an input and re-prepares"
        );
    }

    // A stale target rejects the whole batch: the removal of the valid
    // member must not survive it.
    let cause = service
        .edit(GraphEdit::RemoveNodes(vec![source, pan]))
        .unwrap_err();
    assert!(!cause.is_empty());
    let untouched = service.snapshot();
    assert_eq!(untouched.graph, after.graph);
    assert_eq!(untouched.nodes, after.nodes);
    assert_eq!(untouched.candidate_revision, after.candidate_revision);
    assert!(untouched.graph.get_node(source).is_ok());

    // One undo restores the whole batch exactly as it was.
    assert!(service.undo());
    let restored = service.snapshot();
    assert_eq!(restored.graph, before.graph);
    assert_eq!(restored.nodes, before.nodes);
    assert!(restored.graph.get_node(gain).is_ok() && restored.graph.get_node(pan).is_ok());
    assert_eq!(restored.graph.get_node(bus).unwrap().inputs().len(), 2);
}

#[test]
fn bus_input_and_additional_gain_nodes_are_compiled_with_individual_values() {
    let mut service = ServiceGraph::default();
    unmute_sink(&mut service);
    let (source, sink) = io_ids(&service);
    let gain = splice_nodes(&mut service, &[NodeKind::Gain])[0];
    service
        .edit(GraphEdit::SetGain {
            node: gain,
            gain: 0.5,
        })
        .unwrap();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Gain,
            channels: 2,
        })
        .unwrap();
    let extra_gain = service.snapshot.graph.nodes().last().unwrap().id();
    service
        .edit(GraphEdit::SetGain {
            node: extra_gain,
            gain: 0.25,
        })
        .unwrap();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Bus,
            channels: 2,
        })
        .unwrap();
    let bus = service.snapshot.graph.nodes().last().unwrap().id();
    service.edit(GraphEdit::AddBusInput(bus)).unwrap();
    service.edit(GraphEdit::AddBusInput(bus)).unwrap();
    let old_output = service
        .snapshot
        .graph
        .edges()
        .iter()
        .find(|e| e.dst() == sink)
        .unwrap()
        .id();
    service.edit(GraphEdit::Disconnect(old_output)).unwrap();
    for (src, dst, input_index) in [
        (source, extra_gain, 0),
        (gain, bus, 0),
        (extra_gain, bus, 1),
        (bus, sink, 0),
    ] {
        let graph = &service.snapshot.graph;
        let source = graph.get_node(src).unwrap().outputs()[0].id();
        let destination = graph.get_node(dst).unwrap().inputs()[input_index].id();
        service
            .edit(GraphEdit::Connect {
                source,
                destination,
            })
            .unwrap();
    }
    assert_eq!(render(&service), vec![0.75; 16]);
}
#[test]
fn extra_source_prepares_from_the_primary_pair_without_mutating_active_state() {
    let mut service = ServiceGraph::default();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Source,
            channels: 2,
        })
        .unwrap();
    assert!(service.preparation().primary_io_nodes().is_ok());
    assert_eq!(service.snapshot.graph.nodes().len(), 3);
    assert_eq!(service.snapshot.active_revision, None);
}

#[test]
fn mono_and_swap_candidate_values_are_compiled_and_reject_other_node_kinds() {
    let mut service = ServiceGraph::default();
    unmute_sink(&mut service);
    let (source, _) = io_ids(&service);
    let pan = splice_nodes(&mut service, &[NodeKind::Pan])[0];
    service
        .edit(GraphEdit::SetPan {
            node: pan,
            pan: 0.5,
        })
        .unwrap();
    service
        .edit(GraphEdit::SetSwap {
            node: pan,
            swap: true,
        })
        .unwrap();
    assert_eq!(render(&service), [1.0, 0.5].repeat(8));
    service
        .edit(GraphEdit::SetMono {
            node: pan,
            mono: true,
        })
        .unwrap();
    assert_eq!(render(&service), [0.75, 0.75].repeat(8));
    let before = service.snapshot();
    assert!(
        service
            .edit(GraphEdit::SetMono {
                node: source,
                mono: true
            })
            .is_err()
    );
    assert_eq!(before.nodes, service.snapshot.nodes);
    assert_eq!(
        before.candidate_revision,
        service.snapshot.candidate_revision
    );
}

#[test]
fn rejected_edits_record_located_faults_that_clear_on_success() {
    let mut service = ServiceGraph::default();
    let node = service.snapshot().nodes[0].id;
    assert!(
        service
            .edit(GraphEdit::SetMixer {
                node,
                state: MixerState {
                    gain: 20.,
                    ..Default::default()
                },
            })
            .is_err()
    );
    let snapshot = service.snapshot();
    let fault = snapshot
        .faults
        .iter()
        .find(|fault| fault.subject == GraphSubject::Node(node))
        .expect("located fault");
    assert!(fault.hint.is_some());
    // The next successful edit replaces the draft and clears the group.
    assert!(
        service
            .edit(GraphEdit::SetMixer {
                node,
                state: MixerState::default(),
            })
            .is_ok()
    );
    assert!(service.snapshot().faults.is_empty());
}

#[test]
fn undo_journal_restores_content_with_monotonic_revisions() {
    let mut service = ServiceGraph::default();
    let (_, sink) = io_ids(&service);
    service
        .edit(GraphEdit::SetMixer {
            node: sink,
            state: MixerState {
                gain: 0.5,
                ..Default::default()
            },
        })
        .unwrap();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Eq,
            channels: 2,
        })
        .unwrap();
    let before_add = service.snapshot();
    assert!(before_add.can_undo);
    assert!(!before_add.can_redo);

    assert!(service.undo());
    let undone = service.snapshot();
    assert_eq!(undone.nodes, {
        let mut expected = before_add.nodes.clone();
        expected.pop();
        expected
    });
    assert!(undone.candidate_revision > before_add.candidate_revision);
    assert!(undone.can_undo);
    assert!(undone.can_redo);

    assert!(service.undo());
    assert_eq!(
        service.snapshot().node(sink).unwrap().mixer.gain,
        ServiceGraph::default()
            .snapshot()
            .node(sink)
            .unwrap()
            .mixer
            .gain,
    );
    assert!(!service.snapshot().can_undo);
    assert!(service.redo());
    assert_eq!(
        service.snapshot().node(sink).unwrap().mixer.gain,
        0.5,
        "redo replays the first undone edit"
    );
    assert!(service.snapshot().can_redo, "the AddNode step still awaits");
    assert!(service.redo());
    assert_eq!(service.snapshot().nodes.len(), before_add.nodes.len());
    assert!(!service.snapshot().can_redo);
    // A fresh edit invalidates the redo history.
    service
        .edit(GraphEdit::SetMixer {
            node: sink,
            state: MixerState {
                gain: 0.75,
                ..Default::default()
            },
        })
        .unwrap();
    assert!(!service.snapshot().can_redo);
    assert!(service.undo());
    assert_eq!(service.snapshot().node(sink).unwrap().mixer.gain, 0.5);
}

#[test]
fn undo_journal_coalesces_rapid_same_target_edits() {
    let mut service = ServiceGraph::default();
    let (source, sink) = io_ids(&service);
    // A drag emits a burst of same-target edits within the window.
    for gain_value in [0.9, 0.8, 0.7, 0.6] {
        service
            .edit(GraphEdit::SetMixer {
                node: sink,
                state: MixerState {
                    gain: gain_value,
                    ..Default::default()
                },
            })
            .unwrap();
    }
    assert!(service.undo());
    assert_eq!(
        service.snapshot().node(sink).unwrap().mixer.gain,
        ServiceGraph::default()
            .snapshot()
            .node(sink)
            .unwrap()
            .mixer
            .gain,
        "the whole burst collapses into one undo step"
    );
    assert!(!service.snapshot().can_undo, "only one entry was recorded");

    // Distinct targets never coalesce with each other.
    service
        .edit(GraphEdit::SetMixer {
            node: sink,
            state: MixerState {
                gain: 0.5,
                ..Default::default()
            },
        })
        .unwrap();
    service
        .edit(GraphEdit::SetMixer {
            node: source,
            state: MixerState {
                balance: -0.5,
                ..Default::default()
            },
        })
        .unwrap();
    assert!(service.undo());
    assert_eq!(service.snapshot().node(source).unwrap().mixer.balance, 0.);
    assert!(service.snapshot().can_undo);
}

#[test]
fn structural_edits_never_coalesce_in_the_undo_journal() {
    let mut service = ServiceGraph::default();
    for _ in 0..3 {
        service
            .edit(GraphEdit::AddNode {
                kind: NodeKind::Bus,
                channels: 2,
            })
            .unwrap();
    }
    let added = service.snapshot().nodes.len();
    assert!(service.undo());
    assert_eq!(service.snapshot().nodes.len(), added - 1);
    assert!(service.undo());
    assert_eq!(service.snapshot().nodes.len(), added - 2);
}

#[test]
fn replace_records_one_undo_step_and_cannot_rewind_revisions() {
    let mut service = ServiceGraph::default();
    let revision_before = service.snapshot().candidate_revision;
    let replacement = ServiceGraph::default();
    let replacement_snapshot = replacement.snapshot();
    service
        .replace_with_exports(
            replacement_snapshot.graph,
            replacement_snapshot.nodes,
            Vec::new(),
        )
        .unwrap();
    assert!(service.snapshot().candidate_revision > revision_before);
    assert!(service.undo());
    let undone = service.snapshot();
    assert_eq!(undone.nodes.len(), 2, "default session restored");
    assert!(undone.candidate_revision > revision_before);
}

#[test]
fn undo_clears_faults_like_a_successful_edit() {
    let mut service = ServiceGraph::default();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Eq,
            channels: 2,
        })
        .unwrap();
    // A rejected rebuild leaves a fault behind while the journal is intact.
    service.record_error("This channel is missing a usable processor configuration");
    assert!(!service.snapshot().faults.is_empty());
    assert!(service.snapshot().last_error.is_some());
    assert!(service.undo());
    assert!(
        service.snapshot().faults.is_empty(),
        "a restored candidate clears the fault group"
    );
    assert!(service.snapshot().last_error.is_none());
}

#[test]
fn fault_projection_points_at_nodes_and_route_endpoints() {
    let mut service = ServiceGraph::default();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Bus,
            channels: 2,
        })
        .unwrap();
    let snapshot = service.snapshot();
    let source = snapshot
        .graph
        .nodes()
        .iter()
        .find(|n| n.kind() == NodeKind::Source)
        .unwrap();
    let bus = snapshot
        .graph
        .nodes()
        .iter()
        .find(|n| n.kind() == NodeKind::Bus)
        .unwrap();
    let sink = snapshot
        .graph
        .nodes()
        .iter()
        .find(|n| n.kind() == NodeKind::Sink)
        .unwrap();
    let out_port = source.outputs()[0].id();
    let in_port = sink.inputs()[0].id();

    // A node subject lands on exactly that node.
    service.record_fault(GraphFault {
        subject: GraphSubject::Node(bus.id()),
        cause: "The channel's channel count disagrees with its wiring".into(),
        hint: None,
    });
    let snapshot = service.snapshot();
    assert!(snapshot.node_faulted(bus.id()));
    assert!(!snapshot.node_faulted(source.id()));
    assert!(!snapshot.node_faulted(sink.id()));
    assert_eq!(snapshot.faults_for_node(bus.id()).len(), 1);

    // A route subject lands on both endpoint nodes.
    service.record_fault(GraphFault {
        subject: GraphSubject::Route(out_port, in_port),
        cause: "Connecting these ports would create a cycle".into(),
        hint: None,
    });
    let snapshot = service.snapshot();
    for id in [source.id(), sink.id()] {
        assert!(
            snapshot.node_faulted(id),
            "route endpoint {id:?} carries the fault"
        );
        assert_eq!(snapshot.faults_for_node(id).len(), 1);
    }
    // The previously faulted node keeps its own fault; routes don't leak.
    assert_eq!(snapshot.faults_for_node(bus.id()).len(), 1);

    // A graph-wide subject lands on no node (it surfaces on the status bar);
    // checked on a fresh service so earlier node/route faults don't count.
    let mut fresh = ServiceGraph::default();
    fresh.record_fault(GraphFault {
        subject: GraphSubject::Graph,
        cause: "Invalid parameter".into(),
        hint: None,
    });
    let fresh_snapshot = fresh.snapshot();
    assert_eq!(fresh_snapshot.faults.len(), 1);
    assert!(
        fresh_snapshot
            .nodes
            .iter()
            .all(|node| !fresh_snapshot.node_faulted(node.id))
    );

    // A successful edit clears the whole group, projection included.
    service
        .edit(GraphEdit::SetMixer {
            node: bus.id(),
            state: MixerState {
                gain: 0.5,
                ..Default::default()
            },
        })
        .unwrap();
    let snapshot = service.snapshot();
    assert!(snapshot.faults.is_empty());
    assert!(
        snapshot
            .nodes
            .iter()
            .all(|node| !snapshot.node_faulted(node.id))
    );
}

#[test]
fn preparation_failures_name_the_node_they_came_from() {
    use crate::service::{AudioLatencyProfile, AudioSettings, fault_causes};
    use moiren_engine::{host::NodeConfig, node::OutputTarget};
    let mut service = ServiceGraph::default();
    let sink = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Sink)
        .unwrap()
        .id();
    // The default session starts without a bound output device: it prepares
    // with the unbound software sink and records a non-fatal fault on the
    // Sink node so the hint lands on its card and strip instead of blocking
    // startup.
    let mut faults = Vec::new();
    let project = service
        .preparation()
        .configured_engine_project_with_faults(
            256,
            &AudioSettings::default(),
            AudioLatencyProfile::default(),
            &mut faults,
        )
        .expect("unbound default Sink prepares cleanly");
    assert!(matches!(
        &project.nodes[&sink],
        NodeConfig::Output(output)
            if matches!(
                &output.target,
                OutputTarget::Software { name }
                    if name == moiren_engine::node::UNBOUND_SOFTWARE_NAME
            )
    ));
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].subject, GraphSubject::Node(sink));
    assert_eq!(faults[0].cause, fault_causes::SINK_UNBOUND);
    assert!(faults[0].hint.is_some());

    // Binding the output clears the objection.
    service
        .edit(GraphEdit::BindOutput {
            node: sink,
            endpoint_id: "render".into(),
        })
        .unwrap();
    let mut faults = Vec::new();
    assert!(
        service
            .preparation()
            .configured_engine_project_with_faults(
                256,
                &AudioSettings::default(),
                AudioLatencyProfile::default(),
                &mut faults,
            )
            .is_ok()
    );
    assert!(faults.is_empty());

    // A genuinely invalid binding (duplicate physical device) still fails
    // hard and names the offending node.
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Sink,
            channels: 2,
        })
        .unwrap();
    let second_sink = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .rfind(|node| node.kind() == NodeKind::Sink)
        .unwrap()
        .id();
    service
        .edit(GraphEdit::BindOutput {
            node: second_sink,
            endpoint_id: "render".into(),
        })
        .unwrap();
    let failure = service
        .preparation()
        .configured_engine_project(
            256,
            &AudioSettings::default(),
            AudioLatencyProfile::default(),
        )
        .unwrap_err();
    assert_eq!(failure.node, Some(second_sink));
    assert_eq!(
        failure.cause,
        "Multiple Sink nodes are bound to the same device"
    );
}

#[test]
fn clock_master_and_managed_session_spec_skip_unbound_sinks_and_sources() {
    let mut service = ServiceGraph::default();
    let snapshot = service.snapshot();
    let source = snapshot.node_of_kind(NodeKind::Source).unwrap().0.id();
    let sink = snapshot.node_of_kind(NodeKind::Sink).unwrap().0.id();
    assert_eq!(
        clock_master(&snapshot.graph, &snapshot.nodes, &snapshot.exports),
        None
    );
    assert_eq!(service.managed_session_spec(None).unwrap(), None);

    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Sink,
            channels: 2,
        })
        .unwrap();
    let second_sink = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .rfind(|node| node.kind() == NodeKind::Sink)
        .unwrap()
        .id();
    service
        .edit(GraphEdit::BindOutput {
            node: second_sink,
            endpoint_id: "render".into(),
        })
        .unwrap();
    let snapshot = service.snapshot();
    assert_eq!(
        clock_master(&snapshot.graph, &snapshot.nodes, &snapshot.exports),
        Some(second_sink)
    );
    assert_eq!(service.managed_session_spec(None).unwrap(), None);

    service
        .edit(GraphEdit::BindOutput {
            node: sink,
            endpoint_id: "primary-render".into(),
        })
        .unwrap();
    assert!(service.managed_session_spec(None).unwrap().is_some());
    service.edit(GraphEdit::ClearBinding(source)).unwrap();
    assert_eq!(service.managed_session_spec(None).unwrap(), None);
}

/// The light revision accessors mirror the snapshot fields they replace, so
/// poll paths can read one field without paying the snapshot deep copy.
#[test]
fn revision_accessors_mirror_the_snapshot_fields() {
    let mut service = ServiceGraph::default();
    let (_, sink) = io_ids(&service);
    assert_eq!(
        service.candidate_revision(),
        service.snapshot().candidate_revision
    );
    assert_eq!(
        service.active_revision(),
        service.snapshot().active_revision
    );
    assert_eq!(
        service.pending_revision(),
        service.snapshot().pending_revision
    );

    service
        .edit(GraphEdit::SetMixer {
            node: sink,
            state: MixerState {
                gain: 2.0,
                ..Default::default()
            },
        })
        .unwrap();
    assert_eq!(
        service.candidate_revision(),
        service.snapshot().candidate_revision
    );

    service.preparing(SessionGeneration(1), service.candidate_revision());
    assert_eq!(
        service.pending_revision(),
        Some(service.candidate_revision())
    );
    service.confirmed(SessionGeneration(1), service.candidate_revision());
    assert_eq!(
        service.active_revision(),
        Some(service.candidate_revision())
    );
    assert_eq!(service.pending_revision(), None);
    assert_eq!(
        (service.active_revision(), service.pending_revision()),
        (
            service.snapshot().active_revision,
            service.snapshot().pending_revision
        )
    );
}

/// The publisher's content token must move only on real content change: the
/// driver re-projects confirmations and stops every round while an owner
/// exists, and a settled session re-reports the same revision.
#[test]
fn settled_lifecycle_projections_do_not_advance_the_state_epoch() {
    let mut service = ServiceGraph::default();
    let (_, sink) = io_ids(&service);
    service
        .edit(GraphEdit::SetMixer {
            node: sink,
            state: MixerState {
                gain: 0.5,
                ..Default::default()
            },
        })
        .unwrap();
    let revision = service.candidate_revision();
    service.preparing(SessionGeneration(1), revision);
    let prepared = service.state_epoch();
    assert_ne!(prepared, 0, "pending projection moves the token");
    service.preparing(SessionGeneration(1), revision);
    assert_eq!(
        service.state_epoch(),
        prepared,
        "re-projecting the same pending state is content-neutral"
    );

    service.confirmed(SessionGeneration(1), revision);
    let settled = service.state_epoch();
    assert_ne!(settled, prepared);
    service.confirmed(SessionGeneration(1), revision);
    service.confirmed(SessionGeneration(1), revision);
    assert_eq!(
        service.state_epoch(),
        settled,
        "steady re-confirmation must not churn the token"
    );

    service.stopped();
    let stopped = service.state_epoch();
    assert_ne!(stopped, settled, "the active revision actually cleared");
    service.stopped();
    assert_eq!(
        service.state_epoch(),
        stopped,
        "repeated stop projections are content-neutral"
    );
}

/// One-library test fixture: a stereo plugin with a single parameter under
/// a known stable id. `channels` overrides the bus width for the adaptation
/// suites; the stable id stays the same shape.
fn plugin_library_fixture_at(channels: u32) -> (PluginLibrary, String) {
    use moiren_plugins::spec::{
        PluginBusLayout, PluginDescriptor, PluginFormat, PluginParameterSpec,
    };
    let descriptor = PluginDescriptor {
        format: PluginFormat::Clap,
        path: "/plugins/fixture.clap".into(),
        id: "org.moiren.fixture".into(),
        name: "Fixture".into(),
        vendor: "Moiren".into(),
        version: "1.0".into(),
        input_channels: channels,
        output_channels: channels,
        is_synth: false,
        has_editor: false,
        categories: Vec::new(),
        buses: PluginBusLayout::default(),
    };
    let key = descriptor.stable_id();
    (
        PluginLibrary::from_sandbox_report(moiren_plugins::sandbox::SandboxReport {
            descriptors: vec![moiren_plugins::sandbox::SandboxDescriptor {
                descriptor,
                parameters: vec![PluginParameterSpec {
                    id: 3,
                    name: "Amount".into(),
                    min: 0.0,
                    max: 1.0,
                    default: 0.25,
                    automatable: true,
                    stepped: false,
                }],
                latency_frames: 64,
                presets: vec!["Flat".into(), "Loud".into()],
            }],
            failures: Vec::new(),
        }),
        key,
    )
}

fn plugin_library_fixture() -> (PluginLibrary, String) {
    plugin_library_fixture_at(2)
}

#[test]
fn plugin_assignment_edits_are_kind_checked_and_clearable() {
    let mut service = ServiceGraph::default();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Plugin,
            channels: 2,
        })
        .unwrap();
    let (gain, _) = io_ids(&service);
    let plugin = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Plugin)
        .unwrap()
        .id();
    let (_, key) = plugin_library_fixture();
    let assignment = PluginAssignment {
        id: key.clone(),
        preset: None,
        preset_program: None,
    };
    // Only Plugin nodes accept an assignment.
    assert!(
        service
            .edit(GraphEdit::BindPlugin {
                node: gain,
                assignment: Some(assignment.clone()),
                adapt_channels: None,
            })
            .is_err()
    );
    // Invalid ids are rejected before the candidate swaps in.
    assert!(
        service
            .edit(GraphEdit::BindPlugin {
                node: plugin,
                assignment: Some(PluginAssignment {
                    id: "  ".into(),
                    preset: None,
                    preset_program: None,
                }),
                adapt_channels: None,
            })
            .is_err()
    );
    service
        .edit(GraphEdit::BindPlugin {
            node: plugin,
            assignment: Some(assignment),
            adapt_channels: None,
        })
        .unwrap();
    assert_eq!(
        service.snapshot().node(plugin).unwrap().plugin,
        Some(PluginAssignment {
            id: key,
            preset: None,
            preset_program: None,
        })
    );
    // Assignment is structural: the edit reports a rebuild is required.
    let structural = service
        .edit(GraphEdit::BindPlugin {
            node: plugin,
            assignment: None,
            adapt_channels: None,
        })
        .unwrap();
    assert!(structural);
    assert!(service.snapshot().node(plugin).unwrap().plugin.is_none());
    // The generic clear also drops an assignment.
    service
        .edit(GraphEdit::BindPlugin {
            node: plugin,
            assignment: None,
            adapt_channels: None,
        })
        .unwrap();
    service.edit(GraphEdit::ClearBinding(plugin)).unwrap();
    assert!(service.snapshot().node(plugin).unwrap().plugin.is_none());
}

#[test]
fn add_plugin_node_sanitizes_label_binds_plugin_and_tracks_undo() {
    let mut service = ServiceGraph::default();
    let (_, key) = plugin_library_fixture();
    let structural = service
        .edit(GraphEdit::AddPluginNode {
            label: "  Fab\0Filter\nPro\u{2026} ".into(),
            channels: 2,
            assignment: PluginAssignment {
                id: key.clone(),
                preset: None,
                preset_program: None,
            },
        })
        .unwrap();
    assert!(structural);
    let added = service
        .snapshot()
        .nodes
        .iter()
        .find(|n| n.plugin.as_ref().is_some_and(|p| p.id == key))
        .expect("plugin node inserted")
        .clone();
    assert!(!added.label.contains('\0'));
    assert!(added.label.starts_with("FabFilter"));
    assert_eq!(added.plugin.as_ref().unwrap().id, key);

    // Oversized UTF-8 and whitespace-only labels sanitize cleanly without panicking or failing validation.
    service
        .edit(GraphEdit::AddPluginNode {
            label: "测".repeat(200),
            channels: 2,
            assignment: PluginAssignment {
                id: key.clone(),
                preset: None,
                preset_program: None,
            },
        })
        .unwrap();
    service
        .edit(GraphEdit::AddPluginNode {
            label: "   \0  ".into(),
            channels: 2,
            assignment: PluginAssignment {
                id: key,
                preset: None,
                preset_program: None,
            },
        })
        .unwrap();
    let nodes = &service.snapshot().nodes;
    assert!(nodes[nodes.len() - 2].label.len() <= 256);
    assert!(!nodes[nodes.len() - 1].label.trim().is_empty());

    assert!(service.undo());
    assert_eq!(service.snapshot().nodes.len(), nodes.len() - 1);
}

#[test]
fn checkpoint_plugin_state_preserves_instance_identity_and_candidate_revision() {
    use crate::service::{AudioLatencyProfile, AudioSettings};
    use moiren_engine::host::NodeConfig;
    use std::sync::Arc;

    let (library, key) = plugin_library_fixture();
    let mut service = ServiceGraph::default();
    let (_, sink) = io_ids(&service);
    service
        .edit(GraphEdit::BindOutput {
            node: sink,
            endpoint_id: "render".into(),
        })
        .unwrap();
    service
        .edit(GraphEdit::AddPluginNode {
            label: "FX".into(),
            channels: 2,
            assignment: PluginAssignment {
                id: key.clone(),
                preset: None,
                preset_program: Some(1),
            },
        })
        .unwrap();
    let plugin = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|n| n.kind() == NodeKind::Plugin)
        .unwrap()
        .id();
    let rev_before = service.snapshot().candidate_revision;
    let gen_before = service.snapshot().plugin_state_generation;
    let mut prep_before = service.preparation();
    prep_before.plugins = Arc::new(library.clone());
    let project_before = prep_before
        .configured_engine_project(
            256,
            &AudioSettings::default(),
            AudioLatencyProfile::default(),
        )
        .unwrap();

    // Confirm the newly added plugin node before simulating a live GUI state
    // checkpoint; checkpoints for preparing nodes are deliberately refused.
    service.preparing(SessionGeneration(1), rev_before);
    service.confirmed(SessionGeneration(1), rev_before);

    assert!(service.checkpoint_plugin_state(plugin, vec![10, 20, 30]));
    assert!(!service.checkpoint_plugin_state(plugin, vec![10, 20, 30]));
    assert_eq!(service.snapshot().candidate_revision, rev_before);
    assert_eq!(service.snapshot().plugin_state_generation, gen_before + 1);
    assert_eq!(
        service
            .snapshot()
            .node(plugin)
            .unwrap()
            .plugin
            .as_ref()
            .unwrap()
            .preset_program,
        None
    );

    let mut prep_after = service.preparation();
    prep_after.plugins = Arc::new(library.clone());
    let project_after = prep_after
        .configured_engine_project(
            256,
            &AudioSettings::default(),
            AudioLatencyProfile::default(),
        )
        .unwrap();

    let (NodeConfig::Plugin(a), NodeConfig::Plugin(b)) = (
        project_before.nodes.get(&plugin).unwrap(),
        project_after.nodes.get(&plugin).unwrap(),
    ) else {
        panic!("expected plugin configs");
    };
    assert!(a.same_instance_identity(b));

    service
        .edit(GraphEdit::BindPlugin {
            node: plugin,
            assignment: Some(PluginAssignment {
                id: key,
                preset: None,
                preset_program: None,
            }),
            adapt_channels: None,
        })
        .unwrap();
    let mut prep_reset = service.preparation();
    prep_reset.plugins = Arc::new(library);
    let project_reset = prep_reset
        .configured_engine_project(
            256,
            &AudioSettings::default(),
            AudioLatencyProfile::default(),
        )
        .unwrap();
    let NodeConfig::Plugin(c) = project_reset.nodes.get(&plugin).unwrap() else {
        panic!("expected plugin config");
    };
    assert!(!a.same_instance_identity(c));
}

#[test]
fn plugin_preparation_lowers_assignments_or_mutes_only_the_faulted_node() {
    use crate::service::{AudioLatencyProfile, AudioSettings};
    use moiren_engine::host::NodeConfig;
    let mut service = ServiceGraph::default();
    let (_, sink) = io_ids(&service);
    service
        .edit(GraphEdit::BindOutput {
            node: sink,
            endpoint_id: "render".into(),
        })
        .unwrap();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Plugin,
            channels: 2,
        })
        .unwrap();
    let plugin = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Plugin)
        .unwrap()
        .id();
    let (library, key) = plugin_library_fixture();
    let mut preparation = service.preparation();
    preparation.plugins = std::sync::Arc::new(library);

    let prepare = |preparation: &GraphPreparation, node, cause| {
        let mut faults = Vec::new();
        let project = preparation
            .configured_engine_project_with_faults(
                256,
                &AudioSettings::default(),
                AudioLatencyProfile::Low,
                &mut faults,
            )
            .unwrap();
        assert_eq!(project.nodes[&node], NodeConfig::SilentPlugin);
        assert!(matches!(project.nodes[&sink], NodeConfig::Output(_)));
        assert_eq!(
            faults,
            [GraphFault {
                subject: GraphSubject::Node(node),
                cause,
                hint: None
            }]
        );
    };
    use crate::service::fault_causes;
    prepare(&preparation, plugin, fault_causes::PLUGIN_UNASSIGNED.into());

    // Unknown id: node-aimed failure pointing at a rescan.
    service
        .edit(GraphEdit::BindPlugin {
            node: plugin,
            assignment: Some(PluginAssignment {
                id: "CLAP|gone|/moved.clap".into(),
                preset: None,
                preset_program: None,
            }),
            adapt_channels: None,
        })
        .unwrap();
    let mut preparation = service.preparation();
    preparation.plugins = std::sync::Arc::new(plugin_library_fixture().0);
    prepare(&preparation, plugin, fault_causes::PLUGIN_UNKNOWN.into());

    // Assigned: lowers to the engine's plugin settings with the probe's
    // parameter table and the assignment's preset.
    let preset = vec![9, 9];
    service
        .edit(GraphEdit::BindPlugin {
            node: plugin,
            assignment: Some(PluginAssignment {
                id: key,
                preset: Some(preset.clone()),
                preset_program: None,
            }),
            adapt_channels: None,
        })
        .unwrap();
    let mut preparation = service.preparation();
    preparation.plugins = std::sync::Arc::new(plugin_library_fixture().0);
    let project = preparation
        .configured_engine_project(256, &AudioSettings::default(), AudioLatencyProfile::Low)
        .unwrap();
    let NodeConfig::Plugin(settings) = &project.nodes[&plugin] else {
        panic!("plugin config");
    };
    assert_eq!(settings.descriptor.id, "org.moiren.fixture");
    assert_eq!(settings.parameters.len(), 1);
    assert_eq!(settings.parameters[0].id, 3);
    assert_eq!(settings.preset.as_deref(), Some(preset.as_slice()));

    // Width mismatch: node-aimed failure naming the widths.
    let mut narrow = service;
    narrow
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Plugin,
            channels: 1,
        })
        .unwrap();
    let mono = narrow
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Plugin && node.channels() == 1)
        .unwrap()
        .id();
    let (_, mono_key) = plugin_library_fixture();
    narrow
        .edit(GraphEdit::BindPlugin {
            node: mono,
            assignment: Some(PluginAssignment {
                id: mono_key,
                preset: None,
                preset_program: None,
            }),
            adapt_channels: None,
        })
        .unwrap();
    let mut preparation = narrow.preparation();
    preparation.plugins = std::sync::Arc::new(plugin_library_fixture().0);
    prepare(&preparation, mono, fault_causes::PLUGIN_CHANNELS.into());
}

/// The preset picker's writes: a factory program is one of the two preset
/// forms, the two forms are mutually exclusive, and rapid selections ride
/// the BindPlugin undo key into a single undo step.
#[test]
fn plugin_preset_program_selection_round_trips_through_undo() {
    use crate::service::{AudioLatencyProfile, AudioSettings};
    use moiren_engine::host::NodeConfig;
    let mut service = ServiceGraph::default();
    let (_, sink) = io_ids(&service);
    service
        .edit(GraphEdit::BindOutput {
            node: sink,
            endpoint_id: "render".into(),
        })
        .unwrap();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Plugin,
            channels: 2,
        })
        .unwrap();
    let plugin = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Plugin)
        .unwrap()
        .id();
    let (library, key) = plugin_library_fixture();
    let assign = |program: Option<u32>| GraphEdit::BindPlugin {
        node: plugin,
        assignment: Some(PluginAssignment {
            id: key.clone(),
            preset: None,
            preset_program: program,
        }),
        adapt_channels: None,
    };
    service.edit(assign(None)).unwrap();

    // Carrying both preset forms is corrupt, not a fallback order.
    assert!(
        service
            .edit(GraphEdit::BindPlugin {
                node: plugin,
                assignment: Some(PluginAssignment {
                    id: key.clone(),
                    preset: Some(vec![1]),
                    preset_program: Some(1),
                }),
                adapt_channels: None,
            })
            .is_err()
    );
    assert_eq!(
        service.snapshot().node(plugin).unwrap().plugin,
        Some(PluginAssignment {
            id: key.clone(),
            preset: None,
            preset_program: None,
        })
    );

    // Selection lands in the candidate...
    service.edit(assign(Some(1))).unwrap();
    service.edit(assign(Some(2))).unwrap();
    let assignment = service
        .snapshot()
        .node(plugin)
        .unwrap()
        .plugin
        .clone()
        .expect("assigned");
    assert_eq!(assignment.preset_program, Some(2));
    assert!(assignment.preset.is_none());

    // ...and lowers to the engine's plugin settings.
    let mut preparation = service.preparation();
    preparation.plugins = std::sync::Arc::new(library);
    let project = preparation
        .configured_engine_project(256, &AudioSettings::default(), AudioLatencyProfile::Low)
        .unwrap();
    let NodeConfig::Plugin(settings) = &project.nodes[&plugin] else {
        panic!("plugin config");
    };
    assert_eq!(settings.preset_program, Some(2));
    assert!(settings.preset.is_none());

    // Rapid selections coalesce onto the BindPlugin undo key: one undo step
    // returns to the journal entry recorded before the first selection (the
    // initial unselected assignment), and redo restores the latest one.
    assert!(service.undo());
    assert_eq!(service.snapshot().node(plugin).unwrap().plugin, None);
    assert!(service.redo());
    let assignment = service
        .snapshot()
        .node(plugin)
        .unwrap()
        .plugin
        .clone()
        .expect("assigned");
    assert_eq!(assignment.preset_program, Some(2));
}

/// A stale factory-program index (against a changed plugin) survives the
/// edit chain as data: project lowering stays valid, and the rejection is
/// the engine's instance construction (select_preset), which surfaces as a
/// node-aimed preparation fault through the usual path.
#[test]
fn plugin_preset_program_outside_the_scanned_list_stays_valid_project_data() {
    use crate::service::{AudioLatencyProfile, AudioSettings};
    use moiren_engine::host::NodeConfig;
    let mut service = ServiceGraph::default();
    let (_, sink) = io_ids(&service);
    service
        .edit(GraphEdit::BindOutput {
            node: sink,
            endpoint_id: "render".into(),
        })
        .unwrap();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Plugin,
            channels: 2,
        })
        .unwrap();
    let plugin = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Plugin)
        .unwrap()
        .id();
    let (library, key) = plugin_library_fixture();
    service
        .edit(GraphEdit::BindPlugin {
            node: plugin,
            assignment: Some(PluginAssignment {
                id: key,
                preset: None,
                preset_program: Some(7),
            }),
            adapt_channels: None,
        })
        .unwrap();
    let mut preparation = service.preparation();
    preparation.plugins = std::sync::Arc::new(library);
    let project = preparation
        .configured_engine_project(256, &AudioSettings::default(), AudioLatencyProfile::Low)
        .expect("the index is data until instance construction");
    let NodeConfig::Plugin(settings) = &project.nodes[&plugin] else {
        panic!("plugin config");
    };
    assert_eq!(settings.preset_program, Some(7));
}

/// Same-width adaptation is the no-op half of a bind; undo still steps the
/// whole bind back.
#[test]
fn plugin_bind_with_matching_width_adaptation_is_a_plain_bind() {
    let mut service = ServiceGraph::default();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Plugin,
            channels: 2,
        })
        .unwrap();
    let plugin = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Plugin)
        .unwrap()
        .id();
    let (library, key) = plugin_library_fixture();
    let _ = library;
    service
        .edit(GraphEdit::BindPlugin {
            node: plugin,
            assignment: Some(PluginAssignment {
                id: key.clone(),
                preset: None,
                preset_program: None,
            }),
            adapt_channels: Some(2),
        })
        .unwrap();
    assert!(service.snapshot().node(plugin).unwrap().plugin.is_some());
    assert!(service.undo());
    assert!(service.snapshot().node(plugin).unwrap().plugin.is_none());
}

/// An unwired node binds and adapts in one candidate edit: the node carries
/// the plugin's bus width afterwards, a strip mode that cannot exist at the
/// new width resets to the width-independent Normal, and one undo step
/// restores width and assignment together.
#[test]
fn plugin_bind_adaptation_resizes_and_resets_the_dead_mode_undoably() {
    let mut service = ServiceGraph::default();
    // A wide node whose strip mode (Swap, index `width + 2`) is meaningful
    // only at six channels; the assigned plugin is stereo.
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Plugin,
            channels: 6,
        })
        .unwrap();
    let plugin = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Plugin)
        .unwrap()
        .id();
    let (library, key) = plugin_library_fixture();
    let _ = library;
    service
        .edit(GraphEdit::SetMixer {
            node: plugin,
            state: MixerState {
                channel_mode: 8, // Swap: exists only on a 6ch strip.
                ..MixerState::default()
            },
        })
        .unwrap();
    service
        .edit(GraphEdit::BindPlugin {
            node: plugin,
            assignment: Some(PluginAssignment {
                id: key,
                preset: None,
                preset_program: None,
            }),
            adapt_channels: Some(2),
        })
        .unwrap();
    let snapshot = service.snapshot();
    assert_eq!(
        snapshot.graph.get_node(plugin).unwrap().channels(),
        2,
        "the node carries the plugin's bus width"
    );
    assert!(snapshot.node(plugin).unwrap().plugin.is_some());
    assert_eq!(
        snapshot.node(plugin).unwrap().mixer.channel_mode,
        0,
        "a 6ch-only mode cannot survive a narrowing"
    );
    // One undo step restores both the width and the assignment together.
    assert!(service.undo());
    let snapshot = service.snapshot();
    assert_eq!(snapshot.graph.get_node(plugin).unwrap().channels(), 6);
    assert!(snapshot.node(plugin).unwrap().plugin.is_none());
    assert!(service.redo());
    assert_eq!(
        service
            .snapshot()
            .graph
            .get_node(plugin)
            .unwrap()
            .channels(),
        2
    );
}

/// A wired node's adaptation proposal that would strand its route fails the
/// whole edit: the wiring stays intact, the assignment does not persist,
/// and the rejection is reported at the node.
#[test]
fn plugin_bind_adaptation_refuses_to_strand_connected_routes() {
    let mut service = ServiceGraph::default();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Plugin,
            channels: 2,
        })
        .unwrap();
    let plugin = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Plugin)
        .unwrap()
        .id();
    let source = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Source)
        .unwrap()
        .id();
    service
        .edit(GraphEdit::Connect {
            source: service.snapshot().graph.get_node(source).unwrap().outputs()[0].id(),
            destination: service.snapshot().graph.get_node(plugin).unwrap().inputs()[0].id(),
        })
        .unwrap();
    let (library, key) = plugin_library_fixture_at(6);
    let _ = library;
    let edges_before = service.snapshot().graph.edges().len();
    assert!(
        service
            .edit(GraphEdit::BindPlugin {
                node: plugin,
                assignment: Some(PluginAssignment {
                    id: key,
                    preset: None,
                    preset_program: None,
                }),
                adapt_channels: Some(6),
            })
            .is_err(),
        "widening a wired node would strand its route"
    );
    let snapshot = service.snapshot();
    assert_eq!(
        snapshot.graph.get_node(plugin).unwrap().channels(),
        2,
        "the wiring keeps the node at its old width"
    );
    assert!(snapshot.node(plugin).unwrap().plugin.is_none());
    assert!(snapshot.node_faulted(plugin), "the rejection is reported");
    assert_eq!(snapshot.graph.edges().len(), edges_before);
}

/// One-library fixture whose descriptors declare sidechain input buses:
/// each entry is one plugin and lists the nominal widths of its
/// `aux_inputs` in declaration order. Descriptors get distinct stable ids
/// so a rebind between two entries is a real plugin replacement.
fn sidechain_plugin_library_fixture(aux: &[&[u32]]) -> (PluginLibrary, Vec<String>) {
    use moiren_plugins::spec::{
        PluginAudioBus, PluginBusLayout, PluginBusRole, PluginDescriptor, PluginFormat,
        PluginParameterSpec,
    };
    let descriptors: Vec<_> = aux
        .iter()
        .enumerate()
        .map(
            |(entry, widths)| moiren_plugins::sandbox::SandboxDescriptor {
                descriptor: PluginDescriptor {
                    format: PluginFormat::Clap,
                    path: format!("/plugins/sidechain-fixture-{entry}.clap").into(),
                    id: format!("org.moiren.sidechain-fixture-{entry}"),
                    name: format!("Sidechain Fixture {entry}"),
                    vendor: "Moiren".into(),
                    version: "1.0".into(),
                    input_channels: 2,
                    output_channels: 2,
                    is_synth: false,
                    has_editor: false,
                    categories: Vec::new(),
                    buses: PluginBusLayout {
                        aux_inputs: widths
                            .iter()
                            .enumerate()
                            .map(|(bus, &channels)| PluginAudioBus {
                                index: bus as u32,
                                name: format!("Aux {bus}"),
                                channels,
                                role: PluginBusRole::Sidechain,
                                default_active: true,
                            })
                            .collect(),
                        aux_outputs: Vec::new(),
                    },
                },
                parameters: vec![PluginParameterSpec {
                    id: 3,
                    name: "Amount".into(),
                    min: 0.0,
                    max: 1.0,
                    default: 0.25,
                    automatable: true,
                    stepped: false,
                }],
                latency_frames: 64,
                presets: vec!["Flat".into()],
            },
        )
        .collect();
    let keys = descriptors
        .iter()
        .map(|probed| probed.descriptor.stable_id())
        .collect();
    (
        PluginLibrary::from_sandbox_report(moiren_plugins::sandbox::SandboxReport {
            descriptors,
            failures: Vec::new(),
        }),
        keys,
    )
}

fn fresh_plugin_node(service: &mut ServiceGraph) -> NodeId {
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Plugin,
            channels: 2,
        })
        .unwrap();
    service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Plugin)
        .unwrap()
        .id()
}

/// A first bind ports the node to the resolved descriptor's bus layout:
/// each declared aux input appears as a sidechain input port carrying the
/// bus's nominal width, in declaration order.
#[test]
fn plugin_bind_syncs_sidechain_ports_from_the_descriptor() {
    let mut service = ServiceGraph::default();
    let plugin = fresh_plugin_node(&mut service);
    let (library, keys) = sidechain_plugin_library_fixture(&[&[1, 2]]);
    service.set_plugin_library(std::sync::Arc::new(library));
    service
        .edit(GraphEdit::BindPlugin {
            node: plugin,
            assignment: Some(PluginAssignment {
                id: keys[0].clone(),
                preset: None,
                preset_program: None,
            }),
            adapt_channels: None,
        })
        .unwrap();
    let inputs = service
        .snapshot()
        .graph
        .get_node(plugin)
        .unwrap()
        .inputs()
        .to_vec();
    assert_eq!(inputs.len(), 3, "the main input plus the two aux buses");
    assert_eq!(inputs[0].channels(), 2, "the main input keeps its width");
    assert_eq!(inputs[1].kind(), moiren_core::graph::PortKind::Sidechain);
    assert_eq!(inputs[1].channels(), 1, "the first aux bus's nominal width");
    assert_eq!(inputs[2].kind(), moiren_core::graph::PortKind::Sidechain);
    assert_eq!(
        inputs[2].channels(),
        2,
        "the second aux bus's nominal width"
    );
}

/// Rebinding to a plugin with the same sidechain count keeps the wiring:
/// main and sidechain ports keep their identities, and a source width
/// different from the new nominal is not a reason to drop the wire.
#[test]
fn plugin_rebind_with_matching_sidechain_count_keeps_wiring_and_port_ids() {
    let mut service = ServiceGraph::default();
    let (source, _) = io_ids(&service);
    let plugin = fresh_plugin_node(&mut service);
    let (library, keys) = sidechain_plugin_library_fixture(&[&[1], &[4]]);
    service.set_plugin_library(std::sync::Arc::new(library));
    let bind = |key: &str| GraphEdit::BindPlugin {
        node: plugin,
        assignment: Some(PluginAssignment {
            id: key.to_owned(),
            preset: None,
            preset_program: None,
        }),
        adapt_channels: None,
    };
    service.edit(bind(&keys[0])).unwrap();
    let snapshot = service.snapshot();
    let inputs = snapshot.graph.get_node(plugin).unwrap().inputs();
    let (main_before, sidechain_before) = (inputs[0].id(), inputs[1].id());
    service
        .edit(GraphEdit::Connect {
            source: service.snapshot().graph.get_node(source).unwrap().outputs()[0].id(),
            destination: sidechain_before,
        })
        .unwrap();
    service.edit(bind(&keys[1])).unwrap();
    let snapshot = service.snapshot();
    let inputs = snapshot.graph.get_node(plugin).unwrap().inputs();
    assert_eq!(inputs.len(), 2);
    assert_eq!(
        inputs[0].id(),
        main_before,
        "the main port keeps its identity"
    );
    assert_eq!(
        inputs[1].id(),
        sidechain_before,
        "the sidechain port keeps its identity"
    );
    assert_eq!(
        inputs[1].channels(),
        4,
        "the survivor adopts the new nominal"
    );
    let wire = snapshot
        .graph
        .edges()
        .iter()
        .find(|edge| edge.dst() == plugin)
        .expect("the sidechain wire survives the rebind");
    assert_eq!(wire.src(), source);
    assert_eq!(wire.dst_port(), sidechain_before);
}

/// Rebinding to a plugin without sidechains drops the wired sidechain edge
/// inside the bind's own edit, and one undo step restores the old
/// assignment, the sidechain port and the wire together.
#[test]
fn plugin_rebind_without_sidechains_drops_the_wire_and_undo_restores_it() {
    let mut service = ServiceGraph::default();
    let (source, _) = io_ids(&service);
    let plugin = fresh_plugin_node(&mut service);
    let (library, keys) = sidechain_plugin_library_fixture(&[&[1], &[]]);
    service.set_plugin_library(std::sync::Arc::new(library));
    let bind = |key: &str| GraphEdit::BindPlugin {
        node: plugin,
        assignment: Some(PluginAssignment {
            id: key.to_owned(),
            preset: None,
            preset_program: None,
        }),
        adapt_channels: None,
    };
    service.edit(bind(&keys[0])).unwrap();
    let sidechain = service.snapshot().graph.get_node(plugin).unwrap().inputs()[1].id();
    service
        .edit(GraphEdit::Connect {
            source: service.snapshot().graph.get_node(source).unwrap().outputs()[0].id(),
            destination: sidechain,
        })
        .unwrap();
    service.edit(bind(&keys[1])).unwrap();
    let snapshot = service.snapshot();
    assert_eq!(
        snapshot.graph.get_node(plugin).unwrap().inputs().len(),
        1,
        "the replacement has no sidechain port"
    );
    assert_eq!(
        snapshot.node(plugin).unwrap().plugin.as_ref().unwrap().id,
        keys[1]
    );
    assert!(
        snapshot
            .graph
            .edges()
            .iter()
            .all(|edge| edge.dst() != plugin),
        "the wire onto the removed port is gone"
    );
    assert!(service.undo());
    let snapshot = service.snapshot();
    let inputs = snapshot.graph.get_node(plugin).unwrap().inputs();
    assert_eq!(inputs.len(), 2, "the old layout is restored");
    assert_eq!(inputs[1].id(), sidechain, "the port keeps its identity");
    assert_eq!(
        snapshot.node(plugin).unwrap().plugin.as_ref().unwrap().id,
        keys[0]
    );
    assert!(
        snapshot
            .graph
            .edges()
            .iter()
            .any(|edge| edge.dst_port() == sidechain),
        "the dropped wire is back"
    );
}

/// Narrowing the sidechain count keeps the surviving prefix — first
/// sidechain port with its identity, adopting the new nominal — and drops
/// exactly the wires landing past it.
#[test]
fn plugin_rebind_with_fewer_sidechains_keeps_the_surviving_prefix() {
    let mut service = ServiceGraph::default();
    let (source, _) = io_ids(&service);
    let plugin = fresh_plugin_node(&mut service);
    let (library, keys) = sidechain_plugin_library_fixture(&[&[1, 2, 4], &[8]]);
    service.set_plugin_library(std::sync::Arc::new(library));
    let bind = |key: &str| GraphEdit::BindPlugin {
        node: plugin,
        assignment: Some(PluginAssignment {
            id: key.to_owned(),
            preset: None,
            preset_program: None,
        }),
        adapt_channels: None,
    };
    service.edit(bind(&keys[0])).unwrap();
    let inputs_before = service
        .snapshot()
        .graph
        .get_node(plugin)
        .unwrap()
        .inputs()
        .to_vec();
    assert_eq!(inputs_before.len(), 4);
    for slot in [2, 3] {
        service
            .edit(GraphEdit::Connect {
                source: service.snapshot().graph.get_node(source).unwrap().outputs()[0].id(),
                destination: inputs_before[slot].id(),
            })
            .unwrap();
    }
    service.edit(bind(&keys[1])).unwrap();
    let snapshot = service.snapshot();
    let inputs = snapshot.graph.get_node(plugin).unwrap().inputs();
    assert_eq!(inputs.len(), 2, "the main input plus the single survivor");
    assert_eq!(
        inputs[1].id(),
        inputs_before[1].id(),
        "the first sidechain port keeps its identity"
    );
    assert_eq!(
        inputs[1].channels(),
        8,
        "the survivor adopts the new nominal"
    );
    assert!(
        snapshot
            .graph
            .edges()
            .iter()
            .all(|edge| edge.dst() != plugin),
        "the wires sat past the surviving prefix and were dropped"
    );
}

/// The upstream node of a sidechain wire dropped by the bind's port sync
/// joins the bound node in the preparing set, like the neighbor of any
/// other disconnect.
#[test]
fn plugin_bind_port_drop_marks_the_upstream_node_preparing() {
    let mut service = ServiceGraph::default();
    let (source, _) = io_ids(&service);
    let plugin = fresh_plugin_node(&mut service);
    let (library, keys) = sidechain_plugin_library_fixture(&[&[1], &[]]);
    service.set_plugin_library(std::sync::Arc::new(library));
    let bind = |key: &str| GraphEdit::BindPlugin {
        node: plugin,
        assignment: Some(PluginAssignment {
            id: key.to_owned(),
            preset: None,
            preset_program: None,
        }),
        adapt_channels: None,
    };
    service.edit(bind(&keys[0])).unwrap();
    let sidechain = service.snapshot().graph.get_node(plugin).unwrap().inputs()[1].id();
    service
        .edit(GraphEdit::Connect {
            source: service.snapshot().graph.get_node(source).unwrap().outputs()[0].id(),
            destination: sidechain,
        })
        .unwrap();
    service.edit(bind(&keys[1])).unwrap();
    let preparing = &service.snapshot().preparing_nodes;
    assert!(preparing.contains(&plugin), "the bound node re-prepares");
    assert!(
        preparing.contains(&source),
        "the unwired upstream re-prepares"
    );
}

/// A plugin the library cannot resolve binds without touching ports: the
/// assignment stays as recorded, the node keeps its port set and its
/// existing sidechain wiring, and presentation stays with the existing
/// `PLUGIN_*` preparation faults.
#[test]
fn plugin_bind_without_a_resolvable_descriptor_skips_the_port_sync() {
    let mut service = ServiceGraph::default();
    let (source, _) = io_ids(&service);
    let plugin = fresh_plugin_node(&mut service);
    let (library, keys) = sidechain_plugin_library_fixture(&[&[1]]);
    service.set_plugin_library(std::sync::Arc::new(library));
    let bind = |key: &str| GraphEdit::BindPlugin {
        node: plugin,
        assignment: Some(PluginAssignment {
            id: key.to_owned(),
            preset: None,
            preset_program: None,
        }),
        adapt_channels: None,
    };
    service.edit(bind(&keys[0])).unwrap();
    let sidechain = service.snapshot().graph.get_node(plugin).unwrap().inputs()[1].id();
    service
        .edit(GraphEdit::Connect {
            source: service.snapshot().graph.get_node(source).unwrap().outputs()[0].id(),
            destination: sidechain,
        })
        .unwrap();
    service
        .edit(GraphEdit::BindPlugin {
            node: plugin,
            assignment: Some(PluginAssignment {
                id: "CLAP|gone|/moved.clap".into(),
                preset: None,
                preset_program: None,
            }),
            adapt_channels: None,
        })
        .unwrap();
    let snapshot = service.snapshot();
    assert_eq!(
        snapshot.node(plugin).unwrap().plugin.as_ref().unwrap().id,
        "CLAP|gone|/moved.clap",
        "the assignment is recorded even without a descriptor"
    );
    let inputs = snapshot.graph.get_node(plugin).unwrap().inputs();
    assert_eq!(inputs.len(), 2, "no descriptor means no port change");
    assert_eq!(inputs[1].id(), sidechain);
    assert!(
        snapshot
            .graph
            .edges()
            .iter()
            .any(|edge| edge.dst_port() == sidechain),
        "the sidechain wiring survives untouched"
    );
}

/// Rapid rebinds still coalesce onto the BindPlugin undo key with each
/// port sync folded into the merged step: one undo returns the previous
/// assignment, its sidechain port and its wire.
#[test]
fn rapid_plugin_rebinds_sync_ports_inside_one_merged_undo_step() {
    let mut service = ServiceGraph::default();
    let (source, _) = io_ids(&service);
    let plugin = fresh_plugin_node(&mut service);
    let (library, keys) = sidechain_plugin_library_fixture(&[&[1], &[], &[2]]);
    service.set_plugin_library(std::sync::Arc::new(library));
    let bind = |key: &str| GraphEdit::BindPlugin {
        node: plugin,
        assignment: Some(PluginAssignment {
            id: key.to_owned(),
            preset: None,
            preset_program: None,
        }),
        adapt_channels: None,
    };
    service.edit(bind(&keys[0])).unwrap();
    let sidechain = service.snapshot().graph.get_node(plugin).unwrap().inputs()[1].id();
    service
        .edit(GraphEdit::Connect {
            source: service.snapshot().graph.get_node(source).unwrap().outputs()[0].id(),
            destination: sidechain,
        })
        .unwrap();
    // Two rebinds inside the coalesce window, each syncing its own layout.
    service.edit(bind(&keys[1])).unwrap();
    service.edit(bind(&keys[2])).unwrap();
    let snapshot = service.snapshot();
    assert_eq!(
        snapshot.node(plugin).unwrap().plugin.as_ref().unwrap().id,
        keys[2]
    );
    assert_eq!(
        snapshot.graph.get_node(plugin).unwrap().inputs().len(),
        2,
        "the merged step ends at the last plugin's layout"
    );
    // One undo step covers both rebinds and both port syncs, back to the
    // first plugin's layout and wire; the connect is the next step.
    assert!(service.undo());
    let snapshot = service.snapshot();
    assert_eq!(
        snapshot.node(plugin).unwrap().plugin.as_ref().unwrap().id,
        keys[0]
    );
    assert_eq!(snapshot.graph.get_node(plugin).unwrap().inputs().len(), 2);
    assert!(
        snapshot
            .graph
            .edges()
            .iter()
            .any(|edge| edge.dst_port() == sidechain),
        "the wire survives the merged step"
    );
    assert!(service.undo(), "the merged step ends at the connect");
}

/// A plugin node added from the library with an assignment is born with
/// the descriptor's port set: sidechain input ports carry the aux buses'
/// nominal widths in declaration order, and one undo removes the node.
#[test]
fn plugin_node_added_from_the_library_carries_sidechain_ports() {
    let mut service = ServiceGraph::default();
    let (library, keys) = sidechain_plugin_library_fixture(&[&[1, 2]]);
    service.set_plugin_library(std::sync::Arc::new(library));
    let structural = service
        .edit(GraphEdit::AddPluginNode {
            label: "FX".into(),
            channels: 2,
            assignment: PluginAssignment {
                id: keys[0].clone(),
                preset: None,
                preset_program: None,
            },
        })
        .unwrap();
    assert!(structural);
    let node = service.snapshot().graph.nodes().last().unwrap().id();
    let snapshot = service.snapshot();
    let topology = snapshot.graph.get_node(node).unwrap();
    let inputs = topology.inputs();
    assert_eq!(inputs.len(), 3, "the main input plus the two aux buses");
    assert_eq!(inputs[0].channels(), 2, "the main input keeps its width");
    assert_eq!(inputs[1].kind(), moiren_core::graph::PortKind::Sidechain);
    assert_eq!(inputs[1].channels(), 1, "the first aux bus's nominal width");
    assert_eq!(inputs[2].kind(), moiren_core::graph::PortKind::Sidechain);
    assert_eq!(
        inputs[2].channels(),
        2,
        "the second aux bus's nominal width"
    );
    assert_eq!(
        topology.outputs()[0].channels(),
        2,
        "the main output keeps its width"
    );
    assert_eq!(snapshot.plugin_revisions.get(&node), Some(&1));
    assert!(service.undo());
    assert!(
        !service
            .snapshot()
            .nodes
            .iter()
            .any(|entry| entry.id == node),
        "one undo step removes the freshly added node"
    );
}

/// Adding a node whose assignment the library cannot resolve keeps the
/// R-cd shape on this birth path too: the node is created with its
/// assignment and stays on the plain main input only.
#[test]
fn plugin_node_added_without_a_resolvable_descriptor_keeps_the_main_input_only() {
    let mut service = ServiceGraph::default();
    let (library, _) = sidechain_plugin_library_fixture(&[&[1]]);
    service.set_plugin_library(std::sync::Arc::new(library));
    service
        .edit(GraphEdit::AddPluginNode {
            label: "FX".into(),
            channels: 2,
            assignment: PluginAssignment {
                id: "CLAP|gone|/moved.clap".into(),
                preset: None,
                preset_program: None,
            },
        })
        .unwrap();
    let node = service.snapshot().graph.nodes().last().unwrap().id();
    let snapshot = service.snapshot();
    assert_eq!(
        snapshot.node(node).unwrap().plugin.as_ref().unwrap().id,
        "CLAP|gone|/moved.clap",
        "the assignment is recorded even without a descriptor"
    );
    assert_eq!(
        snapshot.graph.get_node(node).unwrap().inputs().len(),
        1,
        "no descriptor means no port change"
    );
}

#[test]
fn eq_point_edits_address_one_band_and_undo_as_one_gesture() {
    use moiren_core::protocol::ParamValue;
    use moiren_engine::{
        host::ParameterTarget,
        processor::{Eq, EqBand},
    };
    let mut service = ServiceGraph::default();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Eq,
            channels: 2,
        })
        .unwrap();
    let node = service.snapshot().graph.nodes().last().unwrap().id();
    assert!(
        service
            .edit(GraphEdit::EditEqBand {
                node,
                edit: EqBandEdit::Add(EqBand {
                    id: 4,
                    ..EqBand::default()
                })
            })
            .unwrap()
    );
    let edit = GraphEdit::SetEqPoint {
        node,
        band: 4,
        frequency_hz: 2_400.,
        gain_db: Some(-3.),
    };
    assert_eq!(
        edit_parameter_values(&edit),
        vec![
            (
                ParameterTarget::Node {
                    node,
                    parameter: Eq::frequency(4)
                },
                ParamValue::Float(2_400.)
            ),
            (
                ParameterTarget::Node {
                    node,
                    parameter: Eq::gain(4)
                },
                ParamValue::Float(-3.)
            ),
        ]
    );
    assert!(!service.edit(edit).unwrap());
    let snapshot = service.snapshot();
    let bands = &snapshot.node(node).unwrap().builtin.eq().unwrap().bands;
    assert_eq!(bands[0], EqBand::default());
    assert_eq!((bands[1].frequency_hz, bands[1].gain_db), (2_400., -3.));
    assert!(service.undo());
    let snapshot = service.snapshot();
    let bands = &snapshot.node(node).unwrap().builtin.eq().unwrap().bands;
    assert_eq!(
        bands[1],
        EqBand {
            id: 4,
            ..EqBand::default()
        }
    );
}

/// A node carrying more sidechain inputs than its bound descriptor declares
/// cannot lower to the engine, so preparation reports the typed fault and
/// mutes only that node while every other node still prepares. Edits can no
/// longer produce the surplus (binding syncs the ports), so the mismatch is
/// fabricated directly on the candidate copy.
#[test]
fn preparation_faults_a_node_with_more_sidechain_inputs_than_declared() {
    use crate::service::fault_causes;
    use crate::service::{AudioLatencyProfile, AudioSettings};
    use moiren_engine::host::NodeConfig;
    let mut service = ServiceGraph::default();
    let (_, sink) = io_ids(&service);
    service
        .edit(GraphEdit::BindOutput {
            node: sink,
            endpoint_id: "render".into(),
        })
        .unwrap();
    let plugin = fresh_plugin_node(&mut service);
    let (library, keys) = sidechain_plugin_library_fixture(&[&[1]]);
    let library = std::sync::Arc::new(library);
    service.set_plugin_library(std::sync::Arc::clone(&library));
    service
        .edit(GraphEdit::BindPlugin {
            node: plugin,
            assignment: Some(PluginAssignment {
                id: keys[0].clone(),
                preset: None,
                preset_program: None,
            }),
            adapt_channels: None,
        })
        .unwrap();
    let mut preparation = service.preparation();
    preparation.plugins = library;
    // The descriptor declares one aux input; give the node two sidechains.
    preparation
        .graph
        .sync_plugin_ports(plugin, 2, &[1, 1])
        .unwrap();
    let mut faults = Vec::new();
    let project = preparation
        .configured_engine_project_with_faults(
            256,
            &AudioSettings::default(),
            AudioLatencyProfile::Low,
            &mut faults,
        )
        .unwrap();
    assert_eq!(project.nodes[&plugin], NodeConfig::SilentPlugin);
    assert!(
        matches!(project.nodes[&sink], NodeConfig::Output(_)),
        "only the faulted node is muted"
    );
    assert_eq!(
        faults,
        [GraphFault {
            subject: GraphSubject::Node(plugin),
            cause: fault_causes::PLUGIN_BUSES.into(),
            hint: None,
        }]
    );
}

/// No surplus means no fault: the descriptor may declare sidechain inputs
/// that only appear on the node after a rebind, and equal sidechain counts
/// stay fine even when the nominal widths differ, because a sidechain port
/// accepts any nonzero upstream width.
#[test]
fn preparation_allows_nodes_with_no_more_sidechain_inputs_than_declared() {
    use crate::service::{AudioLatencyProfile, AudioSettings};
    use moiren_engine::host::NodeConfig;
    let mut service = ServiceGraph::default();
    let (_, sink) = io_ids(&service);
    service
        .edit(GraphEdit::BindOutput {
            node: sink,
            endpoint_id: "render".into(),
        })
        .unwrap();
    let plugin = fresh_plugin_node(&mut service);
    // One plugin declaring two aux inputs (nominal widths 1 and 2).
    let (library, keys) = sidechain_plugin_library_fixture(&[&[1, 2]]);
    let library = std::sync::Arc::new(library);
    service.set_plugin_library(std::sync::Arc::clone(&library));
    service
        .edit(GraphEdit::BindPlugin {
            node: plugin,
            assignment: Some(PluginAssignment {
                id: keys[0].clone(),
                preset: None,
                preset_program: None,
            }),
            adapt_channels: None,
        })
        .unwrap();
    let prepare_without_faults = |preparation: &GraphPreparation| {
        let mut faults = Vec::new();
        let project = preparation
            .configured_engine_project_with_faults(
                256,
                &AudioSettings::default(),
                AudioLatencyProfile::Low,
                &mut faults,
            )
            .unwrap();
        assert!(faults.is_empty(), "no surplus, no fault: {faults:?}");
        assert!(matches!(project.nodes[&plugin], NodeConfig::Plugin(_)));
        assert!(matches!(project.nodes[&sink], NodeConfig::Output(_)));
    };
    // Equal counts lower normally.
    let mut preparation = service.preparation();
    preparation.plugins = std::sync::Arc::clone(&library);
    prepare_without_faults(&preparation);
    // Fewer sidechains on the node than the descriptor declares: the
    // plugin's second aux input is simply not on the node yet.
    let mut preparation = service.preparation();
    preparation.plugins = std::sync::Arc::clone(&library);
    preparation
        .graph
        .sync_plugin_ports(plugin, 2, &[1])
        .unwrap();
    prepare_without_faults(&preparation);
    // Equal counts with different nominal widths still lower normally.
    let mut preparation = service.preparation();
    preparation.plugins = std::sync::Arc::clone(&library);
    preparation
        .graph
        .sync_plugin_ports(plugin, 2, &[1, 1])
        .unwrap();
    prepare_without_faults(&preparation);
}

/// A freshly added Media Playlist node is a first-class citizen: it carries
/// an empty playlist state and the default engine settings, and the
/// unconnected node still prepares (a media node is 0 inputs / 1 output).
#[test]
fn a_media_playlist_node_is_born_with_empty_playlist_state_and_default_engine_settings() {
    use moiren_engine::{host::NodeConfig, media::MediaSettings};

    let mut service = ServiceGraph::default();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::MediaPlaylist,
            channels: 2,
        })
        .unwrap();
    let sink = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Sink)
        .unwrap()
        .id();
    service
        .edit(GraphEdit::BindOutput {
            node: sink,
            endpoint_id: "output".into(),
        })
        .unwrap();

    let snapshot = service.snapshot();
    let node = snapshot
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::MediaPlaylist)
        .unwrap();
    let state = snapshot.node(node.id()).unwrap();
    assert_eq!(state.media, Some(MediaState::empty()));
    assert_eq!(
        state.builtin,
        BuiltinState::MediaPlaylist(MediaSettings::default())
    );
    let project = service.preparation().engine_project(256).unwrap();
    assert_eq!(
        project.nodes[&node.id()],
        NodeConfig::MediaPlaylist(MediaSettings::default())
    );
}

#[test]
fn non_media_nodes_carry_no_playlist_state() {
    let mut service = ServiceGraph::default();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Recorder,
            channels: 2,
        })
        .unwrap();
    assert!(
        service
            .snapshot()
            .nodes
            .iter()
            .all(|state| state.media.is_none())
    );
}

/// Playlist state is kind-matched: only a Media Playlist node carries one,
/// a Media Playlist node without one is corrupt, and domain errors surface
/// verbatim from the media validator.
#[test]
fn media_state_validation_is_kind_matched_and_domain_checked() {
    let mut service = ServiceGraph::default();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::MediaPlaylist,
            channels: 2,
        })
        .unwrap();
    let snapshot = service.snapshot();
    let media_id = snapshot
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::MediaPlaylist)
        .unwrap()
        .id();
    let topology = snapshot.graph.get_node(media_id).unwrap();
    let input_channels = topology.inputs().first().map_or(0, |port| port.channels());
    let state = snapshot.node(media_id).unwrap().clone();
    validate_node_state(&state, topology.kind(), input_channels, topology.channels()).unwrap();

    let (non_media_id, _) = io_ids(&service);
    let non_media_topology = snapshot.graph.get_node(non_media_id).unwrap();
    let mut misplaced = snapshot.node(non_media_id).unwrap().clone();
    misplaced.media = Some(MediaState::empty());
    assert_eq!(
        validate_node_state(
            &misplaced,
            non_media_topology.kind(),
            non_media_topology
                .inputs()
                .first()
                .map_or(0, |port| port.channels()),
            non_media_topology.channels(),
        )
        .unwrap_err(),
        "Only Media Playlist nodes can carry a playlist"
    );

    let mut stripped = state.clone();
    stripped.media = None;
    assert_eq!(
        validate_node_state(
            &stripped,
            topology.kind(),
            input_channels,
            topology.channels()
        )
        .unwrap_err(),
        "The Media Playlist node is missing its playlist state"
    );

    let mut invalid = state.media.clone().unwrap();
    invalid.active = 1;
    let mut holder = state;
    holder.media = Some(invalid);
    assert_eq!(
        validate_node_state(
            &holder,
            topology.kind(),
            input_channels,
            topology.channels()
        )
        .unwrap_err(),
        "active playlist index is out of range"
    );
}

/// The builtin settings resolve to the engine's media node config, and
/// carrying them to any other kind stays an error. The buffer range itself
/// remains the engine's call through the isolated validation graph.
#[test]
fn media_playlist_builtin_state_resolves_its_engine_config_and_rejects_other_kinds() {
    use moiren_engine::{host::NodeConfig, media::MediaSettings};

    assert_eq!(
        BuiltinState::for_kind(NodeKind::MediaPlaylist),
        BuiltinState::MediaPlaylist(MediaSettings::default())
    );
    let settings = MediaSettings {
        buffer_frames: 2_048,
    };
    let state = BuiltinState::MediaPlaylist(settings);
    assert_eq!(state.media_playlist(), Some(&settings));
    assert_eq!(BuiltinState::None.media_playlist(), None);
    assert_eq!(
        state.node_config(NodeKind::MediaPlaylist).unwrap(),
        Some(NodeConfig::MediaPlaylist(settings))
    );
    assert!(
        state
            .node_config(NodeKind::Gain)
            .unwrap_err()
            .contains("cannot configure")
    );
    assert!(
        BuiltinState::MediaPlaylist(MediaSettings { buffer_frames: 0 })
            .validate(NodeKind::MediaPlaylist, 0, 2)
            .is_err()
    );
}

// --- `GraphEdit::EditMedia` and the playback cursor checkpoint ---

/// A default service with one extra Media Playlist node appended; the node
/// id is the graph's last topology entry.
fn media_service_with_node() -> (ServiceGraph, NodeId) {
    let mut service = ServiceGraph::default();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::MediaPlaylist,
            channels: 2,
        })
        .unwrap();
    let node = service.snapshot().graph.nodes().last().unwrap().id();
    (service, node)
}

fn media_track(index: usize) -> crate::service::Track {
    crate::service::Track::from_path(
        &std::path::PathBuf::from(format!("C:/music/{index}.mp3")),
        Some(index as u64),
    )
}

/// Borrowed playlist state of `node`, for content assertions. A free
/// function because a closure cannot tie the returned reference to the
/// snapshot borrow the way elided lifetimes do here.
fn media_of(snapshot: &GraphSnapshot, node: NodeId) -> &crate::service::MediaState {
    snapshot.node(node).unwrap().media.as_ref().unwrap()
}

#[test]
fn edit_media_add_tracks_appends_inserts_and_bumps_the_candidate_revision() {
    use crate::service::MediaEdit;

    let (mut service, node) = media_service_with_node();
    let titles = |snapshot: &GraphSnapshot| -> Vec<String> {
        snapshot
            .node(node)
            .unwrap()
            .media
            .as_ref()
            .unwrap()
            .playlists[0]
            .tracks
            .iter()
            .map(|track| track.title.clone())
            .collect()
    };

    let revision = service.snapshot().candidate_revision;
    service
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::AddTracks {
                playlist: 0,
                tracks: vec![media_track(0), media_track(1)],
                at: None,
            },
        })
        .unwrap();
    assert_eq!(titles(&service.snapshot()), ["0", "1"]);
    assert_eq!(service.snapshot().candidate_revision, revision + 1);

    let revision = service.snapshot().candidate_revision;
    service
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::AddTracks {
                playlist: 0,
                tracks: vec![media_track(2)],
                at: Some(0),
            },
        })
        .unwrap();
    assert_eq!(titles(&service.snapshot()), ["2", "0", "1"]);
    assert_eq!(service.snapshot().candidate_revision, revision + 1);
}

#[test]
fn edit_media_remove_track_drops_a_track_and_bumps_the_candidate_revision() {
    use crate::service::MediaEdit;

    let (mut service, node) = media_service_with_node();
    service
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::AddTracks {
                playlist: 0,
                tracks: vec![media_track(0), media_track(1)],
                at: None,
            },
        })
        .unwrap();
    service.checkpoint_media_current(node, Some(1));
    let revision = service.snapshot().candidate_revision;
    service
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::RemoveTrack {
                playlist: 0,
                index: 0,
            },
        })
        .unwrap();
    let snapshot = service.snapshot();
    let media = snapshot.node(node).unwrap().media.as_ref().unwrap();
    let titles: Vec<String> = media.playlists[0]
        .tracks
        .iter()
        .map(|track| track.title.clone())
        .collect();
    assert_eq!(titles, ["1"]);
    assert_eq!(
        media.current,
        Some(0),
        "the cursor backfills to the same track"
    );
    assert_eq!(service.snapshot().candidate_revision, revision + 1);
}

#[test]
fn edit_media_clear_empties_the_active_list_and_bumps_the_candidate_revision() {
    use crate::service::MediaEdit;

    let (mut service, node) = media_service_with_node();
    service
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::AddTracks {
                playlist: 0,
                tracks: vec![media_track(0), media_track(1)],
                at: None,
            },
        })
        .unwrap();
    service.checkpoint_media_current(node, Some(1));
    let revision = service.snapshot().candidate_revision;
    service
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::Clear { playlist: 0 },
        })
        .unwrap();
    let snapshot = service.snapshot();
    let media = snapshot.node(node).unwrap().media.as_ref().unwrap();
    assert!(media.playlists[0].tracks.is_empty());
    assert_eq!(media.current, None, "clearing forgets the cursor");
    assert_eq!(service.snapshot().candidate_revision, revision + 1);
}

#[test]
fn edit_media_move_track_reorders_tracks_and_bumps_the_candidate_revision() {
    use crate::service::MediaEdit;

    let (mut service, node) = media_service_with_node();
    service
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::AddTracks {
                playlist: 0,
                tracks: vec![media_track(0), media_track(1), media_track(2)],
                at: None,
            },
        })
        .unwrap();
    service.checkpoint_media_current(node, Some(0));
    let revision = service.snapshot().candidate_revision;
    service
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::MoveTrack {
                playlist: 0,
                from: 0,
                to: 2,
            },
        })
        .unwrap();
    let snapshot = service.snapshot();
    let media = snapshot.node(node).unwrap().media.as_ref().unwrap();
    let titles: Vec<String> = media.playlists[0]
        .tracks
        .iter()
        .map(|track| track.title.clone())
        .collect();
    assert_eq!(titles, ["1", "2", "0"]);
    assert_eq!(media.current, Some(2), "the cursor follows the moved track");
    assert_eq!(service.snapshot().candidate_revision, revision + 1);
}

#[test]
fn edit_media_set_mode_changes_the_play_mode_and_bumps_the_candidate_revision() {
    use crate::service::{MediaEdit, PlayMode};

    let (mut service, node) = media_service_with_node();
    let revision = service.snapshot().candidate_revision;
    service
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::SetMode(PlayMode::Shuffle),
        })
        .unwrap();
    assert_eq!(
        service
            .snapshot()
            .node(node)
            .unwrap()
            .media
            .as_ref()
            .unwrap()
            .mode,
        PlayMode::Shuffle
    );
    assert_eq!(service.snapshot().candidate_revision, revision + 1);
}

#[test]
fn edit_media_playlist_list_edits_add_rename_activate_remove_and_bump_the_candidate_revision() {
    use crate::service::MediaEdit;

    let (mut service, node) = media_service_with_node();

    let revision = service.snapshot().candidate_revision;
    service
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::AddPlaylist {
                name: "second".into(),
            },
        })
        .unwrap();
    assert_eq!(media_of(&service.snapshot(), node).playlists.len(), 2);
    assert_eq!(
        media_of(&service.snapshot(), node).active,
        0,
        "appending a list keeps the active one"
    );
    assert_eq!(service.snapshot().candidate_revision, revision + 1);

    let revision = service.snapshot().candidate_revision;
    service
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::RenamePlaylist {
                playlist: 1,
                name: "renamed".into(),
            },
        })
        .unwrap();
    assert_eq!(
        media_of(&service.snapshot(), node).playlists[1].name,
        "renamed"
    );
    assert_eq!(service.snapshot().candidate_revision, revision + 1);

    let revision = service.snapshot().candidate_revision;
    service
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::SetActivePlaylist { playlist: 1 },
        })
        .unwrap();
    assert_eq!(media_of(&service.snapshot(), node).active, 1);
    assert_eq!(service.snapshot().candidate_revision, revision + 1);

    let revision = service.snapshot().candidate_revision;
    service
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::RemovePlaylist { playlist: 0 },
        })
        .unwrap();
    let snapshot = service.snapshot();
    let media = media_of(&snapshot, node);
    assert_eq!(media.playlists.len(), 1);
    assert_eq!(media.playlists[0].name, "renamed");
    assert_eq!(
        media.active, 0,
        "removing a list before the active one shifts the active index left"
    );
    assert_eq!(service.snapshot().candidate_revision, revision + 1);
}

/// Playlist content never rebuilds the prepared plan: `edit` reports
/// non-structural exactly like `SetLabel`, in contrast to `AddNode`, and no
/// node enters the preparing set.
#[test]
fn edit_media_is_non_structural_like_set_label_and_leaves_no_preparing_nodes() {
    use crate::service::MediaEdit;

    let (mut service, node) = media_service_with_node();
    // The fixture's structural add leaves the node pending; simulate the
    // engine's plan confirmation so the set starts empty.
    let revision = service.snapshot().candidate_revision;
    service.preparing(SessionGeneration(1), revision);
    service.running(SessionGeneration(1), revision);
    assert!(
        !service
            .edit(GraphEdit::EditMedia {
                node,
                edit: MediaEdit::AddTracks {
                    playlist: 0,
                    tracks: vec![media_track(0)],
                    at: None,
                },
            })
            .unwrap()
    );
    assert!(service.snapshot().preparing_nodes.is_empty());
    assert!(
        !service
            .edit(GraphEdit::SetLabel {
                node,
                label: "Jukebox".into(),
            })
            .unwrap()
    );
    assert!(service.snapshot().preparing_nodes.is_empty());
    assert!(
        service
            .edit(GraphEdit::AddNode {
                kind: NodeKind::Eq,
                channels: 2,
            })
            .unwrap()
    );
    let snapshot = service.snapshot();
    assert_eq!(snapshot.candidate_revision, revision + 3);
    assert_eq!(
        snapshot.preparing_nodes,
        vec![snapshot.graph.nodes().last().unwrap().id()],
        "only the structural AddNode marks a node as preparing"
    );
}

#[test]
fn edit_media_rejects_an_out_of_range_track_and_keeps_the_fault_on_the_node() {
    use crate::service::MediaEdit;

    let (mut service, node) = media_service_with_node();
    service
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::AddTracks {
                playlist: 0,
                tracks: vec![media_track(0)],
                at: None,
            },
        })
        .unwrap();
    let before = service.snapshot();
    assert!(
        service
            .edit(GraphEdit::EditMedia {
                node,
                edit: MediaEdit::RemoveTrack {
                    playlist: 0,
                    index: 999
                },
            })
            .is_err()
    );
    let after = service.snapshot();
    assert_eq!(after.nodes, before.nodes, "a failed edit changes no state");
    assert_eq!(after.candidate_revision, before.candidate_revision);
    assert!(
        after
            .faults
            .iter()
            .any(|fault| fault.subject == GraphSubject::Node(node)),
        "the rejection lands on the media node"
    );
    assert_eq!(
        after.last_error.as_deref(),
        Some("track index is out of range")
    );
}

#[test]
fn edit_media_rejects_a_non_media_node_without_changing_state() {
    use crate::service::{MediaEdit, PlayMode};

    let (mut service, media_node) = media_service_with_node();
    let source = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|entry| entry.kind() == NodeKind::Source)
        .unwrap()
        .id();
    let before = service.snapshot();
    assert!(
        service
            .edit(GraphEdit::EditMedia {
                node: source,
                edit: MediaEdit::SetMode(PlayMode::Shuffle),
            })
            .is_err()
    );
    let after = service.snapshot();
    assert_eq!(after.nodes, before.nodes);
    assert_eq!(after.candidate_revision, before.candidate_revision);
    assert!(after.node_faulted(source));
    assert_eq!(
        after.node(media_node).unwrap().media,
        before.node(media_node).unwrap().media
    );
}

#[test]
fn edit_media_add_tracks_round_trips_through_undo_and_redo() {
    use crate::service::MediaEdit;

    let (mut service, node) = media_service_with_node();
    service
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::AddTracks {
                playlist: 0,
                tracks: vec![media_track(0), media_track(1)],
                at: None,
            },
        })
        .unwrap();
    let track_count = |snapshot: &GraphSnapshot| -> usize {
        snapshot
            .node(node)
            .unwrap()
            .media
            .as_ref()
            .unwrap()
            .playlists[0]
            .tracks
            .len()
    };
    assert_eq!(track_count(&service.snapshot()), 2);
    assert!(service.undo());
    assert_eq!(
        track_count(&service.snapshot()),
        0,
        "undo restores the empty playlist"
    );
    assert!(service.redo());
    assert_eq!(
        track_count(&service.snapshot()),
        2,
        "redo replays the added tracks"
    );
}

#[test]
fn move_track_edits_undo_as_two_separate_steps() {
    use crate::service::MediaEdit;

    let (mut service, node) = media_service_with_node();
    let titles = |snapshot: &GraphSnapshot| -> Vec<String> {
        snapshot
            .node(node)
            .unwrap()
            .media
            .as_ref()
            .unwrap()
            .playlists[0]
            .tracks
            .iter()
            .map(|track| track.title.clone())
            .collect()
    };
    service
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::AddTracks {
                playlist: 0,
                tracks: vec![media_track(0), media_track(1), media_track(2)],
                at: None,
            },
        })
        .unwrap();
    service
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::MoveTrack {
                playlist: 0,
                from: 0,
                to: 2,
            },
        })
        .unwrap();
    service
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::MoveTrack {
                playlist: 0,
                from: 0,
                to: 1,
            },
        })
        .unwrap();
    assert_eq!(titles(&service.snapshot()), ["2", "1", "0"]);
    assert!(service.undo());
    assert_eq!(
        titles(&service.snapshot()),
        ["1", "2", "0"],
        "each move undoes on its own step"
    );
    assert!(service.undo());
    assert_eq!(titles(&service.snapshot()), ["0", "1", "2"]);
}

#[test]
fn set_mode_edits_coalesce_into_one_undo_step() {
    use crate::service::{MediaEdit, PlayMode};

    let (mut service, node) = media_service_with_node();
    let mode = |snapshot: &GraphSnapshot| -> PlayMode {
        snapshot.node(node).unwrap().media.as_ref().unwrap().mode
    };
    service
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::SetMode(PlayMode::Shuffle),
        })
        .unwrap();
    service
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::SetMode(PlayMode::ListLoop),
        })
        .unwrap();
    assert_eq!(mode(&service.snapshot()), PlayMode::ListLoop);
    assert!(service.undo());
    assert_eq!(
        mode(&service.snapshot()),
        PlayMode::Sequential,
        "one undo lands before both taps: they collapsed into one step \
         (two entries would stop at Shuffle first)"
    );
}

#[test]
fn checkpoint_media_current_moves_the_cursor_without_revision_undo_or_rebuild_changes() {
    use crate::service::MediaEdit;

    let (mut service, node) = media_service_with_node();
    service
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::AddTracks {
                playlist: 0,
                tracks: vec![media_track(0), media_track(1)],
                at: None,
            },
        })
        .unwrap();
    // The fixture's structural add leaves the node pending; simulate the
    // engine's plan confirmation so the set starts empty.
    let revision = service.snapshot().candidate_revision;
    service.preparing(SessionGeneration(1), revision);
    service.running(SessionGeneration(1), revision);
    let generation = service.snapshot().plugin_state_generation;
    let can_undo = service.snapshot().can_undo;

    assert!(service.checkpoint_media_current(node, Some(1)));
    let snapshot = service.snapshot();
    assert_eq!(
        snapshot.node(node).unwrap().media.as_ref().unwrap().current,
        Some(1)
    );
    assert_eq!(snapshot.candidate_revision, revision);
    assert_eq!(
        snapshot.plugin_state_generation,
        generation + 1,
        "the autosave generation tracks the cursor"
    );
    assert_eq!(snapshot.can_undo, can_undo);
    assert!(snapshot.preparing_nodes.is_empty());

    // The same value again is not a change and does not bump the generation.
    assert!(!service.checkpoint_media_current(node, Some(1)));
    assert_eq!(service.snapshot().plugin_state_generation, generation + 1);

    // Indexes past the active list are dropped without change.
    assert!(!service.checkpoint_media_current(node, Some(2)));
    assert!(!service.checkpoint_media_current(node, Some(usize::MAX)));

    // Non-media and vanished nodes are not checkpoint targets.
    let source = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|entry| entry.kind() == NodeKind::Source)
        .unwrap()
        .id();
    assert!(!service.checkpoint_media_current(source, Some(0)));
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::MediaPlaylist,
            channels: 2,
        })
        .unwrap();
    let gone = service.snapshot().graph.nodes().last().unwrap().id();
    service.edit(GraphEdit::RemoveNode(gone)).unwrap();
    assert!(!service.checkpoint_media_current(gone, Some(0)));

    // Deselecting is a real change, and repeating it is not.
    assert!(service.checkpoint_media_current(node, None));
    assert_eq!(
        service
            .snapshot()
            .node(node)
            .unwrap()
            .media
            .as_ref()
            .unwrap()
            .current,
        None
    );
    assert!(!service.checkpoint_media_current(node, None));
}

#[test]
fn undo_and_redo_bump_plugin_revisions_and_prune_removed_preparing_nodes() {
    let mut service = ServiceGraph::default();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Plugin,
            channels: 2,
        })
        .unwrap();
    let plugin_node = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|entry| entry.kind() == NodeKind::Plugin)
        .unwrap()
        .id();

    let mut snap = service.snapshot();
    snap.nodes
        .iter_mut()
        .find(|entry| entry.id == plugin_node)
        .unwrap()
        .plugin = Some(PluginAssignment {
        id: "com.example.undo".into(),
        preset: Some(vec![1, 2, 3]),
        preset_program: None,
    });
    service.replace(snap.graph, snap.nodes).unwrap();
    let rev_initial = service.snapshot().plugin_revisions[&plugin_node];
    assert!(rev_initial >= 1);

    // Edit preset via direct checkpoint then remove node so undo/redo exercises
    // both revision bumping and preparing_nodes pruning.
    let mut updated = service.snapshot();
    updated
        .nodes
        .iter_mut()
        .find(|entry| entry.id == plugin_node)
        .unwrap()
        .plugin
        .as_mut()
        .unwrap()
        .preset = Some(vec![9, 8, 7]);
    service.replace(updated.graph, updated.nodes).unwrap();
    let rev_after_change = service.snapshot().plugin_revisions[&plugin_node];
    assert!(rev_after_change > rev_initial);

    // Undo restores preset [1, 2, 3] and must advance plugin_revisions strictly
    // above rev_after_change so the engine reloads the undone chunk.
    assert!(service.undo());
    let after_undo = service.snapshot();
    assert_eq!(
        after_undo
            .node(plugin_node)
            .unwrap()
            .plugin
            .as_ref()
            .unwrap()
            .preset
            .as_deref(),
        Some(&[1u8, 2, 3][..])
    );
    let rev_after_undo = after_undo.plugin_revisions[&plugin_node];
    assert!(rev_after_undo > rev_after_change);
    assert!(after_undo.preparing_nodes.contains(&plugin_node));

    // Dirty checkpoint must be refused while the plugin node is preparing.
    assert!(!service.checkpoint_plugin_state(plugin_node, vec![42, 43]));

    // Redo restores [9, 8, 7] and again advances plugin_revisions strictly.
    assert!(service.redo());
    let after_redo = service.snapshot();
    assert!(after_redo.plugin_revisions[&plugin_node] > rev_after_undo);

    // Undo of AddNode removes the node: preparing_nodes must not retain it.
    let mut service2 = ServiceGraph::default();
    service2
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Gain,
            channels: 2,
        })
        .unwrap();
    let added = service2.snapshot().graph.nodes().last().unwrap().id();
    assert!(service2.undo());
    assert!(!service2.snapshot().preparing_nodes.contains(&added));
}
