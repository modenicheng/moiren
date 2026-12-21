use moiren_core::graph::{edit::connect_to_new_bus_input, *};

fn input(graph: &LogicalGraph, node: NodeId) -> PortId {
    graph.get_node(node).unwrap().inputs()[0].id()
}

fn output(graph: &LogicalGraph, node: NodeId) -> PortId {
    graph.get_node(node).unwrap().outputs()[0].id()
}

#[test]
fn channel_mapper_has_explicit_input_and_output_widths() {
    let mut graph = LogicalGraph::new();
    let source = graph.create_node(NodeKind::Source, 6).unwrap();
    let mapper = graph.create_channel_mapper(6, 2).unwrap();
    let sink = graph.create_node(NodeKind::Sink, 2).unwrap();
    assert_eq!(graph.get_node(mapper).unwrap().channels(), 2);
    assert_eq!(graph.get_port(input(&graph, mapper)).unwrap().channels(), 6);
    graph
        .connect(
            output(&graph, source),
            input(&graph, mapper),
            Default::default(),
        )
        .unwrap();
    graph
        .connect(
            output(&graph, mapper),
            input(&graph, sink),
            Default::default(),
        )
        .unwrap();
    graph.validate().unwrap();
    assert_eq!(
        graph.add_input_port(mapper, 6),
        Err(GraphError::FixedPortLayout)
    );
    let before = graph.clone();
    assert_eq!(
        graph.create_channel_mapper(0, 2),
        Err(GraphError::InvalidChannelCount)
    );
    assert_eq!(graph, before);
}

#[test]
fn splitter_has_one_input_and_independently_routable_mono_outputs() {
    let mut graph = LogicalGraph::new();
    let source = graph.create_node(NodeKind::Source, 3).unwrap();
    let split = graph.create_node(NodeKind::ChannelSplitter, 3).unwrap();
    let left = graph.create_node(NodeKind::Sink, 1).unwrap();
    let right = graph.create_node(NodeKind::Sink, 1).unwrap();
    let stereo = graph.create_node(NodeKind::Sink, 2).unwrap();
    let node = graph.get_node(split).unwrap();
    assert_eq!(node.channels(), 3);
    assert_eq!(node.inputs().len(), 1);
    assert_eq!(node.inputs()[0].channels(), 3);
    assert_eq!(node.outputs().len(), 3);
    assert!(node.outputs().iter().all(|port| port.channels() == 1));
    let [first, _, third] = std::array::from_fn(|index| node.outputs()[index].id());
    graph
        .connect(
            output(&graph, source),
            input(&graph, split),
            Default::default(),
        )
        .unwrap();
    graph
        .connect(third, input(&graph, left), Default::default())
        .unwrap();
    graph
        .connect(first, input(&graph, right), Default::default())
        .unwrap();
    assert_eq!(
        graph.can_connect(third, input(&graph, stereo)),
        Err(GraphError::ChannelMismatch)
    );
    assert_eq!(
        graph.add_input_port(split, 3),
        Err(GraphError::FixedPortLayout)
    );
    graph.validate().unwrap();
}

#[test]
fn node_kinds_create_fixed_layouts_and_bus_starts_without_inputs() {
    let mut graph = LogicalGraph::new();
    for (kind, channels, inputs, outputs) in [
        (NodeKind::Source, 6, 0, 1),
        (NodeKind::Sink, 6, 1, 0),
        (NodeKind::Gain, 6, 1, 1),
        (NodeKind::Compressor, 6, 2, 1),
        (NodeKind::Bus, 6, 0, 1),
        (NodeKind::Pan, 2, 1, 1),
    ] {
        let id = graph.create_node(kind, channels).unwrap();
        let node = graph.get_node(id).unwrap();
        assert_eq!(node.id(), id);
        assert_eq!(node.kind(), kind);
        assert_eq!(node.channels(), channels);
        assert_eq!(
            (node.inputs().len(), node.outputs().len()),
            (inputs, outputs)
        );
        for port in node.inputs().iter().chain(node.outputs()) {
            assert_eq!(port.channels(), channels);
            assert_eq!(graph.get_port(port.id()).unwrap(), port);
        }
        assert!(node.inputs().iter().all(|p| p.role() == PortRole::Input));
        assert!(node.outputs().iter().all(|p| p.role() == PortRole::Output));
    }
    assert_eq!(
        graph.create_node(NodeKind::Bus, 0),
        Err(GraphError::InvalidChannelCount)
    );
    assert_eq!(
        graph.create_node(NodeKind::Pan, 1),
        Err(GraphError::InvalidChannelCount)
    );
    assert_eq!(graph.nodes().len(), 6);
    graph.validate().unwrap();
}

