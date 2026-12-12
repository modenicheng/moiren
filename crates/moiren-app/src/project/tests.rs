use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use moiren_core::graph::{ChannelConstraint, NodeKind, PortKind, SendParams, SendTap};
use moiren_engine::{
    host::NodeConfig,
    meter::MeterSettings,
    processor::{
        ChannelMapperSettings, DelaySettings, EqBand, EqSettings, GateSettings, LimiterSettings,
    },
    recorder::RecorderSettings,
    spectrum::SpectrumSettings,
};

use super::*;
use crate::service::{BuiltinState, GraphEdit, InputSelection, ServiceGraph, SessionSpec};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

/// The byte-exact project document the application wrote before the builtin
/// dynamics nodes gained their sidechain input (design 27): the three
/// dynamics kinds declare `input_count: 1` and every route onto them lands
/// on input 0, the main input.
const LEGACY_DYNAMICS_SINGLE_INPUT: &str =
    include_str!("../../tests/fixtures/legacy-dynamics-single-input.json");

#[test]
fn audio_defaults_and_directional_overrides_round_trip_without_active_state() {
    use moiren_engine::{
        audio_config::{AudioBackend, ProcessingPrecision, SampleFormat},
        node::DeviceMode,
    };
    let directory = TestDirectory::new();
    let path = directory.file("audio-preferences.json");
    let mut preferences = AppPreferences::default();
    preferences.audio.backend = AudioBackend::Asio;
    preferences.audio.processing.sample_rate = 96_000;
    preferences.audio.processing.precision = ProcessingPrecision::F64;
    preferences.audio.input.buffer_frames = Some(128);
    let mut output = preferences.audio.output;
    output.sample_rate = Some(88_200);
    output.format = SampleFormat::Pcm24;
    output.mode = DeviceMode::Exclusive;
    output.buffer_frames = Some(512);
    preferences
        .audio
        .output_overrides
        .insert("{stable-endpoint}".into(), output);
    save_preferences_at(&path, &preferences).unwrap();
    let restored = load_preferences_at(&path).unwrap();
    assert_eq!(restored, preferences);
    assert_eq!(
        restored.audio.effective_input("{stable-endpoint}"),
        restored.audio.input
    );
    assert_eq!(restored.audio.effective_output("{stable-endpoint}"), output);
    let document: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert!(document.get("active_audio_settings").is_none());
}

#[test]
fn mixed_backend_bindings_survive_project_round_trip_without_a_catalog() {
    use moiren_engine::audio_config::AudioBackend;
    let mut service = ServiceGraph::default();
    let graph = service.snapshot().graph;
    let source = graph
        .nodes()
        .iter()
        .find(|n| n.kind() == NodeKind::Source)
        .unwrap()
        .id();
    let sink = graph
        .nodes()
        .iter()
        .find(|n| n.kind() == NodeKind::Sink)
        .unwrap()
        .id();
    let asio_id = "asio:{01234567-89AB-CDEF-0123-456789ABCDEF}";
    service
        .edit(GraphEdit::BindSource {
            node: source,
            source: InputSelection::Physical {
                endpoint_id: asio_id.into(),
            },
        })
        .unwrap();
    service
        .edit(GraphEdit::BindOutput {
            node: sink,
            endpoint_id: "windows-speakers".into(),
        })
        .unwrap();
    let path = TestDirectory::new();
    let file = path.file("mixed.moiren");
    let project = ProjectDocument::from_graph("Mixed audio", &service.snapshot()).unwrap();
    save_project(&file, &project).unwrap();
    let restored = load_project(&file).unwrap();
    assert_eq!(restored, project);
    let prepared = restored
        .restore_graph()
        .unwrap()
        .engine_project(256)
        .unwrap();
    assert!(prepared.nodes.values().any(|node| matches!(node, NodeConfig::Input(input) if input.device.backend == AudioBackend::Asio)));
    assert!(prepared.nodes.values().any(|node| matches!(node, NodeConfig::Output(output) if output.device.backend == AudioBackend::Wasapi)));
}

