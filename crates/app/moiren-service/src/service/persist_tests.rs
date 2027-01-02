//! Service-runtime persistence tests: project documents driven through
//! the live `ServiceGraph`/`ServiceContext` machinery. These stay with
//! the application service (which still owns the runtime in S2) and move
//! into the `moiren-service` crate with it in S4. The pure-document
//! halves of these cases live beside the document format in
//! `moiren-project`.

use moiren_core::graph::{NodeKind, SendParams, SendTap};
use moiren_engine::{
    host::NodeConfig,
    meter::MeterSettings,
    node::VirtualEndpointId,
    processor::{
        ChannelMapperSettings, DelaySettings, EqBand, EqSettings, GateSettings, LimiterSettings,
    },
    recorder::RecorderSettings,
    spectrum::SpectrumSettings,
};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use crate::service::*;
use moiren_project::*;

/// Byte-exact legacy project fixture, shared with moiren-project's
/// document-side tests.
const LEGACY_DYNAMICS_SINGLE_INPUT: &str =
    include_str!("../../../moiren-project/tests/fixtures/legacy-dynamics-single-input.json");

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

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

fn sidechain_document() -> serde_json::Value {
    serde_json::json!({
        "version": PROJECT_VERSION,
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
    let snapshot = service.snapshot();
    let project = ProjectDocument::from_parts(
        "Mixed audio",
        &snapshot.exports,
        &snapshot.graph,
        &snapshot.nodes,
    )
    .unwrap();
    save_project(&file, &project).unwrap();
    let restored = load_project(&file).unwrap();
    assert_eq!(restored, project);
    let (graph, nodes, exports) = restored.restore_graph().unwrap();
    let prepared = GraphPreparation {
        graph,
        nodes,
        exports,
        revision: 0,
        plugin_revisions: Default::default(),
        plugins: empty_library(),
    }
    .configured_engine_project(
        256,
        &AudioSettings::default(),
        AudioLatencyProfile::default(),
    )
    .map_err(|failure| failure.cause)
    .unwrap();
    assert!(prepared.nodes.values().any(|node| matches!(node, NodeConfig::Input(input) if input.device.backend == AudioBackend::Asio)));
    assert!(prepared.nodes.values().any(|node| matches!(node, NodeConfig::Output(output) if output.device.backend == AudioBackend::Wasapi)));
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
    let snapshot = ServiceGraph::default().snapshot();
    let mut document = ProjectDocument::from_parts(
        "96k project",
        &snapshot.exports,
        &snapshot.graph,
        &snapshot.nodes,
    )
    .unwrap();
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
            NodeKind::Ducker,
            BuiltinState::Ducker(moiren_engine::processor::DuckerSettings {
                threshold_db: -35.0,
                attack_ms: 3.0,
                release_ms: 250.0,
                hold_ms: 30.0,
                depth_db: 18.0,
                hysteresis_db: 5.0,
                bypass: true,
                sidechain: moiren_engine::processor::SidechainSettings {
                    source: moiren_engine::processor::SidechainSource::External,
                    audition: true,
                    hpf_enabled: true,
                    hpf_freq_hz: 125.0,
                    lpf_enabled: true,
                    lpf_freq_hz: 8000.0,
                    stereo_link: 0.75,
                },
            }),
        ),
        (
            NodeKind::Expander,
            BuiltinState::Expander(moiren_engine::processor::ExpanderSettings {
                threshold_db: -35.0,
                attack_ms: 3.0,
                release_ms: 250.0,
                hold_ms: 30.0,
                range_db: -18.0,
                ratio: 3.5,
                knee_db: 5.0,
                sidechain: moiren_engine::processor::SidechainSettings {
                    source: moiren_engine::processor::SidechainSource::External,
                    audition: true,
                    hpf_enabled: true,
                    hpf_freq_hz: 125.0,
                    lpf_enabled: true,
                    lpf_freq_hz: 8000.0,
                    stereo_link: 0.75,
                },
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
fn builtin_settings_persist_and_reach_the_engine_without_loss() {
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
    let snapshot = service.snapshot();
    let document = ProjectDocument::from_parts(
        "Builtins",
        &snapshot.exports,
        &snapshot.graph,
        &snapshot.nodes,
    )
    .unwrap();
    save_project(&path, &document).unwrap();
    let decoded = load_project(&path).unwrap();
    assert_eq!(decoded, document);
    let (graph, nodes) = decoded.graph.unwrap().restore().unwrap();
    let mut restored = ServiceGraph::default();
    restored.replace(graph, nodes).unwrap();

    let snapshot = restored.snapshot();
    let project = restored
        .preparation()
        .configured_engine_project(
            256,
            &AudioSettings::default(),
            AudioLatencyProfile::default(),
        )
        .map_err(|failure| failure.cause)
        .unwrap();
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
        // Dynamics nodes prepare from the static default (design 27,
        // S3b-2); the real settings reach the engine losslessly as initial
        // parameters, asserted against the fixture values below.
        let expected_config = match expected_state {
            BuiltinState::Eq(settings) => NodeConfig::Eq(settings),
            BuiltinState::Gate(_) => NodeConfig::Gate(GateSettings::default()),
            BuiltinState::Ducker(_) => NodeConfig::Ducker(Default::default()),
            BuiltinState::Expander(_) => NodeConfig::Expander(Default::default()),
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

    use moiren_engine::processor::Ducker;
    let mut expected_ducker = vec![
        (Ducker::THRESHOLD, ParamValue::Float(-35.0)),
        (Ducker::ATTACK, ParamValue::Float(3.0)),
        (Ducker::RELEASE, ParamValue::Float(250.0)),
        (Ducker::HOLD, ParamValue::Float(30.0)),
        (Ducker::DEPTH, ParamValue::Float(18.0)),
        (Ducker::HYSTERESIS, ParamValue::Float(5.0)),
        (Ducker::BYPASS, ParamValue::Bool(true)),
        (Ducker::SC_SOURCE, ParamValue::Int(2)),
        (Ducker::SC_AUDITION, ParamValue::Bool(true)),
        (Ducker::SC_HPF_ENABLED, ParamValue::Bool(true)),
        (Ducker::SC_HPF_FREQ, ParamValue::Float(125.0)),
        (Ducker::SC_LPF_ENABLED, ParamValue::Bool(true)),
        (Ducker::SC_LPF_FREQ, ParamValue::Float(8000.0)),
        (Ducker::SC_LINK, ParamValue::Float(0.75)),
    ];
    expected_ducker.sort_by_key(|(parameter, _)| parameter.0);
    assert_eq!(prepared(node_of(NodeKind::Ducker)), expected_ducker);
    use moiren_engine::processor::Expander;
    let mut expected_expander = vec![
        (Expander::THRESHOLD, ParamValue::Float(-35.0)),
        (Expander::ATTACK, ParamValue::Float(3.0)),
        (Expander::RELEASE, ParamValue::Float(250.0)),
        (Expander::HOLD, ParamValue::Float(30.0)),
        (Expander::RANGE, ParamValue::Float(-18.0)),
        (Expander::RATIO, ParamValue::Float(3.5)),
        (Expander::KNEE, ParamValue::Float(5.0)),
        (Expander::SC_SOURCE, ParamValue::Int(2)),
        (Expander::SC_AUDITION, ParamValue::Bool(true)),
        (Expander::SC_HPF_ENABLED, ParamValue::Bool(true)),
        (Expander::SC_HPF_FREQ, ParamValue::Float(125.0)),
        (Expander::SC_LPF_ENABLED, ParamValue::Bool(true)),
        (Expander::SC_LPF_FREQ, ParamValue::Float(8000.0)),
        (Expander::SC_LINK, ParamValue::Float(0.75)),
    ];
    expected_expander.sort_by_key(|(parameter, _)| parameter.0);
    assert_eq!(prepared(node_of(NodeKind::Expander)), expected_expander);
}

#[test]
fn legacy_graph_documents_default_builtin_state_on_restore() {
    let mut service = ServiceGraph::default();
    for (kind, _) in builtin_settings_cases() {
        service
            .edit(GraphEdit::AddNode { kind, channels: 2 })
            .unwrap();
    }
    let snapshot = service.snapshot();
    let document = GraphDocument::from_parts(&snapshot.graph, &snapshot.nodes).unwrap();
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
    let snapshot = service.snapshot();
    let mut document = GraphDocument::from_parts(&snapshot.graph, &snapshot.nodes).unwrap();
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
    let snapshot = service.snapshot();
    assert_eq!(
        GraphDocument::from_parts(&snapshot.graph, &snapshot.nodes).unwrap(),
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
    let snapshot = service.snapshot();
    let document = GraphDocument::from_parts(&snapshot.graph, &snapshot.nodes).unwrap();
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
    invalid["nodes"][2]["builtin"] = serde_json::json!({ "kind": "unknown_processor" });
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
    let snapshot = service.snapshot();
    let document = ProjectDocument::from_parts(
        "Dynamics",
        &snapshot.exports,
        &snapshot.graph,
        &snapshot.nodes,
    )
    .unwrap();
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
    let project = project_graph
        .configured_engine_project(
            256,
            &AudioSettings::default(),
            AudioLatencyProfile::default(),
        )
        .map_err(|failure| failure.cause)
        .unwrap();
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
        serde_json::to_value(&restored).unwrap()["graph"]["nodes"][2]["compressor"]["ratio"],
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
    let snapshot = service.snapshot();
    let document = ProjectDocument::from_parts(
        "Sidechain",
        &snapshot.exports,
        &snapshot.graph,
        &snapshot.nodes,
    )
    .unwrap();
    let restored: ProjectDocument =
        serde_json::from_value(serde_json::to_value(&document).unwrap()).unwrap();
    restored.validate().unwrap();
    let sidechain = restored.graph.as_ref().unwrap().restore().unwrap().1[2]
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
    legacy["graph"]["nodes"][2]["compressor"]
        .as_object_mut()
        .unwrap()
        .remove("sidechain");
    let compatible: ProjectDocument = serde_json::from_value(legacy).unwrap();
    compatible.validate().unwrap();
    assert_eq!(
        compatible.graph.unwrap().restore().unwrap().1[2]
            .compressor
            .sidechain,
        SidechainSettings::default()
    );
    // The embedded engine struct keeps `deny_unknown_fields`; an unknown key
    // inside `sidechain` is a corrupt document, not a silent extra.
    let mut unknown = serde_json::to_value(&document).unwrap();
    unknown["graph"]["nodes"][2]["compressor"]["sidechain"]["mystery"] = 1.into();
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
    let snapshot = service.snapshot();
    let document =
        ProjectDocument::from_parts("Gate", &snapshot.exports, &snapshot.graph, &snapshot.nodes)
            .unwrap();
    let restored: ProjectDocument =
        serde_json::from_value(serde_json::to_value(&document).unwrap()).unwrap();
    restored.validate().unwrap();
    assert_eq!(
        *restored.graph.as_ref().unwrap().restore().unwrap().1[2]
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
    let builtin = legacy["graph"]["nodes"][2]["builtin"]
        .as_object_mut()
        .unwrap();
    for field in ["ratio", "knee_db", "duck", "sidechain"] {
        assert!(builtin.remove(field).is_some(), "{field} was present");
    }
    let compatible: ProjectDocument = serde_json::from_value(legacy).unwrap();
    compatible.validate().unwrap();
    assert_eq!(
        *compatible.graph.unwrap().restore().unwrap().1[2]
            .builtin
            .gate()
            .unwrap(),
        GateSettings::default()
    );
    // The embedded engine struct keeps `deny_unknown_fields`; an unknown key
    // inside the gate settings is a corrupt document, not a silent extra.
    let mut unknown = serde_json::to_value(&document).unwrap();
    unknown["graph"]["nodes"][2]["builtin"]["mystery"] = 1.into();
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
    let snapshot = service.snapshot();
    let mut legacy = serde_json::to_value(
        ProjectDocument::from_parts(
            "Legacy",
            &snapshot.exports,
            &snapshot.graph,
            &snapshot.nodes,
        )
        .unwrap(),
    )
    .unwrap();
    legacy["graph"]["nodes"][2]["compressor"]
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
    let project = project_graph
        .configured_engine_project(
            256,
            &AudioSettings::default(),
            AudioLatencyProfile::default(),
        )
        .map_err(|failure| failure.cause)
        .unwrap();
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
    let snapshot = ServiceGraph::default().snapshot();
    let mut document = serde_json::to_value(
        ProjectDocument::from_parts(
            "Balance",
            &snapshot.exports,
            &snapshot.graph,
            &snapshot.nodes,
        )
        .unwrap(),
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
    let snapshot = service.snapshot();
    let mut document =
        ProjectDocument::from_parts("Mixer", &snapshot.exports, &snapshot.graph, &snapshot.nodes)
            .unwrap();
    document.layout.mixer_order = vec![1, 0];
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

#[test]
fn retired_process_capture_fields_are_rejected_without_migration() {
    let directory = TestDirectory::new();
    let path = directory.file("retired-process.moiren");
    let tone = session(InputSelection::Tone {
        frequency_hz: 440.0,
    });
    let session = serde_json::to_value(ProjectDocument::new("Session", &tone)).unwrap();
    let snapshot = ServiceGraph::default().snapshot();
    let graph = serde_json::to_value(
        ProjectDocument::from_parts("Graph", &snapshot.exports, &snapshot.graph, &snapshot.nodes)
            .unwrap(),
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
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Gain,
            channels: 2,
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
    let snapshot = service.snapshot();
    let document = GraphDocument::from_parts(&snapshot.graph, &snapshot.nodes).unwrap();
    let (restored, states) = document.restore().unwrap();
    let mut loaded_service = ServiceGraph::default();
    loaded_service.replace(restored, states).unwrap();
    let loaded = loaded_service.snapshot();
    assert_eq!(
        GraphDocument::from_parts(&loaded.graph, &loaded.nodes).unwrap(),
        document
    );
}

#[test]
fn graph_load_rejects_missing_ports_cycles_and_duplicate_node_ids() {
    let snapshot = ServiceGraph::default().snapshot();
    let document = GraphDocument::from_parts(&snapshot.graph, &snapshot.nodes).unwrap();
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
    let mut cycle_service = ServiceGraph::default();
    cycle_service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Gain,
            channels: 2,
        })
        .unwrap();
    cycle_service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Gain,
            channels: 2,
        })
        .unwrap();
    let cycle_snapshot = cycle_service.snapshot();
    let mut invalid =
        GraphDocument::from_parts(&cycle_snapshot.graph, &cycle_snapshot.nodes).unwrap();
    invalid.edges.remove(0);
    invalid.edges.push(GraphEdgeDocument {
        source_node: 2,
        source_output: 0,
        destination_node: 3,
        destination_input: 0,
        gain: 1.0,
        pan: 0.0,
        mute: false,
        tap: SendTapDocument::PostFader,
    });
    invalid.edges.push(GraphEdgeDocument {
        source_node: 3,
        source_output: 0,
        destination_node: 2,
        destination_input: 0,
        gain: 1.0,
        pan: 0.0,
        mute: false,
        tap: SendTapDocument::PostFader,
    });
    assert!(invalid.restore().unwrap_err().to_string().contains("cycle"));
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
fn unbound_candidate_graph_saves_without_creating_an_active_session() {
    let directory = TestDirectory::new();
    let path = directory.file("unbound.moiren");
    let snapshot = ServiceGraph::default().snapshot();
    let document = ProjectDocument::from_parts(
        "New project",
        &snapshot.exports,
        &snapshot.graph,
        &snapshot.nodes,
    )
    .unwrap();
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
    let snapshot = service.snapshot();
    let document = GraphDocument::from_parts(&snapshot.graph, &snapshot.nodes).unwrap();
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
    let snapshot = ServiceGraph::default().snapshot();
    let mut document = GraphDocument::from_parts(&snapshot.graph, &snapshot.nodes).unwrap();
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
    assert_eq!(
        launch.corrupt_autosave_path.as_deref(),
        Some(autosave.as_path()),
        "the damaged autosave waits for the user's Continue to be quarantined"
    );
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
    let snapshot = service.snapshot();
    let document = GraphDocument::from_parts(&snapshot.graph, &snapshot.nodes).unwrap();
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
    let snapshot = service.snapshot();
    let resaved = ProjectDocument::from_parts(
        "Sidechain",
        &snapshot.exports,
        &snapshot.graph,
        &snapshot.nodes,
    )
    .unwrap();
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
fn flipped_dynamics_round_trip_through_the_project_document() {
    let directory = TestDirectory::new();
    let path = directory.file("legacy-dynamics.moiren");
    fs::write(&path, LEGACY_DYNAMICS_SINGLE_INPUT).unwrap();
    let document = load_project(&path).unwrap();
    let (graph, nodes) = document.graph.as_ref().unwrap().restore().unwrap();
    let mut service = ServiceGraph::default();
    service.replace(graph, nodes).unwrap();
    let snapshot = service.snapshot();
    let resaved = ProjectDocument::from_parts(
        "Legacy dynamics",
        &snapshot.exports,
        &snapshot.graph,
        &snapshot.nodes,
    )
    .unwrap();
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
fn builtin_dynamics_sidechain_ports_are_not_documented() {
    let directory = TestDirectory::new();
    let path = directory.file("legacy-dynamics.moiren");
    fs::write(&path, LEGACY_DYNAMICS_SINGLE_INPUT).unwrap();
    let document = load_project(&path).unwrap();
    let (graph, nodes) = document.graph.as_ref().unwrap().restore().unwrap();
    let mut service = ServiceGraph::default();
    service.replace(graph.clone(), nodes).unwrap();
    let snapshot = service.snapshot();
    let resaved = GraphDocument::from_parts(&snapshot.graph, &snapshot.nodes).unwrap();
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

    let snapshot = service.snapshot();
    let mut project =
        ProjectDocument::from_parts("Media", &snapshot.exports, &snapshot.graph, &snapshot.nodes)
            .unwrap();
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
    let snapshot = service.snapshot();
    let legacy =
        ProjectDocument::from_parts("Media", &snapshot.exports, &snapshot.graph, &snapshot.nodes)
            .unwrap();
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
    let snapshot = service.snapshot();
    let mut document = GraphDocument::from_parts(&snapshot.graph, &snapshot.nodes).unwrap();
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

fn document() -> ProjectDocument {
    let graph = ServiceGraph::default().snapshot();
    let mut document = ProjectDocument::from_parts(
        "Virtual session",
        &graph.exports,
        &graph.graph,
        &graph.nodes,
    )
    .unwrap();
    let source = document
        .graph
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|node| node.kind == GraphNodeKind::Source)
        .unwrap()
        .id;
    document.exports.push(ExportDocument {
        endpoint_id: VirtualEndpointId::from_bytes([0x81; 16]),
        direction: ExportDirection::Playback,
        name: "Application playback".into(),
        channels: 2,
        enabled: true,
        binding: Some(source),
    });
    document
}

#[test]
fn v2_exports_round_trip_sparse_graph_bindings_and_explicit_engine_resources() {
    let directory = TestDirectory::new();
    let path = directory.file("v2.moiren");
    let mut document = document();
    let old = document.exports[0].binding.unwrap();
    document
        .graph
        .as_mut()
        .unwrap()
        .nodes
        .iter_mut()
        .find(|node| node.id == old)
        .unwrap()
        .id = 200;
    for edge in &mut document.graph.as_mut().unwrap().edges {
        if edge.source_node == old {
            edge.source_node = 200;
        }
        if edge.destination_node == old {
            edge.destination_node = 200;
        }
    }
    document.exports[0].binding = Some(200);
    save_project(&path, &document).unwrap();
    let restored = load_project(&path).unwrap();
    assert_eq!(restored, document);
    let (graph, nodes, exports) = restored.restore_graph().unwrap();
    let mut prep = GraphPreparation {
        graph,
        nodes,
        exports,
        revision: 0,
        plugin_revisions: Default::default(),
        plugins: empty_library(),
    };
    let source = prep.exports[0].binding.unwrap();
    assert_eq!(
        prep.graph.get_node(source).unwrap().kind(),
        NodeKind::Source
    );
    prep.revision = 1;
    let mut faults = Vec::new();
    let unbound_engine = prep
        .configured_engine_project_with_faults(
            256,
            &AudioSettings::default(),
            AudioLatencyProfile::default(),
            &mut faults,
        )
        .expect("unbound Sink prepares with a non-fatal fault");
    let sink = prep
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Sink)
        .unwrap()
        .id();
    assert!(matches!(
        &unbound_engine.nodes[&sink],
        moiren_engine::host::NodeConfig::Output(config)
            if matches!(
                &config.target,
                moiren_engine::node::OutputTarget::Software { name }
                    if name == moiren_engine::node::UNBOUND_SOFTWARE_NAME
            )
    ));
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].subject, GraphSubject::Node(sink));
    assert_eq!(faults[0].cause, fault_causes::SINK_UNBOUND);
    prep.nodes
        .iter_mut()
        .find(|state| state.id == sink)
        .unwrap()
        .output_endpoint_id = Some("physical output".into());
    let mut faults = Vec::new();
    let engine = prep
        .configured_engine_project_with_faults(
            256,
            &AudioSettings::default(),
            AudioLatencyProfile::default(),
            &mut faults,
        )
        .unwrap();
    assert!(faults.is_empty());
    assert!(
        matches!(&engine.nodes[&source], moiren_engine::host::NodeConfig::Input(config)
        if matches!(config.source, moiren_engine::node::InputSource::VirtualPlayback { endpoint_id } if endpoint_id == document.exports[0].endpoint_id))
    );
}

#[test]
fn v2_rejects_duplicate_identity_binding_channel_mismatch_and_project_authorization() {
    let mut invalid = document();
    invalid.exports.push(invalid.exports[0].clone());
    assert!(invalid.validate().is_err());
    let mut invalid = document();
    invalid.exports[0].channels = 1;
    assert!(invalid.validate().is_err());
    let mut invalid = document();
    invalid.exports[0].binding = Some(9999);
    assert!(invalid.validate().is_err());
    let mut invalid = document();
    invalid.exports[0].direction = ExportDirection::Microphone;
    assert!(invalid.validate().is_err());
    let mut invalid = document();
    invalid.version = 1;
    assert!(invalid.migrate().is_err());
    let mut json = serde_json::to_value(document()).unwrap();
    json["exports"][0]["allow_default"] = serde_json::json!(true);
    assert!(serde_json::from_value::<ProjectDocument>(json).is_err());
}

#[test]
fn project_import_keeps_local_authorization_and_startup_is_desired_before_first_poll() {
    let directory = TestDirectory::new();
    let project_path = directory.file("restore.moiren");
    let mut document = document();
    document.processing = Some(moiren_engine::audio_config::ProcessingSettings {
        sample_rate: 96_000,
        ..Default::default()
    });
    save_project(&project_path, &document).unwrap();
    let preferences = AppPreferences {
        restore_last_project: true,
        last_project_path: Some(project_path),
        export_authorizations: vec![ExportAuthorization {
            endpoint_id: document.exports[0].endpoint_id,
            allow_default: true,
        }],
        ..Default::default()
    };
    let preferences_path = directory.file("prefs.json");
    save_preferences_at(&preferences_path, &preferences).unwrap();
    let startup = StartupDocuments::load_at(&preferences_path).unwrap();
    let mut context = crate::service::context_from_startup_documents(startup.clone()).unwrap();
    assert!(
        context
            .exports
            .allow_default(document.exports[0].endpoint_id)
    );
    context.load_project(document.clone()).unwrap();
    assert!(
        context
            .exports
            .allow_default(document.exports[0].endpoint_id)
    );
    let no_authorization = crate::service::context_from_startup_documents(StartupDocuments::new(
        AppPreferences::default(),
        Some(document.clone()),
    ))
    .unwrap();
    assert!(
        !no_authorization
            .exports
            .allow_default(document.exports[0].endpoint_id)
    );
    struct InspectStartup(std::sync::Arc<std::sync::atomic::AtomicBool>);
    impl ServiceDriver for InspectStartup {
        fn request(&mut self, _: &mut ServiceContext, _: &mut JobPool, _: AppRequest) {}
        fn poll(&mut self, context: &mut ServiceContext, _: &mut JobPool, _: RoundBudget) {
            assert_eq!(context.audio_settings.processing.sample_rate, 96_000);
            assert_eq!(context.graph.snapshot().exports.len(), 1);
            assert!(context.loaded_project.is_some());
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        fn is_drained(&self) -> bool {
            true
        }
    }
    let checked = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let runtime =
        ServiceRuntime::spawn_with_startup(InspectStartup(checked.clone()), startup).unwrap();
    let handle = runtime.handle();
    let snapshot = handle.try_snapshot().unwrap();
    assert_eq!(snapshot.graph.exports.len(), 1);
    assert_eq!(snapshot.graph.active_revision, None);
    assert_eq!(snapshot.phase, SessionPhase::Idle);
    assert_eq!(
        snapshot.exports[0].resource,
        ExportResourceState::Unavailable
    );
    assert!(!snapshot.exports[0].gate_open);
    handle.request_exit();
    runtime.join().unwrap();
    assert!(checked.load(std::sync::atomic::Ordering::SeqCst));
}

#[test]
fn failed_project_preflight_preserves_candidate_active_revision_and_local_state() {
    let mut context = ServiceContext::default();
    let revision = context.graph.snapshot().candidate_revision;
    context.graph.preparing(SessionGeneration(7), revision);
    context.graph.running(SessionGeneration(7), revision);
    let before_graph = context.graph.snapshot();
    let before_audio = context.audio_settings.clone();

    let mut invalid = document();
    invalid.exports[0].channels = 3;
    assert!(context.load_project(invalid).is_err());

    assert_eq!(context.graph.snapshot(), before_graph);
    assert_eq!(context.audio_settings, before_audio);
    assert!(context.loaded_project.is_none());
}

#[test]
fn duplicate_or_v1_local_authorization_is_rejected_before_resource_creation() {
    let id = document().exports[0].endpoint_id;
    let grant = ExportAuthorization {
        endpoint_id: id,
        allow_default: true,
    };
    let duplicate = AppPreferences {
        export_authorizations: vec![grant, grant],
        ..Default::default()
    };
    assert!(duplicate.validate().is_err());
    let legacy = AppPreferences {
        version: 1,
        export_authorizations: vec![grant],
        ..Default::default()
    };
    assert!(legacy.migrate().is_err());
    let startup = StartupDocuments::new(duplicate, None);
    assert!(ServiceRuntime::spawn_with_startup(TestDriver, startup).is_err());
    struct TestDriver;
    impl ServiceDriver for TestDriver {
        fn request(&mut self, _: &mut ServiceContext, _: &mut JobPool, _: AppRequest) {
            panic!("invalid startup must not start service");
        }
        fn is_drained(&self) -> bool {
            true
        }
    }
}