#[test]
fn only_bus_inputs_are_dynamic_and_channels_match_the_output() {
    let mut graph = LogicalGraph::default();
    let bus = graph.create_node(NodeKind::Bus, 2).unwrap();
    let a = graph.add_input_port(bus, 2).unwrap();
    let b = graph.add_input_port(bus, 2).unwrap();
    assert_ne!(a, b);
    assert_eq!(
        graph.add_input_port(bus, 0),
        Err(GraphError::InvalidChannelCount)
    );
    assert_eq!(
        graph.add_input_port(bus, 1),
        Err(GraphError::ChannelMismatch)
    );
    for kind in [
        NodeKind::Source,
        NodeKind::Sink,
        NodeKind::Gain,
        NodeKind::Compressor,
        NodeKind::Pan,
    ] {
        let id = graph.create_node(kind, 2).unwrap();
        assert_eq!(
            graph.add_input_port(id, 2),
            Err(GraphError::FixedPortLayout)
        );
    }
    graph.remove_input_port(bus, a).unwrap();
    assert_eq!(graph.get_port(a), Err(GraphError::PortNotFound));
    assert_eq!(graph.get_node(bus).unwrap().inputs()[0].id(), b);
    assert_ne!(graph.add_input_port(bus, 2).unwrap(), a);
    graph.remove_node(bus).unwrap();
    assert_eq!(graph.add_input_port(bus, 2), Err(GraphError::NodeNotFound));
    graph.validate().unwrap();
}

#[test]
fn connections_allow_fan_out_and_repeated_bus_sources_but_reject_fan_in() {
    let mut graph = LogicalGraph::new();
    let src = graph.create_node(NodeKind::Source, 2).unwrap();
    let other = graph.create_node(NodeKind::Source, 2).unwrap();
    let bus = graph.create_node(NodeKind::Bus, 2).unwrap();
    let sink = graph.create_node(NodeKind::Sink, 2).unwrap();
    let a = graph.add_input_port(bus, 2).unwrap();
    let b = graph.add_input_port(bus, 2).unwrap();
    let src_port = output(&graph, src);
    let other_port = output(&graph, other);
    let sink_port = input(&graph, sink);
    let params = SendParams {
        gain: 0.5,
        pan: -0.25,
        mute: true,
        tap: SendTap::PreFader,
    };
    let edge = graph.connect(src_port, a, params).unwrap();
    graph.connect(src_port, b, SendParams::default()).unwrap();
    graph
        .connect(src_port, sink_port, SendParams::default())
        .unwrap();
    assert_eq!(
        graph.connect(other_port, a, params),
        Err(GraphError::InputAlreadyConnected)
    );
    assert_eq!(
        graph.connect(src_port, a, params),
        Err(GraphError::InputAlreadyConnected)
    );
    let edge = graph.get_edge(edge).unwrap();
    assert_eq!(
        (edge.src(), edge.dst(), edge.src_port(), edge.dst_port()),
        (src, bus, src_port, a)
    );
    assert_eq!(*edge.params(), params);
    assert_eq!(graph.edges().len(), 3);
    graph.validate().unwrap();
}