#[test]
fn invalid_audio_preferences_do_not_replace_a_valid_file() {
    let directory = TestDirectory::new();
    let path = directory.file("preferences.json");
    save_preferences_at(&path, &AppPreferences::default()).unwrap();
    let original = fs::read(&path).unwrap();
    let mut preferences = AppPreferences::default();
    preferences.audio.output.buffer_frames = Some(481);
    assert!(save_preferences_at(&path, &preferences).is_err());
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn old_preferences_inherit_audio_defaults_and_projects_persist_processing_only() {
    use moiren_engine::audio_config::{AudioSettings, ProcessingPrecision};
    let directory = TestDirectory::new();
    let path = directory.file("preferences.json");
    fs::write(&path, br#"{"version":1,"density":"compact"}"#).unwrap();
    assert_eq!(
        load_preferences_at(&path).unwrap().audio,
        AudioSettings::default()
    );
    let mut document =
        ProjectDocument::from_graph("96k project", &ServiceGraph::default().snapshot()).unwrap();
    let mut processing = AudioSettings::default().processing;
    processing.sample_rate = 96_000;
    processing.precision = ProcessingPrecision::F64;
    document.processing = Some(processing);
    let project_path = directory.file("project.moiren");
    save_project(&project_path, &document).unwrap();
    assert_eq!(
        load_project(&project_path).unwrap().processing,
        Some(processing)
    );
    let mut old = serde_json::to_value(document).unwrap();
    old.as_object_mut().unwrap().remove("processing");
    let restored: ProjectDocument = serde_json::from_value(old).unwrap();
    assert_eq!(restored.processing, None);
    restored.validate().unwrap();
}

#[test]
fn project_processing_block_takes_precedence_over_legacy_session_block() {
    let spec = session(InputSelection::Tone {
        frequency_hz: 440.0,
    });
    let mut document = ProjectDocument::new("Processing settings", &spec);
    assert_eq!(
        document.session_spec().unwrap().unwrap().max_block_frames,
        512
    );
    document.processing = Some(moiren_engine::audio_config::ProcessingSettings {
        block_frames: 1024,
        ..Default::default()
    });
    assert_eq!(
        document.session_spec().unwrap().unwrap().max_block_frames,
        1024
    );
    assert_eq!(document.session.as_ref().unwrap().max_block_frames, 512);
}

fn builtin_settings_cases() -> Vec<(NodeKind, BuiltinState)> {
    vec![
        (
            NodeKind::Eq,
            BuiltinState::Eq(EqSettings {
                bands: vec![
                    EqBand {
                        frequency_hz: 2345.0,
                        gain_db: -3.0,
                        q: 2.5,
                        ..EqBand::default()
                    },
                    EqBand {
                        id: 2,
                        enabled: false,
                        ..EqBand::default()
                    },
                ],
            }),
        ),
        (
            NodeKind::Gate,
            BuiltinState::Gate(GateSettings {
                threshold_db: -35.0,
                attack_ms: 3.0,
                release_ms: 250.0,
                hold_ms: 30.0,
                range_db: -60.0,
                ..GateSettings::default()
            }),
        ),
        (
            NodeKind::Limiter,
            BuiltinState::Limiter(LimiterSettings {
                threshold_db: -4.0,
                release_ms: 200.0,
                input_gain_db: 3.0,
                ..LimiterSettings::default()
            }),
        ),
        (
            NodeKind::Delay,
            BuiltinState::Delay(DelaySettings {
                delay_ms: 375.0,
                feedback: 0.4,
                mix: 0.3,
                max_delay_ms: 1500.0,
            }),
        ),
        (
            NodeKind::ChannelMapper,
            BuiltinState::ChannelMapper(ChannelMapperSettings {
                mapping: vec![1, 0],
                ..Default::default()
            }),
        ),
        (
            NodeKind::Recorder,
            BuiltinState::Recorder(RecorderSettings {
                capacity_frames: 1234,
            }),
        ),
        (
            NodeKind::Meter,
            BuiltinState::Meter(MeterSettings { window_frames: 777 }),
        ),
        (
            NodeKind::SpectrumAnalyzer,
            BuiltinState::SpectrumAnalyzer(SpectrumSettings {
                fft_size: 256,
                hop_frames: 64,
            }),
        ),
    ]
}

#[test]
fn builtin_settings_persist_and_reach_engine_project_without_loss() {
    use crate::service::{DynamicsProcessor, SidechainParameter};
    use moiren_core::protocol::{ParamValue, ParameterId};
    use moiren_engine::host::ParameterTarget;
    use moiren_engine::processor::{Gate, Limiter};

    let mut service = ServiceGraph::default();
    for (kind, state) in builtin_settings_cases() {
        service
            .edit(GraphEdit::AddNode { kind, channels: 2 })
            .unwrap();
        let node = service.snapshot().graph.nodes().last().unwrap().id();
        service.edit(GraphEdit::SetBuiltin { node, state }).unwrap();
    }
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

    let dir = TestDirectory::new();
    let path = dir.file("builtins.moiren");
    let document = ProjectDocument::from_graph("Builtins", &service.snapshot()).unwrap();
    save_project(&path, &document).unwrap();
    let decoded = load_project(&path).unwrap();
    assert_eq!(decoded, document);
    let (graph, nodes) = decoded.graph.unwrap().restore().unwrap();
    let mut restored = ServiceGraph::default();
    restored.replace(graph, nodes).unwrap();

    let snapshot = restored.snapshot();
    let project = restored.preparation().engine_project(256).unwrap();
    let node_of = |kind: NodeKind| {
        snapshot
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == kind)
            .unwrap()
            .id()
    };
    let prepared = |node| {
        let mut pairs: Vec<(ParameterId, ParamValue)> = project
            .parameters
            .iter()
            .filter_map(|desired| match desired.target {
                ParameterTarget::Node {
                    node: target,
                    parameter,
                } if target == node => Some((parameter, desired.value)),
                _ => None,
            })
            .collect();
        pairs.sort_by_key(|(parameter, _)| parameter.0);
        pairs
    };
    for (kind, expected_state) in builtin_settings_cases() {
        let node = node_of(kind);
        assert_eq!(snapshot.node(node).unwrap().builtin, expected_state);
        // Gate and Limiter prepare from the static default (design 27,
        // S3b-2); the real settings reach the engine losslessly as initial
        // parameters, asserted against the fixture values below.
        let expected_config = match expected_state {
            BuiltinState::Eq(settings) => NodeConfig::Eq(settings),
            BuiltinState::Gate(_) => NodeConfig::Gate(GateSettings::default()),
            BuiltinState::Limiter(_) => NodeConfig::Limiter(LimiterSettings::default()),
            BuiltinState::Delay(settings) => NodeConfig::Delay(settings),
            BuiltinState::ChannelMapper(settings) => NodeConfig::ChannelMapper(settings),
            BuiltinState::Recorder(settings) => NodeConfig::Recorder(settings),
            BuiltinState::Meter(settings) => NodeConfig::Meter(settings),
            BuiltinState::SpectrumAnalyzer(settings) => NodeConfig::SpectrumAnalyzer(settings),
            BuiltinState::MediaPlaylist(settings) => NodeConfig::MediaPlaylist(settings),
            BuiltinState::None => unreachable!("fixture has explicit settings"),
        };
        assert_eq!(project.nodes[&node], expected_config);
    }
    let fixture_gate = match builtin_settings_cases()
        .into_iter()
        .find(|(fixture_kind, _)| *fixture_kind == NodeKind::Gate)
    {
        Some((_, BuiltinState::Gate(settings))) => settings,
        _ => unreachable!("fixture has Gate settings"),
    };
    let fixture_limiter = match builtin_settings_cases()
        .into_iter()
        .find(|(fixture_kind, _)| *fixture_kind == NodeKind::Limiter)
    {
        Some((_, BuiltinState::Limiter(settings))) => settings,
        _ => unreachable!("fixture has Limiter settings"),
    };
    // Every kernel parameter, listed item by item from the fixture's
    // settings (never via the production value tables): eight direct Gate
    // fields plus the sidechain front, three Limiter fields plus the same
    // front. Both sides are sorted by parameter id, so only the id/value
    // pairing can differ, not the order.
    let mut expected_gate: Vec<(ParameterId, ParamValue)> = vec![
        (
            Gate::THRESHOLD,
            ParamValue::Float(fixture_gate.threshold_db),
        ),
        (Gate::ATTACK, ParamValue::Float(fixture_gate.attack_ms)),
        (Gate::RELEASE, ParamValue::Float(fixture_gate.release_ms)),
        (Gate::HOLD, ParamValue::Float(fixture_gate.hold_ms)),
        (Gate::RANGE, ParamValue::Float(fixture_gate.range_db)),
        (Gate::RATIO, ParamValue::Float(fixture_gate.ratio)),
        (Gate::KNEE, ParamValue::Float(fixture_gate.knee_db)),
        (Gate::DUCK, ParamValue::Bool(fixture_gate.duck)),
    ];
    expected_gate.extend(SidechainParameter::ALL.into_iter().map(|parameter| {
        (
            parameter.id(DynamicsProcessor::Gate),
            parameter.get(&fixture_gate.sidechain).param_value(),
        )
    }));
    expected_gate.sort_by_key(|(parameter, _)| parameter.0);
    let mut expected_limiter: Vec<(ParameterId, ParamValue)> = vec![
        (
            Limiter::THRESHOLD,
            ParamValue::Float(fixture_limiter.threshold_db),
        ),
        (
            Limiter::RELEASE,
            ParamValue::Float(fixture_limiter.release_ms),
        ),
        (
            Limiter::INPUT_GAIN,
            ParamValue::Float(fixture_limiter.input_gain_db),
        ),
    ];
    expected_limiter.extend(SidechainParameter::ALL.into_iter().map(|parameter| {
        (
            parameter.id(DynamicsProcessor::Limiter),
            parameter.get(&fixture_limiter.sidechain).param_value(),
        )
    }));
    expected_limiter.sort_by_key(|(parameter, _)| parameter.0);
    assert_eq!(prepared(node_of(NodeKind::Gate)), expected_gate);
    assert_eq!(prepared(node_of(NodeKind::Limiter)), expected_limiter);
}

#[test]
fn legacy_graph_documents_default_builtin_state_on_restore() {
    let mut service = ServiceGraph::default();
    for (kind, _) in builtin_settings_cases() {
        service
            .edit(GraphEdit::AddNode { kind, channels: 2 })
            .unwrap();
    }
    let document = GraphDocument::from_snapshot(&service.snapshot()).unwrap();
    let mut legacy = serde_json::to_value(document).unwrap();
    for node in legacy["nodes"].as_array_mut().unwrap() {
        node.as_object_mut().unwrap().remove("builtin");
        node.as_object_mut().unwrap().remove("input_channels");
    }
    let legacy: GraphDocument = serde_json::from_value(legacy).unwrap();
    assert!(
        legacy
            .nodes
            .iter()
            .all(|node| node.builtin == BuiltinState::None)
    );
    let (graph, nodes) = legacy.restore().unwrap();
    for node in graph.nodes() {
        assert_eq!(
            nodes
                .iter()
                .find(|state| state.id == node.id())
                .unwrap()
                .builtin,
            BuiltinState::for_kind(node.kind())
        );
    }
    let mut restored = ServiceGraph::default();
    restored.replace(graph, nodes).unwrap();
    assert_eq!(restored.snapshot().active_revision, None);
}

#[test]
fn channel_mapper_persistence_preserves_matrix_and_distinct_widths() {
    let mut service = ServiceGraph::default();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::ChannelMapper,
            channels: 2,
        })
        .unwrap();
    let mut document = GraphDocument::from_snapshot(&service.snapshot()).unwrap();
    let mapper = document
        .nodes
        .iter_mut()
        .find(|node| node.kind == GraphNodeKind::ChannelMapper)
        .unwrap();
    mapper.input_channels = Some(3);
    mapper.builtin = BuiltinState::ChannelMapper(ChannelMapperSettings {
        matrix: vec![vec![0.5, 0.0, 0.25], vec![0.0, 0.75, -0.5]],
        ..Default::default()
    });
    let decoded: GraphDocument =
        serde_json::from_slice(&serde_json::to_vec(&document).unwrap()).unwrap();
    let (graph, nodes) = decoded.restore().unwrap();
    let mapper = graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::ChannelMapper)
        .unwrap();
    assert_eq!(mapper.inputs()[0].channels(), 3);
    assert_eq!(mapper.channels(), 2);
    service.replace(graph, nodes).unwrap();
    assert_eq!(
        GraphDocument::from_snapshot(&service.snapshot()).unwrap(),
        document
    );

    let mut invalid = document.clone();
    invalid
        .nodes
        .iter_mut()
        .find(|node| node.kind == GraphNodeKind::ChannelMapper)
        .unwrap()
        .input_channels = Some(0);
    assert!(invalid.restore().is_err());
    let mut invalid = document.clone();
    invalid
        .nodes
        .iter_mut()
        .find(|node| node.kind == GraphNodeKind::ChannelMapper)
        .unwrap()
        .input_channels = Some(257);
    assert!(invalid.restore().is_err());
    let mut invalid = document;
    invalid.nodes[0].input_channels = Some(2);
    assert!(invalid.restore().is_err());
}

#[test]
fn invalid_builtin_documents_and_replacements_leave_candidate_unchanged() {
    let mut service = ServiceGraph::default();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Eq,
            channels: 2,
        })
        .unwrap();
    let document = GraphDocument::from_snapshot(&service.snapshot()).unwrap();
    for builtin in [
        BuiltinState::Eq(EqSettings {
            bands: vec![EqBand {
                q: 0.,
                ..EqBand::default()
            }],
        }),
        BuiltinState::ChannelMapper(ChannelMapperSettings::default()),
    ] {
        let mut invalid = document.clone();
        invalid.nodes.last_mut().unwrap().builtin = builtin.clone();
        assert!(invalid.restore().is_err());

        let preparation = service.preparation();
        let mut nodes = preparation.nodes;
        nodes.last_mut().unwrap().builtin = builtin;
        let before = service.snapshot();
        assert!(service.replace(preparation.graph, nodes).is_err());
        assert_eq!(service.snapshot(), before);
    }

    let mut invalid = serde_json::to_value(document).unwrap();
    invalid["nodes"][4]["builtin"] = serde_json::json!({ "kind": "unknown_processor" });
    assert!(serde_json::from_value::<GraphDocument>(invalid).is_err());
}

#[test]
fn compressor_properties_restore_and_prepare_the_saved_values() {
    let mut service = ServiceGraph::default();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Compressor,
            channels: 2,
        })
        .unwrap();
    let document = ProjectDocument::from_graph("Dynamics", &service.snapshot()).unwrap();
    let mut json = serde_json::to_value(&document).unwrap();
    let compressor = json["graph"]["nodes"]
        .as_array_mut()
        .unwrap()
        .last_mut()
        .unwrap();
    compressor["compressor"] = serde_json::json!({
        "input_gain_db": 2.0, "threshold_db": -24.0, "ratio": 3.0,
        "attack_ms": 5.0, "release_ms": 200.0, "hold_ms": 20.0,
        "knee_db": 3.0, "makeup_gain_db": 4.0, "output_gain_db": -2.0, "mix": 0.75
    });
    let restored: ProjectDocument =
        serde_json::from_value(json).expect("editable compressor properties must load");
    restored.validate().unwrap();
    let (graph, nodes) = restored.graph.as_ref().unwrap().restore().unwrap();
    let mut project_graph = crate::service::GraphPreparation {
        exports: Vec::new(),
        graph,
        nodes,
        revision: 1,
        plugin_revisions: Default::default(),
        plugins: crate::service::empty_library(),
    };
    let sink_id = project_graph
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Sink)
        .unwrap()
        .id();
    project_graph
        .nodes
        .iter_mut()
        .find(|node| node.id == sink_id)
        .unwrap()
        .output_endpoint_id = Some("output".into());
    let project = project_graph.engine_project(256).unwrap();
    let compressor_id = project_graph
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Compressor)
        .unwrap()
        .id();
    for (parameter, value) in [
        (crate::service::CompressorParameter::Threshold, -24.),
        (crate::service::CompressorParameter::Hold, 20.),
        (crate::service::CompressorParameter::Mix, 0.75),
    ] {
        assert!(project.parameters.iter().any(|desired| desired.target
            == moiren_engine::host::ParameterTarget::Node {
                node: compressor_id,
                parameter: parameter.id()
            }
            && desired.value == moiren_core::protocol::ParamValue::Float(value)));
    }
    assert_eq!(
        serde_json::to_value(&restored).unwrap()["graph"]["nodes"][4]["compressor"]["ratio"],
        3.0
    );
}

