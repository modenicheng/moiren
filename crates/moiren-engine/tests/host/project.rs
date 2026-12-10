use moiren_core::graph::{LogicalGraph, NodeKind};
use moiren_engine::host::{EngineProject, NodeConfig, ProjectError};

#[test]
fn project_rejects_missing_configuration_and_kind_mismatch() {
    let mut project = EngineProject::default();
    let node = project.graph.create_node(NodeKind::Gain, 1).unwrap();
    assert_eq!(
        project.validate(),
        Err(ProjectError::MissingConfiguration(node))
    );
    project.nodes.insert(node, NodeConfig::Bus);
    assert_eq!(
        project.validate(),
        Err(ProjectError::ConfigurationKind(node))
    );
    project
        .nodes
        .insert(node, NodeConfig::Gain { initial: 1.0 });
    assert!(project.validate().is_ok());
}

#[test]
fn project_transaction_rolls_back_invalid_candidate() {
    let mut project = EngineProject::default();
    let original = project.clone();
    let result = project.edit(|candidate| {
        candidate.graph.create_node(NodeKind::Gain, 1)?;
        Ok(())
    });
    assert!(result.is_err());
    assert_eq!(project, original);
    assert_eq!(project.graph, LogicalGraph::new());
}

#[test]
fn project_unit_edit_keeps_error_only_callback_type_inference() {
    let mut project = EngineProject::default();
    let result = project.edit(|_| Err(ProjectError::InvalidProcessing));
    assert_eq!(result.unwrap_err(), ProjectError::InvalidProcessing);
    assert_eq!(project, EngineProject::default());
}

#[test]
fn project_parameter_reads_resolve_explicit_values_over_configuration_defaults() {
    use moiren_core::protocol::ParamValue;
    use moiren_engine::{
        host::{DesiredParameter, ParameterTarget, SendParameter},
        processor::Gain,
    };
    let (mut project, _, gain, _) = super::support::project();
    let edge = project.graph.edges()[0].id();
    let node_target = ParameterTarget::Node {
        node: gain,
        parameter: Gain::LEVEL,
    };
    let edge_target = ParameterTarget::Edge {
        edge,
        parameter: SendParameter::Gain,
    };
    project.parameters.extend([
        DesiredParameter {
            target: node_target,
            value: ParamValue::Float(0.25),
        },
        DesiredParameter {
            target: edge_target,
            value: ParamValue::Float(2.0),
        },
    ]);
    project.validate().unwrap();
    let values = project.parameter_values();
    assert_eq!(values.len(), 7);
    assert_eq!(
        values
            .iter()
            .find(|value| value.target == node_target)
            .unwrap()
            .value,
        ParamValue::Float(0.25)
    );
    assert_eq!(
        values
            .iter()
            .find(|value| value.target == edge_target)
            .unwrap()
            .value,
        ParamValue::Float(2.0)
    );
    assert_eq!(project.nodes[&gain], NodeConfig::Gain { initial: 1.0 });
    assert_eq!(project.graph.get_edge(edge).unwrap().params().gain, 1.0);
}

#[test]
fn virtual_identity_survives_project_edits_and_graph_node_replacement() {
    use moiren_engine::node::{
        InputConfig, InputSource, IoConfigError, OutputConfig, OutputTarget, VirtualEndpointId,
    };

    let playback_id = VirtualEndpointId::from_bytes([0x81; 16]);
    let microphone_id = VirtualEndpointId::from_bytes([0x42; 16]);
    for channels in [1, 2] {
        let mut project = EngineProject::default();
        let source = project
            .graph
            .create_node(NodeKind::Source, channels)
            .unwrap();
        let sink = project.graph.create_node(NodeKind::Sink, channels).unwrap();
        let input = NodeConfig::Input(InputConfig {
            source: InputSource::VirtualPlayback {
                endpoint_id: playback_id,
            },
            channels,
            device: Default::default(),
        });
        let output = NodeConfig::Output(OutputConfig {
            target: OutputTarget::VirtualMicrophone {
                endpoint_id: microphone_id,
            },
            channels,
            device: Default::default(),
        });
        project.nodes.insert(source, input.clone());
        project.nodes.insert(sink, output.clone());
        let source_port = project.graph.get_node(source).unwrap().outputs()[0].id();
        let sink_port = project.graph.get_node(sink).unwrap().inputs()[0].id();
        project
            .graph
            .connect(source_port, sink_port, Default::default())
            .unwrap();
        project.validate().unwrap();

        let before = project.clone();
        let error = project
            .edit(|candidate| {
                let NodeConfig::Input(input) = candidate.nodes.get_mut(&source).unwrap() else {
                    unreachable!()
                };
                input.channels = 3;
                Ok(())
            })
            .unwrap_err();
        assert_eq!(
            error,
            ProjectError::Io {
                node: source,
                error: IoConfigError::InvalidVirtualChannels,
            }
        );
        assert_eq!(project, before);
        let error = project
            .edit(|candidate| {
                let NodeConfig::Output(output) = candidate.nodes.get_mut(&sink).unwrap() else {
                    unreachable!()
                };
                output.channels = 3 - channels;
                Ok(())
            })
            .unwrap_err();
        assert_eq!(error, ProjectError::IoChannels(sink));
        assert_eq!(project, before);

        let replacement = project
            .edit_with_result(|candidate| {
                candidate.graph.remove_node(source)?;
                let replacement = candidate.graph.create_node(NodeKind::Source, channels)?;
                candidate.nodes.insert(replacement, input.clone());
                let port = candidate.graph.get_node(replacement)?.outputs()[0].id();
                candidate
                    .graph
                    .connect(port, sink_port, Default::default())?;
                Ok(replacement)
            })
            .unwrap();
        assert_ne!(source, replacement);
        assert!(!project.nodes.contains_key(&source));
        assert_eq!(project.nodes[&replacement], input);
        assert_eq!(project.nodes[&sink], output);
    }
}