#[test]
fn connect_rejects_wrong_direction_channels_and_nonexistent_ports_without_mutation() {
    let mut graph = LogicalGraph::new();
    let src = graph.create_node(NodeKind::Source, 2).unwrap();
    let sink = graph.create_node(NodeKind::Sink, 2).unwrap();
    let mono = graph.create_node(NodeKind::Sink, 1).unwrap();
    let src_port = output(&graph, src);
    let sink_port = input(&graph, sink);
    for (a, b) in [
        (sink_port, src_port),
        (src_port, src_port),
        (sink_port, sink_port),
    ] {
        assert_eq!(
            graph.connect(a, b, SendParams::default()),
            Err(GraphError::PortDirectionMismatch)
        );
    }
    assert_eq!(
        graph.connect(src_port, input(&graph, mono), SendParams::default()),
        Err(GraphError::ChannelMismatch)
    );
    graph.remove_node(mono).unwrap();
    graph.remove_node(src).unwrap();
    assert_eq!(
        graph.connect(src_port, sink_port, SendParams::default()),
        Err(GraphError::PortNotFound)
    );
    assert!(graph.edges().is_empty());
}

#[test]
fn cycle_detection_handles_self_loops_indirect_cycles_and_disconnected_components() {
    let mut graph = LogicalGraph::new();
    let a = graph.create_node(NodeKind::Gain, 2).unwrap();
    let b = graph.create_node(NodeKind::Gain, 2).unwrap();
    let c = graph.create_node(NodeKind::Gain, 2).unwrap();
    let d = graph.create_node(NodeKind::Gain, 2).unwrap();
    assert_eq!(
        graph.connect(output(&graph, a), input(&graph, a), SendParams::default()),
        Err(GraphError::CycleDetected)
    );
    graph
        .connect(output(&graph, a), input(&graph, b), SendParams::default())
        .unwrap();
    graph
        .connect(output(&graph, b), input(&graph, c), SendParams::default())
        .unwrap();
    assert_eq!(
        graph.connect(output(&graph, c), input(&graph, a), SendParams::default()),
        Err(GraphError::CycleDetected)
    );
    graph
        .connect(output(&graph, c), input(&graph, d), SendParams::default())
        .unwrap();
    assert_eq!(graph.topological_order().unwrap(), [a, b, c, d]);
    graph.validate().unwrap();
}

#[test]
fn can_connect_answers_exactly_what_connect_would_without_connecting() {
    let mut graph = LogicalGraph::new();
    let a = graph.create_node(NodeKind::Gain, 2).unwrap();
    let b = graph.create_node(NodeKind::Gain, 2).unwrap();
    let c = graph.create_node(NodeKind::Gain, 2).unwrap();
    let mono = graph.create_node(NodeKind::Gain, 1).unwrap();
    graph
        .connect(output(&graph, a), input(&graph, b), SendParams::default())
        .unwrap();
    let before = graph.clone();
    let cases = [
        (
            output(&graph, b),
            input(&graph, a),
            Err(GraphError::CycleDetected),
        ),
        (
            output(&graph, mono),
            input(&graph, c),
            Err(GraphError::ChannelMismatch),
        ),
        (
            output(&graph, c),
            input(&graph, b),
            Err(GraphError::InputAlreadyConnected),
        ),
        (
            input(&graph, a),
            input(&graph, c),
            Err(GraphError::PortDirectionMismatch),
        ),
        (output(&graph, b), input(&graph, c), Ok(())),
    ];
    for (source, destination, expected) in cases {
        assert_eq!(graph.can_connect(source, destination), expected);
        assert_eq!(graph, before, "a check never changes the graph");
        let mut connected = graph.clone();
        assert_eq!(
            connected
                .connect(source, destination, SendParams::default())
                .map(|_| ()),
            expected,
            "the check and the connection agree"
        );
    }
}