#[test]
fn sidechain_settings_persist_and_older_documents_default_and_stay_strict() {
    use crate::service::{BuiltinValue, DynamicsProcessor, SidechainParameter};
    use moiren_engine::processor::{SidechainSettings, SidechainSource};

    let mut service = ServiceGraph::default();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Compressor,
            channels: 2,
        })
        .unwrap();
    let compressor = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Compressor)
        .unwrap()
        .id();
    for (parameter, value) in [
        (SidechainParameter::Source, BuiltinValue::Int(2)),
        (SidechainParameter::Audition, BuiltinValue::Bool(true)),
        (SidechainParameter::HpfFreq, BuiltinValue::Float(150.0)),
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
    // The non-default settings survive the document round trip field by
    // field; untouched fields keep their defaults.
    let document = ProjectDocument::from_graph("Sidechain", &service.snapshot()).unwrap();
    let restored: ProjectDocument =
        serde_json::from_value(serde_json::to_value(&document).unwrap()).unwrap();
    restored.validate().unwrap();
    let sidechain = restored.graph.as_ref().unwrap().restore().unwrap().1[4]
        .compressor
        .sidechain;
    let expected = SidechainSettings {
        source: SidechainSource::External,
        audition: true,
        hpf_freq_hz: 150.0,
        stereo_link: 0.5,
        ..Default::default()
    };
    assert_eq!(sidechain, expected);
    // Documents from before the sidechain field carry no such key: they
    // load and take the engine defaults.
    let mut legacy = serde_json::to_value(&document).unwrap();
    legacy["graph"]["nodes"][4]["compressor"]
        .as_object_mut()
        .unwrap()
        .remove("sidechain");
    let compatible: ProjectDocument = serde_json::from_value(legacy).unwrap();
    compatible.validate().unwrap();
    assert_eq!(
        compatible.graph.unwrap().restore().unwrap().1[4]
            .compressor
            .sidechain,
        SidechainSettings::default()
    );
    // The embedded engine struct keeps `deny_unknown_fields`; an unknown key
    // inside `sidechain` is a corrupt document, not a silent extra.
    let mut unknown = serde_json::to_value(&document).unwrap();
    unknown["graph"]["nodes"][4]["compressor"]["sidechain"]["mystery"] = 1.into();
    assert!(serde_json::from_value::<ProjectDocument>(unknown).is_err());
}

#[test]
fn gate_ratio_knee_and_duck_persist_and_older_documents_default_and_stay_strict() {
    let mut service = ServiceGraph::default();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Gate,
            channels: 2,
        })
        .unwrap();
    let gate = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Gate)
        .unwrap()
        .id();
    service
        .edit(GraphEdit::SetBuiltinParameter {
            node: gate,
            parameter: crate::service::BuiltinParameter::GateRatio,
            value: 4.0,
        })
        .unwrap();
    service
        .edit(GraphEdit::SetBuiltinParameter {
            node: gate,
            parameter: crate::service::BuiltinParameter::GateKnee,
            value: 12.0,
        })
        .unwrap();
    service
        .edit(GraphEdit::SetGateDuck {
            node: gate,
            enabled: true,
        })
        .unwrap();
    // The non-default settings survive the document round trip field by
    // field; untouched fields keep their defaults.
    let document = ProjectDocument::from_graph("Gate", &service.snapshot()).unwrap();
    let restored: ProjectDocument =
        serde_json::from_value(serde_json::to_value(&document).unwrap()).unwrap();
    restored.validate().unwrap();
    assert_eq!(
        *restored.graph.as_ref().unwrap().restore().unwrap().1[4]
            .builtin
            .gate()
            .unwrap(),
        GateSettings {
            ratio: 4.0,
            knee_db: 12.0,
            duck: true,
            ..Default::default()
        }
    );
    // Documents from before the expander parameters carry only the original
    // five gate fields: they load and take the engine defaults (container
    // level serde default on `GateSettings`).
    let mut legacy = serde_json::to_value(&document).unwrap();
    let builtin = legacy["graph"]["nodes"][4]["builtin"]
        .as_object_mut()
        .unwrap();
    for field in ["ratio", "knee_db", "duck", "sidechain"] {
        assert!(builtin.remove(field).is_some(), "{field} was present");
    }
    let compatible: ProjectDocument = serde_json::from_value(legacy).unwrap();
    compatible.validate().unwrap();
    assert_eq!(
        *compatible.graph.unwrap().restore().unwrap().1[4]
            .builtin
            .gate()
            .unwrap(),
        GateSettings::default()
    );
    // The embedded engine struct keeps `deny_unknown_fields`; an unknown key
    // inside the gate settings is a corrupt document, not a silent extra.
    let mut unknown = serde_json::to_value(&document).unwrap();
    unknown["graph"]["nodes"][4]["builtin"]["mystery"] = 1.into();
    assert!(serde_json::from_value::<ProjectDocument>(unknown).is_err());
}

#[test]
fn older_documents_prepare_the_default_sidechain_initial_values() {
    use crate::service::{DynamicsProcessor, SidechainParameter};
    use moiren_engine::host::ParameterTarget;
    use moiren_engine::processor::SidechainSettings;

    let mut service = ServiceGraph::default();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Compressor,
            channels: 2,
        })
        .unwrap();
    let mut legacy =
        serde_json::to_value(ProjectDocument::from_graph("Legacy", &service.snapshot()).unwrap())
            .unwrap();
    legacy["graph"]["nodes"][4]["compressor"]
        .as_object_mut()
        .unwrap()
        .remove("sidechain");
    let restored: ProjectDocument = serde_json::from_value(legacy).unwrap();
    restored.validate().unwrap();
    let (graph, nodes) = restored.graph.as_ref().unwrap().restore().unwrap();
    let mut project_graph = crate::service::GraphPreparation {
        exports: Vec::new(),
        graph,
        nodes,
        revision: 1,
        plugin_revisions: Default::default(),
        plugins: crate::service::empty_library(),
    };
    let sink_id = project_graph
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Sink)
        .unwrap()
        .id();
    project_graph
        .nodes
        .iter_mut()
        .find(|node| node.id == sink_id)
        .unwrap()
        .output_endpoint_id = Some("output".into());
    let project = project_graph.engine_project(256).unwrap();
    let compressor_id = project_graph
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Compressor)
        .unwrap()
        .id();
    // Every sidechain parameter prepares with the default settings' value.
    let defaults = SidechainSettings::default();
    for parameter in SidechainParameter::ALL {
        assert!(
            project.parameters.iter().any(|desired| desired.target
                == ParameterTarget::Node {
                    node: compressor_id,
                    parameter: parameter.id(DynamicsProcessor::Compressor),
                }
                && desired.value == parameter.get(&defaults).param_value()),
            "{parameter:?} prepares its default"
        );
    }
}

#[test]
fn strip_balance_persists_and_older_documents_default_to_center() {
    let mut document = serde_json::to_value(
        ProjectDocument::from_graph("Balance", &ServiceGraph::default().snapshot()).unwrap(),
    )
    .unwrap();
    for version in [1, 2] {
        document["version"] = version.into();
        document["graph"]["nodes"][0]["mixer"]["balance"] = (-0.75).into();
        let restored = serde_json::from_value::<ProjectDocument>(document.clone())
            .unwrap()
            .migrate()
            .unwrap();
        assert_eq!(
            serde_json::to_value(restored).unwrap()["graph"]["nodes"][0]["mixer"]["balance"],
            -0.75
        );
        document["graph"]["nodes"][0]["mixer"]
            .as_object_mut()
            .unwrap()
            .remove("balance");
        let legacy = serde_json::from_value::<ProjectDocument>(document.clone())
            .unwrap()
            .migrate()
            .unwrap();
        assert_eq!(
            serde_json::to_value(legacy).unwrap()["graph"]["nodes"][0]["mixer"]["balance"],
            0.0
        );
    }
}

#[test]
fn mixer_layout_and_node_settings_round_trip_with_document_local_ids() {
    let mut service = ServiceGraph::default();
    let id = service.snapshot().nodes[0].id;
    let settings = crate::service::MixerState {
        gain: 0.5,
        muted: true,
        solo: true,
        channel_mode: 3,
        ..Default::default()
    };
    service
        .edit(GraphEdit::SetMixer {
            node: id,
            state: settings,
        })
        .unwrap();
    let mut document = ProjectDocument::from_graph("Mixer", &service.snapshot()).unwrap();
    document.layout.mixer_order = vec![3, 0, 2, 1];
    document.layout.mixer_width = 220.;
    document.layout.mixer_dock_width = 440.;
    document.layout.library_width = 300.;
    let json = serde_json::to_string(&document).unwrap();
    let restored: ProjectDocument = serde_json::from_str(&json).unwrap();
    restored.validate().unwrap();
    assert_eq!(restored.layout, document.layout);
    assert_eq!(
        restored.graph.as_ref().unwrap().restore().unwrap().1[0].mixer,
        settings
    );
    let mut invalid = restored.clone();
    invalid.layout.mixer_order = vec![0, 0];
    assert!(invalid.validate().is_err());
    invalid.layout.mixer_order = vec![99];
    assert!(invalid.validate().is_err());
    let mut old = serde_json::to_value(&restored).unwrap();
    for field in [
        "mixer_order",
        "mixer_width",
        "mixer_dock_width",
        "library_width",
    ] {
        old["layout"].as_object_mut().unwrap().remove(field);
    }
    for node in old["graph"]["nodes"].as_array_mut().unwrap() {
        node.as_object_mut().unwrap().remove("mixer");
        node.as_object_mut().unwrap().remove("compressor");
    }
    let compatible: ProjectDocument = serde_json::from_value(old).unwrap();
    compatible.validate().unwrap();
    assert_eq!(compatible.layout.mixer_width, 160.);
    assert_eq!(compatible.layout.library_width, 248.);
    assert!(
        compatible
            .graph
            .unwrap()
            .nodes
            .iter()
            .all(|node| node.compressor == Default::default())
    );
}