#[test]
fn removing_an_eq_band_clears_only_its_saved_parameter_intent() {
    use moiren_core::protocol::ParamValue;
    use moiren_engine::{
        host::{DesiredParameter, ParameterTarget},
        processor::{Eq, EqBand, EqSettings},
    };

    let mut project = EngineProject::default();
    let node = project.graph.create_node(NodeKind::Eq, 1).unwrap();
    let config = |bands| NodeConfig::Eq(EqSettings { bands });
    let default = EqBand::default();
    let second = EqBand { id: 6, ..default };
    project.nodes.insert(node, config(vec![default, second]));
    let desired = |id| {
        let parameter = Eq::q(id);
        DesiredParameter {
            target: ParameterTarget::Node { node, parameter },
            value: ParamValue::Float(2.0),
        }
    };
    project.parameters.extend([desired(0), desired(6)]);
    project.validate().unwrap();
    project
        .edit(|candidate| {
            candidate.nodes.insert(node, config(vec![second]));
            Ok(())
        })
        .unwrap();
    assert!(!project.target_exists(desired(0).target));
    assert!(project.target_exists(desired(6).target));
    assert_eq!(project.parameters, [desired(6)]);
}

/// Sidechain wiring is not structural for the reservation condition: two
/// plugin graphs differing only in a sidechain edge keep equal nodes and
/// structurally equal configs, while a changed sidechain nominal is an
/// existing structural change the host must keep treating as a rebuild.
#[test]
fn sidechain_wiring_keeps_plugin_identity_while_nominal_change_breaks_it() {
    use std::path::PathBuf;

    use moiren_core::graph::NodeId;
    use moiren_engine::processor::PluginSettings;
    use moiren_plugins::spec::{PluginBusLayout, PluginDescriptor, PluginFormat};

    fn settings() -> PluginSettings {
        PluginSettings {
            descriptor: PluginDescriptor {
                format: PluginFormat::Clap,
                path: PathBuf::new(),
                id: "org.moiren.test.gain".into(),
                name: "Moiren Test Gain".into(),
                vendor: "Moiren".into(),
                version: "1.0.0".into(),
                input_channels: 2,
                output_channels: 2,
                is_synth: false,
                has_editor: false,
                categories: Vec::new(),
                buses: PluginBusLayout::default(),
            },
            parameters: Vec::new(),
            preset: None,
            preset_program: None,
            state_revision: 1,
        }
    }

    fn plugin_graph(nominal: usize, feed_sidechain: bool) -> (LogicalGraph, NodeId) {
        let mut graph = LogicalGraph::new();
        let plugin = graph.create_node(NodeKind::Plugin, 2).unwrap();
        graph.sync_plugin_ports(plugin, 2, &[nominal]).unwrap();
        let source = graph.create_node(NodeKind::Source, 1).unwrap();
        if feed_sidechain {
            let side = graph.get_node(plugin).unwrap().inputs()[1].id();
            let out = graph.get_node(source).unwrap().outputs()[0].id();
            graph.connect(out, side, Default::default()).unwrap();
        }
        (graph, plugin)
    }

    let (plain, plugin_a) = plugin_graph(2, false);
    let (fed, plugin_b) = plugin_graph(2, true);
    assert_eq!(
        plain.get_node(plugin_a).unwrap(),
        fed.get_node(plugin_b).unwrap()
    );
    // Non-structural checkpoint bytes differ, yet the configs stay the same
    // instance: this is what lets a sidechain replug keep the reservation
    // path instead of re-instantiating the plugin.
    let config_a = NodeConfig::Plugin(settings());
    let mut checkpointed = settings();
    checkpointed.preset = Some(vec![1, 2, 3].into());
    let config_b = NodeConfig::Plugin(checkpointed);
    assert_ne!(config_a, config_b);
    assert!(config_a.same_structure(&config_b));

    let (widened, plugin_c) = plugin_graph(4, true);
    assert_ne!(
        fed.get_node(plugin_b).unwrap(),
        widened.get_node(plugin_c).unwrap()
    );
}