#[test]
fn stable_topological_order_counts_parallel_edges_and_includes_isolated_nodes() {
    let mut graph = LogicalGraph::new();
    let bus = graph.create_node(NodeKind::Bus, 2).unwrap();
    let source = graph.create_node(NodeKind::Source, 2).unwrap();
    let isolated = graph.create_node(NodeKind::Sink, 1).unwrap();
    let a = graph.add_input_port(bus, 2).unwrap();
    let b = graph.add_input_port(bus, 2).unwrap();
    graph
        .connect(output(&graph, source), a, SendParams::default())
        .unwrap();
    graph
        .connect(output(&graph, source), b, SendParams::default())
        .unwrap();
    assert_eq!(graph.topological_order().unwrap(), [source, bus, isolated]);
    assert_eq!(LogicalGraph::new().topological_order().unwrap(), []);
}

#[test]
fn disconnect_keeps_bus_ports_and_node_deletion_removes_incident_edges() {
    let mut graph = LogicalGraph::new();
    let src = graph.create_node(NodeKind::Source, 2).unwrap();
    let bus = graph.create_node(NodeKind::Bus, 2).unwrap();
    let sink = graph.create_node(NodeKind::Sink, 2).unwrap();
    let port = graph.add_input_port(bus, 2).unwrap();
    let edge = graph
        .connect(output(&graph, src), port, SendParams::default())
        .unwrap();
    assert_eq!(
        graph.remove_input_port(bus, port),
        Err(GraphError::PortConnected)
    );
    let removed = graph.disconnect(edge).unwrap();
    assert_eq!(removed.id(), edge);
    assert_eq!(graph.disconnect(edge), Err(GraphError::EdgeNotFound));
    assert_eq!(graph.get_node(bus).unwrap().inputs().len(), 1);
    let replacement = graph
        .connect(output(&graph, src), port, SendParams::default())
        .unwrap();
    assert_ne!(replacement, edge);
    graph
        .connect(
            output(&graph, bus),
            input(&graph, sink),
            SendParams::default(),
        )
        .unwrap();
    graph.remove_node(bus).unwrap();
    assert!(graph.edges().is_empty());
    assert_eq!(graph.get_edge(replacement), Err(GraphError::EdgeNotFound));
    assert_eq!(graph.get_node(bus), Err(GraphError::NodeNotFound));
    assert_eq!(graph.get_port(port), Err(GraphError::PortNotFound));
    let new_bus = graph.create_node(NodeKind::Bus, 2).unwrap();
    assert_ne!(new_bus, bus);
    graph.validate().unwrap();
}

#[test]
fn send_updates_validate_values_and_preserve_topology() {
    let mut graph = LogicalGraph::new();
    let src = graph.create_node(NodeKind::Source, 2).unwrap();
    let sink = graph.create_node(NodeKind::Sink, 2).unwrap();
    let src_port = output(&graph, src);
    let sink_port = input(&graph, sink);
    for params in [
        SendParams {
            gain: f64::NAN,
            ..SendParams::default()
        },
        SendParams {
            gain: f64::INFINITY,
            ..SendParams::default()
        },
        SendParams {
            gain: -0.1,
            ..SendParams::default()
        },
        SendParams {
            pan: f64::NAN,
            ..SendParams::default()
        },
        SendParams {
            pan: f64::INFINITY,
            ..SendParams::default()
        },
        SendParams {
            pan: -1.1,
            ..SendParams::default()
        },
        SendParams {
            pan: 1.1,
            ..SendParams::default()
        },
    ] {
        assert_eq!(
            graph.connect(src_port, sink_port, params),
            Err(GraphError::InvalidSendParameters)
        );
    }
    let edge = graph
        .connect(src_port, sink_port, SendParams::default())
        .unwrap();
    let params = SendParams {
        gain: 2.0,
        pan: 1.0,
        mute: true,
        tap: SendTap::PreFader,
    };
    graph.set_send_params(edge, params).unwrap();
    assert_eq!(
        graph.set_send_params(edge, SendParams { pan: 2.0, ..params }),
        Err(GraphError::InvalidSendParameters)
    );
    assert_eq!(*graph.get_edge(edge).unwrap().params(), params);
    assert_eq!(graph.topological_order().unwrap(), [src, sink]);
    assert_eq!(graph.edges().len(), 1);
}