pub(super) struct TestDirectory(PathBuf);
impl TestDirectory {
    pub(super) fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "moiren-project-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    pub(super) fn file(&self, filename: &str) -> PathBuf {
        self.0.join(filename)
    }
}
impl Drop for TestDirectory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn session(source: InputSelection) -> SessionSpec {
    SessionSpec {
        source,
        output_endpoint_id: "{stable-output-identity}".into(),
        gain: 0.35,
        pan: -0.25,
        max_block_frames: 512,
    }
}

#[test]
fn legacy_run_limit_field_loads_and_is_dropped_on_resave() {
    let directory = TestDirectory::new();
    let path = directory.file("legacy-limit.moiren");
    let spec = session(InputSelection::Physical {
        endpoint_id: "{input-device}".into(),
    });
    let document = ProjectDocument::new("Legacy limit", &spec);
    // Hand-write the retired run-limit field the way pre-always-on
    // documents stored it; loading must tolerate and drop it.
    let mut json = serde_json::to_value(&document).unwrap();
    json["session"]
        .as_object_mut()
        .unwrap()
        .insert("limit".into(), serde_json::json!({"until_stopped": null}));
    std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    let restored = load_project(&path).unwrap();
    assert_eq!(restored.session_spec().unwrap(), Some(spec));
    save_project(&path, &restored).unwrap();
    let resaved = serde_json::to_value(&restored).unwrap();
    assert!(
        resaved["session"].get("limit").is_none(),
        "the retired field never serializes back"
    );
}

#[test]
fn retired_process_capture_fields_are_rejected_without_migration() {
    let directory = TestDirectory::new();
    let path = directory.file("retired-process.moiren");
    let tone = session(InputSelection::Tone {
        frequency_hz: 440.0,
    });
    let session = serde_json::to_value(ProjectDocument::new("Session", &tone)).unwrap();
    let graph = serde_json::to_value(
        ProjectDocument::from_graph("Graph", &ServiceGraph::default().snapshot()).unwrap(),
    )
    .unwrap();
    let process = serde_json::json!({"kind": "process", "pid": 12, "creation_time_100ns": 7});
    let mut session_process = session.clone();
    session_process["session"]["source"] = process.clone();
    let mut graph_process = graph.clone();
    graph_process["graph"]["nodes"][0]["source"] = process;
    let mut graph_capture = graph.clone();
    graph_capture["graph"]["nodes"][0]["application_capture"] =
        serde_json::json!({"buffer_frames": 128, "keep_original_output": true});
    let mut graph_class = graph.clone();
    graph_class["layout"]["nodes"] = serde_json::json!([{
        "node_id": graph["graph"]["nodes"][0]["id"],
        "x": 0,
        "y": 0,
        "source_class": "application"
    }]);
    for (document, token) in [
        (session_process, "process"),
        (graph_process, "process"),
        (graph_capture, "application_capture"),
        (graph_class, "application"),
    ] {
        fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
        let error = load_project(&path).unwrap_err();
        assert!(matches!(error, PersistenceError::Json { .. }));
        assert!(error.to_string().contains(token), "{error}");
    }
}

#[test]
fn every_session_source_round_trips_with_presentation_state() {
    let directory = TestDirectory::new();
    let path = directory.file("session.moiren");
    for source in [
        InputSelection::Physical {
            endpoint_id: "{input-device}".into(),
        },
        InputSelection::Tone {
            frequency_hz: 997.0,
        },
    ] {
        let spec = session(source);
        let mut document = ProjectDocument::new("监听工程", &spec);
        document.layout.workspace = WorkspaceDocument::Matrix;
        document.layout.camera_x = 150.5;
        document.layout.camera_y = -70.0;
        document.layout.zoom = 0.75;
        document.layout.nodes.push(NodeLayout {
            node_id: 0,
            x: -30.0,
            y: 55.0,
            source_class: None,
        });
        save_project(&path, &document).unwrap();
        let restored = load_project(&path).unwrap();
        assert_eq!(restored, document);
        assert_eq!(restored.session_spec().unwrap(), Some(spec));
    }
}

/// The presentation-tier source class (OBS-style split) survives a save and
/// an open unchanged, and older documents without the field still parse.
#[test]
fn layout_source_class_round_trips_and_stays_optional() {
    let directory = TestDirectory::new();
    let path = directory.file("classes.moiren");
    let mut document = ProjectDocument::new(
        "Classes",
        &session(InputSelection::Tone {
            frequency_hz: 440.0,
        }),
    );
    document.layout.nodes.push(NodeLayout {
        node_id: 0,
        x: 0.0,
        y: 0.0,
        source_class: Some(SourceClassDocument::Virtual),
    });
    save_project(&path, &document).unwrap();
    let restored = load_project(&path).unwrap();
    assert_eq!(restored, document);
    assert_eq!(
        restored.layout.nodes[0].source_class,
        Some(SourceClassDocument::Virtual)
    );
    // A pre-split document carries no field and reads as unclassified.
    let mut legacy = serde_json::to_value(&document).unwrap();
    legacy["layout"]["nodes"][0]
        .as_object_mut()
        .unwrap()
        .remove("source_class");
    std::fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    let restored = load_project(&path).unwrap();
    assert_eq!(restored.layout.nodes[0].source_class, None);
}

#[test]
fn graph_round_trip_preserves_bus_inputs_bindings_and_send_parameters() {
    let mut service = ServiceGraph::default();
    let spec = session(InputSelection::Tone {
        frequency_hz: 440.0,
    });
    service.configure_session(&spec).unwrap();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Bus,
            channels: 2,
        })
        .unwrap();
    let bus = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Bus)
        .unwrap()
        .id();
    service.edit(GraphEdit::AddBusInput(bus)).unwrap();
    service.edit(GraphEdit::AddBusInput(bus)).unwrap();
    let snapshot = service.snapshot();
    let source = snapshot
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Source)
        .unwrap();
    let input = snapshot.graph.get_node(bus).unwrap().inputs()[1].id();
    service
        .edit(GraphEdit::Connect {
            source: source.outputs()[0].id(),
            destination: input,
        })
        .unwrap();
    let snapshot = service.snapshot();
    let edge = snapshot.graph.edges().last().unwrap().id();
    service
        .edit(GraphEdit::SetSend {
            edge,
            params: SendParams {
                gain: 1.75,
                pan: -0.4,
                mute: true,
                tap: SendTap::PreFader,
            },
        })
        .unwrap();
    let gain = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Gain)
        .unwrap()
        .id();
    service
        .edit(GraphEdit::SetGain {
            node: gain,
            gain: 4.0,
        })
        .unwrap();
    let document = GraphDocument::from_snapshot(&service.snapshot()).unwrap();
    let (restored, states) = document.restore().unwrap();
    let mut loaded_service = ServiceGraph::default();
    loaded_service.replace(restored, states).unwrap();
    assert_eq!(
        GraphDocument::from_snapshot(&loaded_service.snapshot()).unwrap(),
        document
    );
}

#[test]
fn graph_load_rejects_missing_ports_cycles_and_duplicate_node_ids() {
    let snapshot = ServiceGraph::default().snapshot();
    let document = GraphDocument::from_snapshot(&snapshot).unwrap();
    let mut invalid = document.clone();
    invalid.edges[0].source_output = usize::MAX;
    assert!(
        invalid
            .restore()
            .unwrap_err()
            .to_string()
            .contains("source output index")
    );
    let mut invalid = document.clone();
    invalid.nodes[1].id = invalid.nodes[0].id;
    assert!(
        invalid
            .restore()
            .unwrap_err()
            .to_string()
            .contains("duplicate document node ID")
    );
    let mut invalid = document;
    invalid.edges.remove(0);
    invalid.edges.push(GraphEdgeDocument {
        source_node: 2,
        source_output: 0,
        destination_node: 1,
        destination_input: 0,
        gain: 1.0,
        pan: 0.0,
        mute: false,
        tap: SendTapDocument::PostFader,
    });
    assert!(invalid.restore().unwrap_err().to_string().contains("cycle"));
}

#[test]
fn invalid_save_does_not_change_previously_saved_file() {
    let directory = TestDirectory::new();
    let path = directory.file("session.moiren");
    let mut document = ProjectDocument::new(
        "Monitor",
        &session(InputSelection::Tone {
            frequency_hz: 440.0,
        }),
    );
    save_project(&path, &document).unwrap();
    let original = fs::read(&path).unwrap();
    document.session.as_mut().unwrap().pan = f64::NAN;
    assert!(
        save_project(&path, &document)
            .unwrap_err()
            .to_string()
            .contains("session")
    );
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 1);
}

#[test]
fn failed_replacement_keeps_destination_and_cleans_temporary_file() {
    let directory = TestDirectory::new();
    let path = directory.file("not-a-file.moiren");
    fs::create_dir(&path).unwrap();
    fs::write(path.join("sentinel"), b"preserved").unwrap();
    let document = ProjectDocument::new(
        "Monitor",
        &session(InputSelection::Tone {
            frequency_hz: 440.0,
        }),
    );
    assert!(matches!(
        save_project(&path, &document),
        Err(PersistenceError::Io {
            operation: "replace saved file",
            ..
        })
    ));
    assert_eq!(fs::read(path.join("sentinel")).unwrap(), b"preserved");
    assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 1);
}

#[test]
fn load_rejects_corrupt_future_invalid_and_oversized_documents() {
    let directory = TestDirectory::new();
    let path = directory.file("bad.moiren");
    fs::write(&path, "{broken").unwrap();
    assert!(matches!(
        load_project(&path),
        Err(PersistenceError::Json { .. })
    ));
    let mut document = ProjectDocument::new(
        "Monitor",
        &session(InputSelection::Tone {
            frequency_hz: 440.0,
        }),
    );
    document.version = 99;
    fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
    assert!(matches!(
        load_project(&path),
        Err(PersistenceError::UnsupportedVersion { version: 99, .. })
    ));
    document.version = PROJECT_VERSION;
    document.session.as_mut().unwrap().max_block_frames = 0;
    fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
    assert!(
        load_project(&path)
            .unwrap_err()
            .to_string()
            .contains("max_block_frames")
    );
    let file = fs::File::create(&path).unwrap();
    file.set_len(8 * 1024 * 1024 + 1).unwrap();
    assert!(matches!(
        load_project(&path),
        Err(PersistenceError::TooLarge { .. })
    ));
}

#[test]
fn remember_recent_project_front_inserts_deduplicates_and_caps() {
    let mut preferences = AppPreferences::default();
    assert!(preferences.recent_projects.is_empty());
    assert!(preferences.remember_recent_project(PathBuf::from("a.moiren")));
    assert!(preferences.remember_recent_project(PathBuf::from("b.moiren")));
    assert_eq!(
        preferences.recent_projects,
        [PathBuf::from("b.moiren"), PathBuf::from("a.moiren"),]
    );
    // Reopening pulls the file back to the front, and a repeat of the most
    // recent entry changes nothing (no idle preference writes).
    assert!(preferences.remember_recent_project(PathBuf::from("a.moiren")));
    assert_eq!(
        preferences.recent_projects,
        [PathBuf::from("a.moiren"), PathBuf::from("b.moiren"),]
    );
    assert!(!preferences.remember_recent_project(PathBuf::from("a.moiren")));
    // The list caps so the quick-switch menu stays a menu.
    for index in 0..(RECENT_PROJECT_LIMIT as u32 + 2) {
        preferences.remember_recent_project(PathBuf::from(format!("{index}.moiren")));
    }
    assert_eq!(preferences.recent_projects.len(), RECENT_PROJECT_LIMIT);
    assert_eq!(
        preferences.recent_projects[0],
        PathBuf::from(format!("{}.moiren", RECENT_PROJECT_LIMIT as u32 + 1))
    );
}

#[test]
fn preferences_persist_density_and_missing_file_uses_defaults() {
    let directory = TestDirectory::new();
    let path = directory.file("settings/preferences.json");
    assert_eq!(
        load_preferences_at(&path).unwrap(),
        AppPreferences::default()
    );
    let preferences = AppPreferences {
        density: UiDensity::Compact,
        restore_last_project: true,
        last_project_path: Some(directory.file("session.moiren")),
        ..AppPreferences::default()
    };
    save_preferences_at(&path, &preferences).unwrap();
    assert_eq!(load_preferences_at(&path).unwrap(), preferences);
    fs::write(&path, b"invalid preferences").unwrap();
    assert!(matches!(
        load_preferences_at(&path),
        Err(PersistenceError::Json { .. })
    ));
}

#[test]
fn plugin_scan_preferences_round_trip_and_default_to_standard_locations() {
    let directory = TestDirectory::new();
    let path = directory.file("preferences.json");
    let expected = crate::service::PluginScanConfig {
        use_default_folders: false,
        folders: vec![directory.file("custom")],
        files: vec![directory.file("one.clap"), directory.file("bundle.vst3")],
    };
    let mut preferences = AppPreferences::default();
    preferences.set_plugin_scan_config(&expected);
    save_preferences_at(&path, &preferences).unwrap();
    assert_eq!(
        load_preferences_at(&path).unwrap().plugin_scan_config(),
        expected
    );
    let start =
        crate::service::context_from_startup_documents(StartupDocuments::load_at(&path).unwrap())
            .unwrap();
    assert_eq!(*start.plugin_scan_config, expected);
    assert_eq!(
        start.plugin_scan.phase,
        crate::service::PluginScanPhase::Idle
    );

    for version in [1, PREFERENCES_VERSION] {
        let old = serde_json::json!({ "version": version });
        fs::write(&path, old.to_string()).unwrap();
        assert_eq!(
            load_preferences_at(&path).unwrap().plugin_scan_config(),
            Default::default()
        );
    }
}

#[test]
fn plugin_scan_preferences_reject_empty_and_nul_paths() {
    for invalid in [PathBuf::new(), PathBuf::from("path\0plugin")] {
        for field in ["plugin_folders", "plugin_files"] {
            let mut preferences = AppPreferences::default();
            if field == "plugin_folders" {
                preferences.plugin_folders.push(invalid.clone());
            } else {
                preferences.plugin_files.push(invalid.clone());
            }
            assert!(
                matches!(preferences.validate(), Err(PersistenceError::Invalid { field: rejected, .. }) if rejected == field)
            );
        }
    }
}

#[test]
fn preferences_restore_every_latency_profile_and_default_older_documents() {
    use crate::service::AudioLatencyProfile;
    let directory = TestDirectory::new();
    let path = directory.file("preferences.json");
    for profile in AudioLatencyProfile::ALL {
        let preferences = AppPreferences {
            latency_profile: profile,
            ..AppPreferences::default()
        };
        save_preferences_at(&path, &preferences).unwrap();
        assert_eq!(load_preferences_at(&path).unwrap(), preferences);
    }
    fs::write(&path, br#"{"version":1,"density":"compact","appearance":"dark","restore_last_project":false,"last_project_path":null}"#).unwrap();
    let restored = load_preferences_at(&path).unwrap();
    assert_eq!(restored.latency_profile, AudioLatencyProfile::Compatible);
    assert_eq!(restored.density, UiDensity::Compact);
    fs::write(&path, br#"{"version":1,"latency_profile":"turbo"}"#).unwrap();
    assert!(matches!(
        load_preferences_at(&path),
        Err(PersistenceError::Json { .. })
    ));
}

#[test]
fn unbound_candidate_graph_saves_without_creating_an_active_session() {
    let directory = TestDirectory::new();
    let path = directory.file("unbound.moiren");
    let snapshot = ServiceGraph::default().snapshot();
    let document = ProjectDocument::from_graph("New project", &snapshot).unwrap();
    save_project(&path, &document).unwrap();
    let document = load_project(&path).unwrap();
    assert!(document.session_spec().unwrap().is_none());
    let (graph, nodes) = document.graph.unwrap().restore().unwrap();
    let mut service = ServiceGraph::default();
    service.replace(graph, nodes).unwrap();
    assert_eq!(service.snapshot().active_revision, None);
    assert_eq!(service.snapshot().pending_revision, None);
}

#[test]
fn balance_monitor_controls_round_trip_without_changing_legacy_documents() {
    let mut service = ServiceGraph::default();
    let pan = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Pan)
        .unwrap()
        .id();
    service
        .edit(GraphEdit::SetMono {
            node: pan,
            mono: true,
        })
        .unwrap();
    service
        .edit(GraphEdit::SetSwap {
            node: pan,
            swap: true,
        })
        .unwrap();
    let document = GraphDocument::from_snapshot(&service.snapshot()).unwrap();
    let json = serde_json::to_vec(&document).unwrap();
    let decoded: GraphDocument = serde_json::from_slice(&json).unwrap();
    let (graph, nodes) = decoded.restore().unwrap();
    let mut restored_service = ServiceGraph::default();
    restored_service.replace(graph, nodes).unwrap();
    let snapshot = restored_service.snapshot();
    let restored_pan = snapshot
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Pan)
        .unwrap();
    assert!(snapshot.node(restored_pan.id()).unwrap().mono);
    assert!(snapshot.node(restored_pan.id()).unwrap().swap);

    // Version 1 files written before monitor controls omitted these fields.
    let mut legacy = serde_json::to_value(&document).unwrap();
    for node in legacy["nodes"].as_array_mut().unwrap() {
        node.as_object_mut().unwrap().remove("mono");
        node.as_object_mut().unwrap().remove("swap");
    }
    let legacy: GraphDocument = serde_json::from_value(legacy).unwrap();
    let (_, nodes) = legacy.restore().unwrap();
    assert!(nodes.iter().all(|node| !node.mono && !node.swap));
}

#[test]
fn monitor_controls_on_non_balance_nodes_are_rejected_during_project_load() {
    let mut document = GraphDocument::from_snapshot(&ServiceGraph::default().snapshot()).unwrap();
    document
        .nodes
        .iter_mut()
        .find(|node| node.kind == GraphNodeKind::Source)
        .unwrap()
        .mono = true;
    assert!(
        document
            .restore()
            .unwrap_err()
            .to_string()
            .contains("Mono and Swap only apply to Balance nodes")
    );
}

#[test]
fn startup_restores_the_autosave_over_the_last_saved_project() {
    let directory = TestDirectory::new();
    let preferences_path = directory.file("preferences.json");
    let last_project = directory.file("session.moiren.json");
    let preferences = AppPreferences {
        restore_last_project: true,
        last_project_path: Some(last_project.clone()),
        ..AppPreferences::default()
    };
    save_preferences_at(&preferences_path, &preferences).unwrap();
    let spec = session(InputSelection::Tone {
        frequency_hz: 440.0,
    });
    save_project(&last_project, &ProjectDocument::new("Saved project", &spec)).unwrap();
    let mut autosaved = ProjectDocument::new("Recovered edits", &spec);
    autosaved.layout.workspace = WorkspaceDocument::Mixer;
    save_autosave_at(directory.file("autosave.moiren.json"), &autosaved).unwrap();

    let startup = StartupDocuments::load_at(&preferences_path).unwrap();

    let project = startup.project.expect("the autosave must be restored");
    assert_eq!(project.name, "Recovered edits");
    assert_eq!(project.layout.workspace, WorkspaceDocument::Mixer);
}

#[test]
fn startup_falls_back_to_the_last_project_without_a_usable_autosave() {
    let directory = TestDirectory::new();
    let preferences_path = directory.file("preferences.json");
    let last_project = directory.file("session.moiren.json");
    let preferences = AppPreferences {
        restore_last_project: true,
        last_project_path: Some(last_project.clone()),
        ..AppPreferences::default()
    };
    save_preferences_at(&preferences_path, &preferences).unwrap();
    let spec = session(InputSelection::Tone {
        frequency_hz: 440.0,
    });
    save_project(&last_project, &ProjectDocument::new("Saved project", &spec)).unwrap();

    let without_autosave = StartupDocuments::load_at(&preferences_path).unwrap();
    assert_eq!(
        without_autosave.project.unwrap().name,
        "Saved project",
        "no autosave on disk means the last project restores"
    );

    // A damaged recovery file must not block startup or shadow the fallback.
    fs::write(directory.file("autosave.moiren.json"), "{ not json").unwrap();
    let with_damaged_autosave = StartupDocuments::load_at(&preferences_path).unwrap();
    assert_eq!(with_damaged_autosave.project.unwrap().name, "Saved project");
}