#[test]
fn composed_bus_edit_rolls_back_port_on_failed_connection() {
    let mut graph = LogicalGraph::new();
    let src = graph.create_node(NodeKind::Source, 2).unwrap();
    let bus = graph.create_node(NodeKind::Bus, 2).unwrap();
    let mono = graph.create_node(NodeKind::Source, 1).unwrap();
    let mono_port = output(&graph, mono);
    let bus_output = output(&graph, bus);
    for (port, params, error) in [
        (
            mono_port,
            SendParams::default(),
            GraphError::ChannelMismatch,
        ),
        (bus_output, SendParams::default(), GraphError::CycleDetected),
        (
            output(&graph, src),
            SendParams {
                gain: -1.0,
                ..SendParams::default()
            },
            GraphError::InvalidSendParameters,
        ),
    ] {
        assert_eq!(
            connect_to_new_bus_input(&mut graph, port, bus, params),
            Err(error)
        );
        assert!(graph.get_node(bus).unwrap().inputs().is_empty());
        assert!(graph.edges().is_empty());
    }
    graph.remove_node(mono).unwrap();
    assert_eq!(
        connect_to_new_bus_input(&mut graph, mono_port, bus, SendParams::default()),
        Err(GraphError::PortNotFound)
    );
    let src_port = output(&graph, src);
    let edge = connect_to_new_bus_input(&mut graph, src_port, bus, SendParams::default()).unwrap();
    assert_eq!(graph.get_node(bus).unwrap().inputs().len(), 1);
    assert_eq!(graph.get_edge(edge).unwrap().dst_port(), input(&graph, bus));
    graph.validate().unwrap();
}

#[test]
fn deep_chains_use_iterative_traversal_and_remain_reconnectable() {
    // Each connect rebuilds the topology index and walks the chain, so the
    // suite cost is superlinear in the chain length; native runs keep the
    // full depth while Miri checks the same contracts on a shorter chain.
    const CHAIN: usize = if cfg!(miri) { 64 } else { 512 };
    const SPLIT: usize = CHAIN / 2 - 1;
    let mut graph = LogicalGraph::new();
    let nodes = (0..CHAIN)
        .map(|_| graph.create_node(NodeKind::Gain, 1).unwrap())
        .collect::<Vec<_>>();
    let mut edges = Vec::new();
    for pair in nodes.windows(2) {
        edges.push(
            graph
                .connect(
                    output(&graph, pair[0]),
                    input(&graph, pair[1]),
                    SendParams::default(),
                )
                .unwrap(),
        );
    }
    let last = output(&graph, *nodes.last().unwrap());
    let first = input(&graph, nodes[0]);
    assert_eq!(
        graph.connect(last, first, SendParams::default()),
        Err(GraphError::CycleDetected)
    );
    assert_eq!(graph.topological_order().unwrap(), nodes);
    graph.disconnect(edges[SPLIT]).unwrap();
    graph.connect(last, first, SendParams::default()).unwrap();
    graph.validate().unwrap();
}

#[test]
fn splitter_rejects_invalid_width_without_mutating_the_graph() {
    let mut graph = LogicalGraph::new();
    let before = graph.clone();
    for channels in [0, usize::from(u16::MAX) + 2] {
        assert!(
            graph
                .create_node(NodeKind::ChannelSplitter, channels)
                .is_err()
        );
        assert_eq!(graph, before);
    }
}