#[test]
fn a_missing_autosave_leaves_startup_fresh_when_restore_is_disabled() {
    let directory = TestDirectory::new();
    let preferences_path = directory.file("preferences.json");
    save_preferences_at(&preferences_path, &AppPreferences::default()).unwrap();
    let startup = StartupDocuments::load_at(&preferences_path).unwrap();
    assert!(startup.project.is_none());
    assert!(load_autosave_at(directory.file("autosave.moiren.json")).is_none());
}

#[test]
fn desktop_starts_without_writing_unreadable_preferences() {
    let directory = TestDirectory::new();
    let path = directory.file("preferences.json");
    fs::write(&path, "{ not json").unwrap();
    let (context, launch) = crate::service::load_desktop_preferences(Ok(path.clone()));
    assert!(context.loaded_project.is_none());
    assert!(launch.recovery.unwrap().contains("preferences.json"));
    assert!(launch.preferences_path.is_none());
    assert!(launch.autosave_path.is_none());
    assert_eq!(fs::read_to_string(path).unwrap(), "{ not json");
}

#[test]
fn desktop_reports_a_missing_last_project_and_keeps_the_preferences() {
    let directory = TestDirectory::new();
    let path = directory.file("preferences.json");
    let last = directory.file("offline.moiren.json");
    let preferences = AppPreferences {
        restore_last_project: true,
        last_project_path: Some(last.clone()),
        ..AppPreferences::default()
    };
    save_preferences_at(&path, &preferences).unwrap();

    let (context, launch) = crate::service::load_desktop_preferences(Ok(path.clone()));
    assert!(context.loaded_project.is_none());
    assert!(launch.recovery.unwrap().contains("offline.moiren.json"));
    assert!(launch.preferences.last_project_path.is_none());
    assert_eq!(launch.preferences_path.as_deref(), Some(path.as_path()));
    assert_eq!(
        load_preferences_at(&path).unwrap().last_project_path,
        Some(last)
    );

    // A usable recovery document still takes precedence over the missing file.
    let spec = session(InputSelection::Tone {
        frequency_hz: 440.0,
    });
    let recovered = ProjectDocument::new("Recovered edits", &spec);
    save_autosave_at(directory.file("autosave.moiren.json"), &recovered).unwrap();
    let (context, launch) = crate::service::load_desktop_preferences(Ok(path));
    assert_eq!(context.loaded_project.unwrap().name, "Recovered edits");
    assert!(launch.recovery.is_none());
}

#[test]
fn desktop_falls_back_to_the_saved_project_and_protects_a_damaged_autosave() {
    let directory = TestDirectory::new();
    let path = directory.file("preferences.json");
    let last = directory.file("saved.moiren.json");
    let autosave = directory.file("autosave.moiren.json");
    let preferences = AppPreferences {
        restore_last_project: true,
        last_project_path: Some(last.clone()),
        ..AppPreferences::default()
    };
    save_preferences_at(&path, &preferences).unwrap();
    let spec = session(InputSelection::Tone {
        frequency_hz: 440.0,
    });
    save_project(&last, &ProjectDocument::new("Saved project", &spec)).unwrap();
    fs::write(&autosave, "{ not json").unwrap();

    let (context, launch) = crate::service::load_desktop_preferences(Ok(path));
    assert_eq!(context.loaded_project.unwrap().name, "Saved project");
    assert!(launch.recovery.unwrap().contains("autosave.moiren.json"));
    assert!(launch.autosave_path.is_none());
    assert_eq!(fs::read_to_string(autosave).unwrap(), "{ not json");
}

#[test]
fn plugin_assignments_round_trip_through_graph_documents() {
    let mut service = crate::service::ServiceGraph::default();
    service
        .edit(crate::service::GraphEdit::AddNode {
            kind: NodeKind::Plugin,
            channels: 2,
        })
        .unwrap();
    let plugin_node = service
        .snapshot()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Plugin)
        .unwrap()
        .id();
    let assignment = crate::service::PluginAssignment {
        id: "CLAP|org.example.gain|C:/plugins/gain.clap".into(),
        preset: Some(vec![1, 2, 3, 4]),
        preset_program: None,
    };
    service
        .edit(crate::service::GraphEdit::BindPlugin {
            node: plugin_node,
            assignment: Some(assignment.clone()),
            adapt_channels: None,
        })
        .unwrap();
    // Snapshot -> document -> JSON -> document -> graph keeps the
    // assignment byte-for-byte, and an unassigned plugin node round-trips
    // without inventing one.
    let document = GraphDocument::from_snapshot(&service.snapshot()).unwrap();
    let json = serde_json::to_value(&document).unwrap();
    let restored: GraphDocument = serde_json::from_value(json).unwrap();
    let (graph, nodes) = restored.restore().unwrap();
    // Restore mints fresh node ids; the single Plugin node carries the
    // assignment byte-for-byte.
    let restored_id = graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Plugin)
        .unwrap()
        .id();
    assert_eq!(
        nodes
            .iter()
            .find(|state| state.id == restored_id)
            .unwrap()
            .plugin,
        Some(assignment)
    );
    // Older documents without the field load as unassigned.
    let mut legacy = serde_json::to_value(&document).unwrap();
    for node in legacy["nodes"].as_array_mut().unwrap() {
        node.as_object_mut().unwrap().remove("plugin");
    }
    let legacy: GraphDocument = serde_json::from_value(legacy).unwrap();
    let (graph, nodes) = legacy.restore().unwrap();
    let legacy_id = graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Plugin)
        .unwrap()
        .id();
    assert!(
        nodes
            .iter()
            .find(|state| state.id == legacy_id)
            .unwrap()
            .plugin
            .is_none()
    );
}

#[test]
fn eq_requires_the_multiband_document_shape() {
    assert!(
        serde_json::from_str::<BuiltinState>(
            r#"{"kind":"eq","frequency_hz":2300.5,"gain_db":-7.25,"q":1.5}"#
        )
        .is_err()
    );
}

/// A two-node document: a stereo Source feeding a Plugin node whose two
/// sidechain inputs (nominal widths 2 and 1) carry one route each. The
/// assignment names a plugin no library contains, so every load below also
/// pins the library-blind restore: ports and routes come back exactly as
/// documented, without anything to resolve the assignment against.
fn sidechain_document() -> serde_json::Value {
    serde_json::json!({
        "version": 2,
        "name": "Sidechain",
        "graph": {
            "nodes": [
                {
                    "id": 0,
                    "kind": "source",
                    "channels": 2,
                    "input_count": 0,
                    "label": "In",
                    "gain": 1.0,
                    "pan": 0.0,
                    "source": null,
                    "output_endpoint_id": null
                },
                {
                    "id": 1,
                    "kind": "plugin",
                    "channels": 2,
                    "input_count": 3,
                    "sidechain_inputs": [2, 1],
                    "label": "FX",
                    "gain": 1.0,
                    "pan": 0.0,
                    "source": null,
                    "output_endpoint_id": null,
                    "plugin": {"id": "CLAP|org.example.gain|/plugins/gain.clap"}
                }
            ],
            "edges": [
                {
                    "source_node": 0,
                    "source_output": 0,
                    "destination_node": 1,
                    "destination_input": 1,
                    "gain": 1.0,
                    "pan": 0.0,
                    "mute": false,
                    "tap": "pre_fader"
                },
                {
                    "source_node": 0,
                    "source_output": 0,
                    "destination_node": 1,
                    "destination_input": 2,
                    "gain": 0.5,
                    "pan": 0.0,
                    "mute": false,
                    "tap": "post_fader"
                }
            ]
        }
    })
}

/// The plugin node's input-port layout (kind and width, in order) and the
/// input-port slot each route lands on, in document edge order.
fn sidechain_route_slots(
    graph: &moiren_core::graph::LogicalGraph,
) -> (Vec<(moiren_core::graph::PortKind, usize)>, Vec<usize>) {
    let plugin = graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Plugin)
        .unwrap();
    let inputs: Vec<_> = plugin
        .inputs()
        .iter()
        .map(|port| (port.kind(), port.channels()))
        .collect();
    let routes: Vec<_> = graph
        .edges()
        .iter()
        .map(|edge| {
            plugin
                .inputs()
                .iter()
                .position(|port| port.id() == edge.dst_port())
                .unwrap()
        })
        .collect();
    (inputs, routes)
}

#[test]
fn plugin_sidechain_ports_restore_and_round_trip_through_snapshots() {
    let document: ProjectDocument = serde_json::from_value(sidechain_document()).unwrap();
    document.validate().unwrap();
    let (graph, nodes) = document.graph.as_ref().unwrap().restore().unwrap();
    // The main input first, then the sidechain inputs in documented order.
    let slots = sidechain_route_slots(&graph);
    assert_eq!(
        slots,
        (
            vec![
                (moiren_core::graph::PortKind::Main, 2),
                (moiren_core::graph::PortKind::Sidechain, 2),
                (moiren_core::graph::PortKind::Sidechain, 1),
            ],
            vec![1, 2],
        ),
        "the main input precedes both sidechain inputs, and both routes land on them"
    );
    // Snapshot -> document keeps the sidechain widths, the count and the
    // route slots, and the resaved document equals the original item for
    // item.
    let mut service = ServiceGraph::default();
    service.replace(graph, nodes).unwrap();
    let resaved = ProjectDocument::from_graph("Sidechain", &service.snapshot()).unwrap();
    assert_eq!(&resaved.graph, &document.graph);
    let plugin = resaved
        .graph
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|node| node.kind == GraphNodeKind::Plugin)
        .unwrap();
    assert_eq!(plugin.sidechain_inputs, vec![2, 1]);
    assert_eq!(plugin.input_count, 3);
    assert_eq!(
        resaved
            .graph
            .as_ref()
            .unwrap()
            .edges
            .iter()
            .map(|edge| edge.destination_input)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    // Restoring the resaved document reproduces the same port layout and
    // route slots.
    let (graph2, _) = resaved.graph.as_ref().unwrap().restore().unwrap();
    assert_eq!(sidechain_route_slots(&graph2), slots);
}