#[test]
fn plugin_sidechain_inputs_accept_flex_widths_under_the_common_rules() {
    let mut graph = LogicalGraph::new();
    let plugin = graph.create_node(NodeKind::Plugin, 1).unwrap();
    graph.sync_plugin_ports(plugin, 1, &[2]).unwrap();
    let node = graph.get_node(plugin).unwrap();
    assert_eq!(node.inputs().len(), 2);
    let sidechain = node.inputs()[1].id();
    assert_eq!(node.inputs()[0].kind(), PortKind::Main);
    assert_eq!(node.inputs()[0].constraint(), ChannelConstraint::Exact(1));
    assert_eq!(node.inputs()[1].kind(), PortKind::Sidechain);
    assert_eq!(
        node.inputs()[1].constraint(),
        ChannelConstraint::Any { nominal: 2 }
    );

    let mono = graph.create_node(NodeKind::Source, 1).unwrap();
    let stereo = graph.create_node(NodeKind::Source, 2).unwrap();
    let strict = graph.create_node(NodeKind::Gain, 2).unwrap();

    // Any nonzero width feeds the same port; the declared nominal is a
    // reference, not a connection limit.
    let edge = graph
        .connect(output(&graph, mono), sidechain, Default::default())
        .unwrap();
    graph.disconnect(edge).unwrap();
    graph
        .connect(output(&graph, stereo), sidechain, Default::default())
        .unwrap();

    // A wired sidechain input is occupied for checks and connects alike.
    assert_eq!(
        graph.can_connect(output(&graph, mono), sidechain),
        Err(GraphError::InputAlreadyConnected)
    );
    assert_eq!(
        graph.connect(output(&graph, mono), sidechain, Default::default()),
        Err(GraphError::InputAlreadyConnected)
    );
    // The main input next to the sidechain stays strictly exact-width.
    assert_eq!(
        graph.can_connect(output(&graph, mono), input(&graph, strict)),
        Err(GraphError::ChannelMismatch)
    );
    graph.validate().unwrap();
}

#[test]
fn plugin_sidechain_edges_follow_the_cycle_rule() {
    let mut graph = LogicalGraph::new();
    let plugin = graph.create_node(NodeKind::Plugin, 2).unwrap();
    graph.sync_plugin_ports(plugin, 2, &[2]).unwrap();
    let sidechain = graph.get_node(plugin).unwrap().inputs()[1].id();
    let source = graph.create_node(NodeKind::Source, 2).unwrap();
    let downstream = graph.create_node(NodeKind::Gain, 2).unwrap();
    let branch = graph.create_node(NodeKind::Source, 1).unwrap();
    graph
        .connect(
            output(&graph, source),
            input(&graph, plugin),
            Default::default(),
        )
        .unwrap();
    graph
        .connect(
            output(&graph, plugin),
            input(&graph, downstream),
            Default::default(),
        )
        .unwrap();
    // Feeding the plugin's sidechain from its own downstream closes a cycle.
    assert_eq!(
        graph.connect(output(&graph, downstream), sidechain, Default::default()),
        Err(GraphError::CycleDetected)
    );
    // A parallel branch may feed it freely.
    graph
        .connect(output(&graph, branch), sidechain, Default::default())
        .unwrap();
    graph.validate().unwrap();
}

/// Unit-layer name for the merged flex-width contract; the integration test
/// above owns the assertions (it also pins the port kinds).
#[test]
fn sidechain_inputs_accept_any_upstream_width_while_main_stays_exact() {
    plugin_sidechain_inputs_accept_flex_widths_under_the_common_rules();
}

/// Unit-layer name for the merged cycle-rule contract.
#[test]
fn sidechain_edges_participate_in_cycle_detection() {
    plugin_sidechain_edges_follow_the_cycle_rule();
}

#[test]
fn sync_plugin_ports_grows_and_shrinks_the_plugin_layout_atomically() {
    let mut graph = LogicalGraph::new();
    let plugin = graph.create_node(NodeKind::Plugin, 2).unwrap();
    let gone = graph.create_node(NodeKind::Source, 2).unwrap();
    graph.remove_node(gone).unwrap();
    let gain = graph.create_node(NodeKind::Gain, 2).unwrap();
    let before = graph.clone();
    assert_eq!(
        graph.sync_plugin_ports(gain, 2, &[1]),
        Err(GraphError::FixedPortLayout)
    );
    assert_eq!(
        graph.sync_plugin_ports(gone, 2, &[]),
        Err(GraphError::NodeNotFound)
    );
    assert_eq!(
        graph.sync_plugin_ports(plugin, 0, &[]),
        Err(GraphError::InvalidChannelCount)
    );
    assert_eq!(
        graph.sync_plugin_ports(plugin, 2, &[0]),
        Err(GraphError::InvalidChannelCount)
    );
    assert_eq!(graph, before, "every rejection leaves the graph untouched");

    graph.sync_plugin_ports(plugin, 2, &[1, 3]).unwrap();
    let node = graph.get_node(plugin).unwrap();
    assert_eq!(node.channels(), 2);
    assert_eq!(node.inputs().len(), 3);
    let main_in = node.inputs()[0].id();
    let main_out = node.outputs()[0].id();
    let side0 = node.inputs()[1].id();
    let side1 = node.inputs()[2].id();

    let source2 = graph.create_node(NodeKind::Source, 2).unwrap();
    let source1 = graph.create_node(NodeKind::Source, 1).unwrap();
    let source3 = graph.create_node(NodeKind::Source, 3).unwrap();
    let sink = graph.create_node(NodeKind::Sink, 2).unwrap();
    let edge_main = graph
        .connect(output(&graph, source2), main_in, Default::default())
        .unwrap();
    let edge_side0 = graph
        .connect(output(&graph, source1), side0, Default::default())
        .unwrap();
    let edge_side1 = graph
        .connect(output(&graph, source3), side1, Default::default())
        .unwrap();
    let edge_out = graph
        .connect(main_out, input(&graph, sink), Default::default())
        .unwrap();

    // Shrinking past the wired sidechain strands that route...
    let stranded = graph.clone();
    assert_eq!(
        graph.sync_plugin_ports(plugin, 2, &[7]),
        Err(GraphError::StrandedEdges)
    );
    assert_eq!(graph, stranded);
    // ...and widening the main pair strands the wired main routes.
    assert_eq!(
        graph.sync_plugin_ports(plugin, 4, &[7]),
        Err(GraphError::StrandedEdges)
    );
    assert_eq!(graph, stranded);

    // Disconnecting every stranded route frees the sync: the surviving
    // sidechain edge never blocks, identities carry over, and the removed
    // port's route is gone.
    graph.disconnect(edge_side1).unwrap();
    graph.disconnect(edge_main).unwrap();
    graph.disconnect(edge_out).unwrap();
    graph.sync_plugin_ports(plugin, 4, &[7]).unwrap();
    let node = graph.get_node(plugin).unwrap();
    assert_eq!(node.channels(), 4);
    assert_eq!(node.inputs().len(), 2);
    assert_eq!(node.inputs()[0].id(), main_in);
    assert_eq!(node.inputs()[1].id(), side0);
    assert_eq!(
        node.inputs()[1].constraint(),
        ChannelConstraint::Any { nominal: 7 }
    );
    assert_eq!(node.outputs()[0].id(), main_out);
    assert_eq!(graph.get_edge(edge_side0).unwrap().dst_port(), side0);
    assert_eq!(graph.edges().len(), 1);
    let before = graph.clone();
    graph.sync_plugin_ports(plugin, 4, &[7]).unwrap();
    assert_eq!(graph, before, "an identical sync is a no-op");

    // Rewired at the new width, the graph validates again.
    graph.set_node_channels(source2, 4).unwrap();
    graph.set_node_channels(sink, 4).unwrap();
    graph
        .connect(output(&graph, source2), main_in, Default::default())
        .unwrap();
    graph
        .connect(main_out, input(&graph, sink), Default::default())
        .unwrap();
    graph.validate().unwrap();
}