/// Documents written before sidechain ports existed carry no
/// `sidechain_inputs` key, declare only the main input, and have no routes
/// onto sidechain ports. Absence of the field must keep restoring them.
#[test]
fn older_documents_without_sidechain_inputs_restore_the_main_input_only() {
    let mut json = sidechain_document();
    let plugin = json["graph"]["nodes"][1].as_object_mut().unwrap();
    plugin.remove("sidechain_inputs");
    plugin.insert("input_count".into(), 1.into());
    json["graph"]["edges"] = serde_json::Value::Array(Vec::new());
    let document: ProjectDocument = serde_json::from_value(json).unwrap();
    document.validate().unwrap();
    let (graph, _) = document.graph.as_ref().unwrap().restore().unwrap();
    let plugin = graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Plugin)
        .unwrap();
    assert_eq!(plugin.inputs().len(), 1, "the main input only");
    assert_eq!(
        plugin.inputs()[0].kind(),
        moiren_core::graph::PortKind::Main
    );
    assert!(graph.edges().is_empty());
}

#[test]
fn malformed_sidechain_inputs_are_rejected_with_precise_field_paths() {
    // Only a plugin node may declare sidechain inputs.
    let mut json = sidechain_document();
    json["graph"]["nodes"][0]["sidechain_inputs"] = serde_json::json!([1]);
    let document: ProjectDocument = serde_json::from_value(json).unwrap();
    assert!(matches!(
        document.validate(),
        Err(PersistenceError::Invalid { field, .. }) if field == "graph.nodes[0].sidechain_inputs"
    ));
    // The input count must stay one main input plus the sidechains.
    let mut json = sidechain_document();
    json["graph"]["nodes"][1]["input_count"] = 4.into();
    let document: ProjectDocument = serde_json::from_value(json).unwrap();
    assert!(matches!(
        document.validate(),
        Err(PersistenceError::Invalid { field, .. }) if field == "graph.nodes[1]"
    ));
    // Every sidechain width must be within 1..=256.
    for (slot, width) in [(0usize, 0u32), (1, 257)] {
        let mut json = sidechain_document();
        json["graph"]["nodes"][1]["sidechain_inputs"][slot] = width.into();
        let document: ProjectDocument = serde_json::from_value(json).unwrap();
        assert!(
            matches!(
                document.validate(),
                Err(PersistenceError::Invalid { field, .. }) if field == format!("graph.nodes[1].sidechain_inputs[{slot}]")
            ),
            "sidechain width {width} at slot {slot} must be rejected with its own path"
        );
    }
}

/// Loading never consults a plugin library — there is none on the restore
/// path at all — so a document whose assignment resolves nowhere still
/// comes back with its sidechain ports, its routes and its assignment.
#[test]
fn loading_restores_sidechain_ports_without_consulting_a_plugin_library() {
    let document: ProjectDocument = serde_json::from_value(sidechain_document()).unwrap();
    document.validate().unwrap();
    let (graph, nodes) = document.graph.as_ref().unwrap().restore().unwrap();
    assert_eq!(
        sidechain_route_slots(&graph),
        (
            vec![
                (moiren_core::graph::PortKind::Main, 2),
                (moiren_core::graph::PortKind::Sidechain, 2),
                (moiren_core::graph::PortKind::Sidechain, 1),
            ],
            vec![1, 2],
        )
    );
    let mut service = ServiceGraph::default();
    service.replace(graph, nodes).unwrap();
    let snapshot = service.snapshot();
    let plugin = snapshot
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Plugin)
        .unwrap()
        .id();
    assert_eq!(
        snapshot.node(plugin).unwrap().plugin,
        Some(crate::service::PluginAssignment {
            id: "CLAP|org.example.gain|/plugins/gain.clap".into(),
            preset: None,
            preset_program: None,
        }),
        "the unresolvable assignment is kept verbatim"
    );
}

#[test]
fn sidechain_ports_survive_the_autosave_path() {
    let directory = TestDirectory::new();
    let path = directory.file("autosave.moiren.json");
    let document: ProjectDocument = serde_json::from_value(sidechain_document()).unwrap();
    save_autosave_at(&path, &document).unwrap();
    // A rejected autosave used to be dropped wholesale; the sidechain
    // document must survive it intact instead.
    let restored = load_autosave_at(&path).expect("the autosave restores");
    assert_eq!(restored, document);
    let (graph, _) = restored.graph.as_ref().unwrap().restore().unwrap();
    assert_eq!(
        sidechain_route_slots(&graph),
        (
            vec![
                (moiren_core::graph::PortKind::Main, 2),
                (moiren_core::graph::PortKind::Sidechain, 2),
                (moiren_core::graph::PortKind::Sidechain, 1),
            ],
            vec![1, 2],
        )
    );
}

#[test]
fn input_count_compat_accepts_the_legacy_dynamics_counts_and_keeps_the_exact_match() {
    use super::graph::input_count_matches;
    // The dynamics kinds accept both the pre-sidechain single-input
    // documents and their own exact count; nothing else passes.
    for kind in [
        GraphNodeKind::Compressor,
        GraphNodeKind::Gate,
        GraphNodeKind::Limiter,
    ] {
        assert!(input_count_matches(kind, 1, 1));
        assert!(input_count_matches(kind, 1, 2));
        assert!(input_count_matches(kind, 2, 2));
        assert!(!input_count_matches(kind, 0, 2));
        assert!(!input_count_matches(kind, 3, 2));
    }
    // Bus never reaches this rule in `to_graph` (its ports come from
    // `add_input_port`), so its row pins the pure function only.
    for kind in [
        GraphNodeKind::Gain,
        GraphNodeKind::Eq,
        GraphNodeKind::Plugin,
        GraphNodeKind::Bus,
    ] {
        assert!(input_count_matches(kind, 2, 2));
        assert!(!input_count_matches(kind, 1, 2));
    }
}

/// The byte-exact pre-sidechain document still loads: the three dynamics
/// nodes come back and every documented route lands on the main input.
#[test]
fn legacy_dynamics_documents_load_and_route_through_the_main_input() {
    let directory = TestDirectory::new();
    let path = directory.file("legacy-dynamics.moiren");
    fs::write(&path, LEGACY_DYNAMICS_SINGLE_INPUT).unwrap();
    let document = load_project(&path).expect("the legacy document must still load");
    document.validate().unwrap();
    let restored = document.graph.as_ref().unwrap().to_graph().unwrap();
    for kind in [NodeKind::Compressor, NodeKind::Gate, NodeKind::Limiter] {
        assert!(
            restored
                .graph
                .nodes()
                .iter()
                .any(|node| node.kind() == kind)
        );
    }
    // Every route the legacy document recorded targets input 0 — the main
    // input, where all of them were when it was written.
    for edge in restored.graph.edges() {
        let destination = restored.graph.get_node(edge.dst()).unwrap();
        let slot = destination
            .inputs()
            .iter()
            .position(|port| port.id() == edge.dst_port())
            .unwrap();
        assert_eq!(slot, 0, "documented routes land on the main input");
    }
}

/// The legacy document must survive the autosave path too, which drops a
/// rejected document wholesale — losing it would lose the whole session.
#[test]
fn legacy_dynamics_documents_survive_the_autosave_path() {
    let directory = TestDirectory::new();
    let project_path = directory.file("legacy-dynamics.moiren");
    let autosave_path = directory.file("autosave.moiren.json");
    fs::write(&project_path, LEGACY_DYNAMICS_SINGLE_INPUT).unwrap();
    fs::write(&autosave_path, LEGACY_DYNAMICS_SINGLE_INPUT).unwrap();
    let restored = load_autosave_at(&autosave_path).expect("the legacy autosave restores");
    assert_eq!(restored, load_project(&project_path).unwrap());
}

/// The relaxation covers only the three dynamics kinds: any other declared
/// count and any other kind is still rejected with the unchanged field path.
#[test]
fn legacy_dynamics_input_counts_still_reject_with_the_unchanged_field_paths() {
    let directory = TestDirectory::new();
    let path = directory.file("legacy-dynamics.moiren");
    let mut json: serde_json::Value = serde_json::from_str(LEGACY_DYNAMICS_SINGLE_INPUT).unwrap();
    for count in [0, 3] {
        json["graph"]["nodes"][4]["input_count"] = count.into();
        fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
        let error = load_project(&path).unwrap_err();
        assert!(
            matches!(
                &error,
                PersistenceError::Invalid { field, reason }
                    if field == "graph.nodes[4]"
                        && reason == "input count does not match the node kind"
            ),
            "a compressor count of {count} must stay rejected: {error}"
        );
    }
    // Other kinds keep the exact match even at a dynamics-style count.
    json["graph"]["nodes"][4]["input_count"] = 1.into();
    json["graph"]["nodes"][1]["input_count"] = 2.into();
    fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    let error = load_project(&path).unwrap_err();
    assert!(
        matches!(
            &error,
            PersistenceError::Invalid { field, reason }
                if field == "graph.nodes[1]"
                    && reason == "input count does not match the node kind"
        ),
        "a gain count of 2 must stay rejected: {error}"
    );
}

/// The legacy fixture with one extra route documented onto the Gate's
/// sidechain input (slot 1) — the shape only writable after the flip.
fn legacy_document_with_sidechain_route() -> serde_json::Value {
    let mut json: serde_json::Value = serde_json::from_str(LEGACY_DYNAMICS_SINGLE_INPUT).unwrap();
    json["graph"]["edges"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "source_node": 1,
            "source_output": 0,
            "destination_node": 5,
            "destination_input": 1,
            "gain": 1.0,
            "pan": 0.0,
            "mute": false,
            "tap": "post_fader"
        }));
    json
}

/// The 29a compat rule now shows its purpose: the legacy document's declared
/// single input still restores, but the nodes come back with their new
/// declared shape — main input first, sidechain input second, and no route
/// on the sidechain port.
#[test]
fn legacy_dynamics_restore_with_their_new_sidechain_input_layout() {
    let directory = TestDirectory::new();
    let path = directory.file("legacy-dynamics.moiren");
    fs::write(&path, LEGACY_DYNAMICS_SINGLE_INPUT).unwrap();
    let document = load_project(&path).expect("the legacy document must still load");
    document.validate().unwrap();
    let restored = document.graph.as_ref().unwrap().to_graph().unwrap();
    for kind in [NodeKind::Compressor, NodeKind::Gate, NodeKind::Limiter] {
        let node = restored
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == kind)
            .unwrap();
        let inputs = node.inputs();
        assert_eq!(inputs.len(), 2, "{kind:?}");
        assert_eq!(inputs[0].kind(), PortKind::Main);
        assert_eq!(inputs[0].constraint(), ChannelConstraint::Exact(2));
        assert_eq!(inputs[1].kind(), PortKind::Sidechain);
        assert_eq!(
            inputs[1].constraint(),
            ChannelConstraint::Any { nominal: 2 }
        );
    }
    let mut dynamics_edges = 0usize;
    for edge in restored.graph.edges() {
        let destination = restored.graph.get_node(edge.dst()).unwrap();
        let slot = destination
            .inputs()
            .iter()
            .position(|port| port.id() == edge.dst_port())
            .unwrap();
        if matches!(
            destination.kind(),
            NodeKind::Compressor | NodeKind::Gate | NodeKind::Limiter
        ) {
            dynamics_edges += 1;
        }
        assert_eq!(slot, 0, "no route lands on the sidechain input");
    }
    assert_eq!(
        dynamics_edges, 3,
        "the fixture routes once onto each dynamics node"
    );
}

/// The flipped shape round-trips: a resave records `input_count: 2` for the
/// dynamics nodes (and no `sidechain_inputs`, R-bb), and reloading the
/// resaved document reproduces the first restored graph.
#[test]
fn flipped_dynamics_round_trip_through_the_project_document() {
    let directory = TestDirectory::new();
    let path = directory.file("legacy-dynamics.moiren");
    fs::write(&path, LEGACY_DYNAMICS_SINGLE_INPUT).unwrap();
    let document = load_project(&path).unwrap();
    let (graph, nodes) = document.graph.as_ref().unwrap().restore().unwrap();
    let mut service = ServiceGraph::default();
    service.replace(graph, nodes).unwrap();
    let resaved = ProjectDocument::from_graph("Legacy dynamics", &service.snapshot()).unwrap();
    for kind in [
        GraphNodeKind::Compressor,
        GraphNodeKind::Gate,
        GraphNodeKind::Limiter,
    ] {
        let node = resaved
            .graph
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|node| node.kind == kind)
            .unwrap();
        assert_eq!(node.input_count, 2, "{kind:?}");
        assert!(node.sidechain_inputs.is_empty(), "{kind:?}");
    }
    let path = directory.file("resaved.moiren");
    save_project(&path, &resaved).unwrap();
    let reloaded = load_project(&path).unwrap();
    let restored_again = reloaded.graph.as_ref().unwrap().to_graph().unwrap();
    let first = document.graph.as_ref().unwrap().to_graph().unwrap();
    assert_eq!(
        restored_again.graph, first.graph,
        "the same content must restore to the same graph"
    );
}

/// A route documented onto the sidechain input restores onto the sidechain
/// port itself — the extra input never shifts or steals the main input.
#[test]
fn legacy_document_sidechain_route_lands_on_the_sidechain_port() {
    let directory = TestDirectory::new();
    let path = directory.file("legacy-dynamics.moiren");
    let json = legacy_document_with_sidechain_route();
    fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    let document = load_project(&path).unwrap();
    let restored = document.graph.as_ref().unwrap().to_graph().unwrap();
    let gate = restored.node_ids[&5];
    let sidechain = restored.graph.get_node(gate).unwrap().inputs()[1].id();
    let edge = restored.graph.edges().last().unwrap();
    assert_eq!(edge.dst(), gate);
    assert_eq!(
        edge.dst_port(),
        sidechain,
        "the route lands on the sidechain port, not the main input"
    );
}

/// The sidechain route also survives the autosave path, whose loader drops
/// a rejected document wholesale — losing it would lose the session.
#[test]
fn sidechain_route_document_survives_the_autosave_path() {
    let directory = TestDirectory::new();
    let autosave = directory.file("autosave.moiren.json");
    fs::write(
        &autosave,
        serde_json::to_vec(&legacy_document_with_sidechain_route()).unwrap(),
    )
    .unwrap();
    let restored = load_autosave_at(&autosave).expect("the autosave restores");
    let graph = restored.graph.as_ref().unwrap().to_graph().unwrap();
    let gate = graph.node_ids[&5];
    let sidechain = graph.graph.get_node(gate).unwrap().inputs()[1].id();
    let edge = graph.graph.edges().last().unwrap();
    assert_eq!(
        edge.dst_port(),
        sidechain,
        "the autosaved route lands on the sidechain port"
    );
}

/// R-bb regression: builtin dynamics sidechain ports are never documented.
/// `from_snapshot` records no `sidechain_inputs` for them — without that
/// filter a flipped document would save but fail to reload (`to_graph`
/// rejects a non-plugin node declaring sidechain inputs). The document it
/// produces restores to the very graph it came from.
#[test]
fn builtin_dynamics_sidechain_ports_are_not_documented() {
    let directory = TestDirectory::new();
    let path = directory.file("legacy-dynamics.moiren");
    fs::write(&path, LEGACY_DYNAMICS_SINGLE_INPUT).unwrap();
    let document = load_project(&path).unwrap();
    let (graph, nodes) = document.graph.as_ref().unwrap().restore().unwrap();
    let mut service = ServiceGraph::default();
    service.replace(graph.clone(), nodes).unwrap();
    let resaved = GraphDocument::from_snapshot(&service.snapshot()).unwrap();
    for kind in [
        GraphNodeKind::Compressor,
        GraphNodeKind::Gate,
        GraphNodeKind::Limiter,
    ] {
        let node = resaved.nodes.iter().find(|node| node.kind == kind).unwrap();
        assert!(node.sidechain_inputs.is_empty(), "{kind:?}");
        assert_eq!(node.input_count, 2, "{kind:?}");
    }
    let json = serde_json::to_value(&resaved).unwrap();
    for node in json["nodes"].as_array().unwrap() {
        assert!(
            node.get("sidechain_inputs").is_none(),
            "builtin dynamics nodes never serialize sidechain_inputs"
        );
    }
    let restored_again = resaved.to_graph().unwrap();
    assert_eq!(
        restored_again.graph, graph,
        "the documented shape restores to the graph it came from"
    );
}

/// Playlists, play mode, and the selected track survive a save and an open
/// unchanged; documents written before the `media` field existed still load
/// and gain an empty seeded state for the Media Playlist node.
#[test]
fn media_playlist_documents_round_trip_and_default_missing_state_to_empty() {
    use crate::service::{MediaState, PlayMode, Track};

    let mut service = ServiceGraph::default();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::MediaPlaylist,
            channels: 2,
        })
        .unwrap();
    let track = |name: &str| Track {
        path: PathBuf::from(format!("C:/music/{name}.flac")),
        title: name.into(),
        duration_secs: None,
    };
    let mut media = MediaState::empty();
    media.playlists[0].name = "Music".into();
    media.playlists[0].tracks = vec![track("one"), track("two")];
    media.mode = PlayMode::ListLoop;
    media.current = Some(1);

    let mut project = ProjectDocument::from_graph("Media", &service.snapshot()).unwrap();
    project
        .graph
        .as_mut()
        .unwrap()
        .nodes
        .iter_mut()
        .find(|node| node.kind == GraphNodeKind::MediaPlaylist)
        .unwrap()
        .media = Some(media.clone());

    let directory = TestDirectory::new();
    let path = directory.file("media.moiren");
    save_project(&path, &project).unwrap();
    let loaded = load_project(&path).unwrap();
    assert_eq!(loaded, project);

    let (graph, nodes) = loaded.graph.unwrap().restore().unwrap();
    let media_id = graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::MediaPlaylist)
        .unwrap()
        .id();
    assert_eq!(
        nodes
            .iter()
            .find(|state| state.id == media_id)
            .unwrap()
            .media,
        Some(media)
    );

    // Older documents carry no media field at all; the Media Playlist node
    // still loads with an empty playlist state.
    let legacy = ProjectDocument::from_graph("Media", &service.snapshot()).unwrap();
    let mut legacy = serde_json::to_value(legacy).unwrap();
    for node in legacy["graph"]["nodes"].as_array_mut().unwrap() {
        node.as_object_mut().unwrap().remove("media");
    }
    fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    let loaded = load_project(&path).unwrap();
    let (graph, nodes) = loaded.graph.unwrap().restore().unwrap();
    let media_id = graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::MediaPlaylist)
        .unwrap()
        .id();
    assert_eq!(
        nodes
            .iter()
            .find(|state| state.id == media_id)
            .unwrap()
            .media,
        Some(MediaState::empty())
    );
}

#[test]
fn a_non_media_node_with_a_playlist_field_is_rejected_on_load() {
    use crate::service::MediaState;

    let mut service = ServiceGraph::default();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Recorder,
            channels: 2,
        })
        .unwrap();
    let mut document = GraphDocument::from_snapshot(&service.snapshot()).unwrap();
    document
        .nodes
        .iter_mut()
        .find(|node| node.kind == GraphNodeKind::Recorder)
        .unwrap()
        .media = Some(MediaState::empty());
    assert!(
        document
            .restore()
            .unwrap_err()
            .to_string()
            .contains("Only Media Playlist nodes can carry a playlist")
    );
}

#[test]
fn media_playlist_builtin_settings_round_trip_through_json() {
    use moiren_engine::media::MediaSettings;

    let state = BuiltinState::MediaPlaylist(MediaSettings {
        buffer_frames: 96_000,
    });
    let json = serde_json::to_value(&state).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"kind": "media_playlist", "buffer_frames": 96_000})
    );
    assert_eq!(serde_json::from_value::<BuiltinState>(json).unwrap(), state);
}
