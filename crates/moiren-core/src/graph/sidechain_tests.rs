use super::*;

fn in0(graph: &LogicalGraph, node: NodeId) -> PortId {
    graph.get_node(node).unwrap().inputs()[0].id()
}

fn out(graph: &LogicalGraph, node: NodeId) -> PortId {
    graph.get_node(node).unwrap().outputs()[0].id()
}

/// A sidechain input accepts any nonzero upstream width — its `nominal` is
/// declared reference, never a connection limit — while the main input next
/// to it stays strictly exact-width. `incoming_channels` reports what
/// actually feeds the port, and occupancy rules are unchanged.
#[test]
fn sidechain_inputs_accept_any_upstream_width_while_main_stays_exact() {
    let mut graph = LogicalGraph::new();
    let plugin = graph.create_node(NodeKind::Plugin, 1).unwrap();
    graph.sync_plugin_ports(plugin, 1, &[2]).unwrap();
    let node = graph.get_node(plugin).unwrap();
    assert_eq!(node.inputs().len(), 2);
    let main_in = node.inputs()[0].id();
    let sidechain = node.inputs()[1].id();
    assert_eq!(node.inputs()[0].constraint(), ChannelConstraint::Exact(1));
    assert_eq!(
        node.inputs()[1].constraint(),
        ChannelConstraint::Any { nominal: 2 }
    );

    let mono = graph.create_node(NodeKind::Source, 1).unwrap();
    let stereo = graph.create_node(NodeKind::Source, 2).unwrap();
    let strict = graph.create_node(NodeKind::Gain, 2).unwrap();

    let edge = graph
        .connect(out(&graph, mono), sidechain, SendParams::default())
        .unwrap();
    assert_eq!(graph.incoming_channels(sidechain), Some(1));
    graph.disconnect(edge).unwrap();
    graph
        .connect(out(&graph, stereo), sidechain, SendParams::default())
        .unwrap();
    assert_eq!(graph.incoming_channels(sidechain), Some(2));

    // A wired sidechain input is occupied like any other input port, for
    // checks and connects alike.
    assert_eq!(
        graph.can_connect(out(&graph, mono), sidechain),
        Err(GraphError::InputAlreadyConnected)
    );
    assert_eq!(
        graph.connect(out(&graph, mono), sidechain, SendParams::default()),
        Err(GraphError::InputAlreadyConnected)
    );
    // Main ports stay strict, next to a flexible sidechain or anywhere.
    assert_eq!(
        graph.can_connect(out(&graph, mono), in0(&graph, strict)),
        Err(GraphError::ChannelMismatch)
    );
    // The query is honest about unwired inputs, outputs, and unknowns.
    assert_eq!(graph.incoming_channels(main_in), None);
    assert_eq!(graph.incoming_channels(out(&graph, mono)), None);
    assert_eq!(graph.incoming_channels(PortId(u64::MAX)), None);
    graph.validate().unwrap();
}

/// Sidechain edges are edges: they close cycles like any other route, and a
/// parallel branch may feed them freely.
#[test]
fn sidechain_edges_participate_in_cycle_detection() {
    let mut graph = LogicalGraph::new();
    let plugin = graph.create_node(NodeKind::Plugin, 2).unwrap();
    graph.sync_plugin_ports(plugin, 2, &[2]).unwrap();
    let sidechain = graph.get_node(plugin).unwrap().inputs()[1].id();
    let source = graph.create_node(NodeKind::Source, 2).unwrap();
    let downstream = graph.create_node(NodeKind::Gain, 2).unwrap();
    let branch = graph.create_node(NodeKind::Source, 1).unwrap();
    graph
        .connect(
            out(&graph, source),
            in0(&graph, plugin),
            SendParams::default(),
        )
        .unwrap();
    graph
        .connect(
            out(&graph, plugin),
            in0(&graph, downstream),
            SendParams::default(),
        )
        .unwrap();

    assert_eq!(
        graph.connect(out(&graph, downstream), sidechain, SendParams::default()),
        Err(GraphError::CycleDetected)
    );
    graph
        .connect(out(&graph, branch), sidechain, SendParams::default())
        .unwrap();
    assert_eq!(graph.incoming_channels(sidechain), Some(1));
    graph.validate().unwrap();
}

/// `sync_plugin_ports` edits the plugin's port set in place: sidechain ports
/// appear after the untouched main pair, survivors keep their identities and
/// only move their nominal, surplus ports disappear, and repeating the same
/// declaration changes nothing at all — counters included.
#[test]
fn sync_plugin_ports_edits_the_layout_in_place() {
    let mut graph = LogicalGraph::new();
    let plugin = graph.create_node(NodeKind::Plugin, 2).unwrap();
    let main_in = graph.get_node(plugin).unwrap().inputs()[0].id();
    let main_out = graph.get_node(plugin).unwrap().outputs()[0].id();

    graph.sync_plugin_ports(plugin, 2, &[1, 3]).unwrap();
    let node = graph.get_node(plugin).unwrap();
    assert_eq!(node.channels(), 2);
    assert_eq!(node.inputs().len(), 3);
    assert_eq!(node.inputs()[0].id(), main_in);
    assert_eq!(node.outputs()[0].id(), main_out);
    let side0 = node.inputs()[1].id();
    let side1 = node.inputs()[2].id();
    assert_eq!(
        node.inputs()[1].constraint(),
        ChannelConstraint::Any { nominal: 1 }
    );
    assert_eq!(
        node.inputs()[2].constraint(),
        ChannelConstraint::Any { nominal: 3 }
    );

    // Wire every route: main in, main out, both sidechains.
    let source2 = graph.create_node(NodeKind::Source, 2).unwrap();
    let source1 = graph.create_node(NodeKind::Source, 1).unwrap();
    let source3 = graph.create_node(NodeKind::Source, 3).unwrap();
    let sink = graph.create_node(NodeKind::Sink, 2).unwrap();
    let edge_main = graph
        .connect(out(&graph, source2), main_in, SendParams::default())
        .unwrap();
    let edge_side0 = graph
        .connect(out(&graph, source1), side0, SendParams::default())
        .unwrap();
    let edge_side1 = graph
        .connect(out(&graph, source3), side1, SendParams::default())
        .unwrap();
    let edge_out = graph
        .connect(main_out, in0(&graph, sink), SendParams::default())
        .unwrap();

    // Shrinking past a wired sidechain port strands that route wholesale.
    let before = graph.clone();
    assert_eq!(
        graph.sync_plugin_ports(plugin, 2, &[7]),
        Err(GraphError::StrandedEdges)
    );
    assert_eq!(
        graph, before,
        "a stranded sync leaves every field untouched"
    );
    graph.disconnect(edge_side1).unwrap();
    graph.sync_plugin_ports(plugin, 2, &[7]).unwrap();
    let node = graph.get_node(plugin).unwrap();
    assert_eq!(node.inputs().len(), 2);
    assert_eq!(node.inputs()[0].id(), main_in);
    assert_eq!(
        node.inputs()[1].id(),
        side0,
        "the surviving sidechain keeps its identity"
    );
    assert_eq!(
        node.inputs()[1].constraint(),
        ChannelConstraint::Any { nominal: 7 }
    );
    assert_eq!(node.outputs()[0].id(), main_out);
    assert_eq!(graph.get_edge(edge_main).unwrap().dst_port(), main_in);
    assert_eq!(graph.get_edge(edge_side0).unwrap().dst_port(), side0);
    assert_eq!(graph.get_edge(edge_out).unwrap().src_port(), main_out);

    let before = graph.clone();
    graph.sync_plugin_ports(plugin, 2, &[7]).unwrap();
    assert_eq!(graph, before, "an identical sync is a no-op");
    graph.validate().unwrap();
}

/// A sync that would dangle any incident route — a main-width neighbor, or
/// an edge landing on a removed sidechain port — is rejected wholesale and
/// leaves the graph exactly as it was; disconnecting the stranded routes
/// frees it.
#[test]
fn sync_plugin_ports_rejects_wholesale_when_routes_would_dangle() {
    let mut graph = LogicalGraph::new();
    let plugin = graph.create_node(NodeKind::Plugin, 2).unwrap();
    graph.sync_plugin_ports(plugin, 2, &[1]).unwrap();
    let main_in = graph.get_node(plugin).unwrap().inputs()[0].id();
    let main_out = graph.get_node(plugin).unwrap().outputs()[0].id();
    let side0 = graph.get_node(plugin).unwrap().inputs()[1].id();
    let source = graph.create_node(NodeKind::Source, 2).unwrap();
    let sink = graph.create_node(NodeKind::Sink, 2).unwrap();
    let feeder = graph.create_node(NodeKind::Source, 1).unwrap();
    let edge_in = graph
        .connect(out(&graph, source), main_in, SendParams::default())
        .unwrap();
    let edge_out = graph
        .connect(main_out, in0(&graph, sink), SendParams::default())
        .unwrap();
    let edge_side = graph
        .connect(out(&graph, feeder), side0, SendParams::default())
        .unwrap();

    // (a) Widening the main pair strands the wired main input...
    let before = graph.clone();
    assert_eq!(
        graph.sync_plugin_ports(plugin, 4, &[1]),
        Err(GraphError::StrandedEdges)
    );
    assert_eq!(graph, before);
    // ...and, on its own, the wired main output.
    graph.disconnect(edge_in).unwrap();
    let after_input_fix = graph.clone();
    assert_eq!(
        graph.sync_plugin_ports(plugin, 4, &[1]),
        Err(GraphError::StrandedEdges)
    );
    assert_eq!(graph, after_input_fix);

    // The sidechain edge never blocks; without the main routes the whole
    // sync applies, identities and surviving edges included.
    graph.disconnect(edge_out).unwrap();
    graph.sync_plugin_ports(plugin, 4, &[1]).unwrap();
    let node = graph.get_node(plugin).unwrap();
    assert_eq!(node.channels(), 4);
    assert_eq!(node.inputs()[0].id(), main_in);
    assert_eq!(node.outputs()[0].id(), main_out);
    assert_eq!(node.inputs()[1].id(), side0);
    assert_eq!(
        node.inputs()[1].constraint(),
        ChannelConstraint::Any { nominal: 1 }
    );
    assert_eq!(graph.get_edge(edge_side).unwrap().dst_port(), side0);
    graph.set_node_channels(source, 4).unwrap();
    graph.set_node_channels(sink, 4).unwrap();
    graph
        .connect(out(&graph, source), main_in, SendParams::default())
        .unwrap();
    graph
        .connect(main_out, in0(&graph, sink), SendParams::default())
        .unwrap();
    graph.validate().unwrap();
}

/// Argument validation runs before anything else and every rejection leaves
/// the graph untouched: kind, existence, channel rules, the engine port
/// index budget, and port ID capacity.
#[test]
fn sync_plugin_ports_validates_arguments_without_mutating() {
    let mut graph = LogicalGraph::new();
    let gain = graph.create_node(NodeKind::Gain, 2).unwrap();
    let plugin = graph.create_node(NodeKind::Plugin, 2).unwrap();
    let gone = graph.create_node(NodeKind::Source, 2).unwrap();
    graph.remove_node(gone).unwrap();
    let before = graph.clone();
    assert_eq!(
        graph.sync_plugin_ports(gain, 2, &[]),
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
    assert_eq!(
        graph.sync_plugin_ports(plugin, 2, &[1, 0, 2]),
        Err(GraphError::InvalidChannelCount)
    );
    // One main input plus the sidechains must fit the engine port index
    // space, so the sidechain budget is one port short of its maximum.
    assert_eq!(
        graph.sync_plugin_ports(plugin, 2, &[1; MAX_INPUT_PORTS]),
        Err(GraphError::TooManyPorts)
    );
    assert_eq!(graph, before);

    // Port IDs are reserved up front, so exhaustion rejects before mutating.
    graph.counts.port = u64::MAX;
    let before = graph.clone();
    assert_eq!(
        graph.sync_plugin_ports(plugin, 2, &[1]),
        Err(GraphError::TooManyPorts)
    );
    assert_eq!(graph, before);
}

/// Resizing a plugin ignores sidechain edges entirely — they accept any
/// nonzero width — and leaves the plugin-declared sidechain nominals alone.
#[test]
fn set_node_channels_ignores_sidechain_edges_and_keeps_plugin_nominals() {
    let mut graph = LogicalGraph::new();
    let plugin = graph.create_node(NodeKind::Plugin, 2).unwrap();
    graph.sync_plugin_ports(plugin, 2, &[1, 3]).unwrap();
    let main_in = graph.get_node(plugin).unwrap().inputs()[0].id();
    let main_out = graph.get_node(plugin).unwrap().outputs()[0].id();
    let side0 = graph.get_node(plugin).unwrap().inputs()[1].id();
    let side1 = graph.get_node(plugin).unwrap().inputs()[2].id();
    let source2 = graph.create_node(NodeKind::Source, 2).unwrap();
    let source1 = graph.create_node(NodeKind::Source, 1).unwrap();
    let source3 = graph.create_node(NodeKind::Source, 3).unwrap();
    let sink = graph.create_node(NodeKind::Sink, 2).unwrap();
    let edge_main = graph
        .connect(out(&graph, source2), main_in, SendParams::default())
        .unwrap();
    let edge_out = graph
        .connect(main_out, in0(&graph, sink), SendParams::default())
        .unwrap();
    let edge_side0 = graph
        .connect(out(&graph, source1), side0, SendParams::default())
        .unwrap();
    let edge_side1 = graph
        .connect(out(&graph, source3), side1, SendParams::default())
        .unwrap();

    // Main routes dangle at the new width; sidechain routes never do.
    let before = graph.clone();
    assert_eq!(
        graph.set_node_channels(plugin, 4),
        Err(GraphError::StrandedEdges)
    );
    assert_eq!(graph, before);
    graph.disconnect(edge_main).unwrap();
    graph.disconnect(edge_out).unwrap();
    graph.set_node_channels(plugin, 4).unwrap();
    let node = graph.get_node(plugin).unwrap();
    assert_eq!(node.channels(), 4);
    assert_eq!(node.inputs()[0].id(), main_in);
    assert_eq!(node.inputs()[0].constraint(), ChannelConstraint::Exact(4));
    assert_eq!(node.outputs()[0].constraint(), ChannelConstraint::Exact(4));
    assert_eq!(node.inputs()[1].id(), side0);
    assert_eq!(
        node.inputs()[1].constraint(),
        ChannelConstraint::Any { nominal: 1 }
    );
    assert_eq!(node.inputs()[2].id(), side1);
    assert_eq!(
        node.inputs()[2].constraint(),
        ChannelConstraint::Any { nominal: 3 }
    );
    assert_eq!(graph.get_edge(edge_side0).unwrap().dst_port(), side0);
    assert_eq!(graph.get_edge(edge_side1).unwrap().dst_port(), side1);
    graph.validate().unwrap();
}

/// No public API adds a sidechain port to a kind whose declared layout has
/// none (Gain here; the builtin dynamics kinds and plugins carry theirs by
/// declaration); this contract is about what `set_node_channels` does when
/// it meets one, so the state is built at field level like the corruption
/// test in `tests`.
#[test]
fn non_plugin_sidechain_nominal_follows_the_strip_width() {
    let mut graph = LogicalGraph::new();
    let gain = graph.create_node(NodeKind::Gain, 2).unwrap();
    graph.nodes[0].inputs.push(Port {
        id: PortId(10_000),
        role: PortRole::Input,
        kind: PortKind::Sidechain,
        constraint: ChannelConstraint::Any { nominal: 2 },
    });
    let side = PortId(10_000);
    let source1 = graph.create_node(NodeKind::Source, 1).unwrap();
    graph
        .connect(out(&graph, source1), side, SendParams::default())
        .unwrap();

    // The sidechain edge does not strand the resize...
    graph.set_node_channels(gain, 4).unwrap();
    let node = graph.get_node(gain).unwrap();
    assert_eq!(node.channels(), 4);
    assert_eq!(node.inputs()[0].constraint(), ChannelConstraint::Exact(4));
    assert_eq!(node.outputs()[0].constraint(), ChannelConstraint::Exact(4));
    // ...and the non-plugin sidechain nominal follows the strip.
    assert_eq!(node.inputs()[1].id(), side);
    assert_eq!(
        node.inputs()[1].constraint(),
        ChannelConstraint::Any { nominal: 4 }
    );
    assert_eq!(graph.get_port(side).unwrap().channels(), 4);
}

/// `validate` checks the plugin's structural contract instead of a fixed
/// layout: one exact-width main input, sidechain inputs with nonzero
/// nominals after it, and the layout's exact output pair.
#[test]
fn validate_enforces_the_plugin_structural_contract() {
    let mut graph = LogicalGraph::new();
    let plugin = graph.create_node(NodeKind::Plugin, 2).unwrap();
    graph.sync_plugin_ports(plugin, 2, &[1, 2]).unwrap();
    graph.validate().unwrap();

    let clean = graph.clone();
    // The main input must carry the node's exact width.
    graph.nodes[0].inputs[0].constraint = ChannelConstraint::Exact(6);
    assert_eq!(graph.validate(), Err(GraphError::InvalidNodeLayout));
    graph = clean.clone();
    // A sidechain slot must stay a flexible sidechain port.
    graph.nodes[0].inputs[1].kind = PortKind::Main;
    graph.nodes[0].inputs[1].constraint = ChannelConstraint::Exact(2);
    assert_eq!(graph.validate(), Err(GraphError::InvalidNodeLayout));
    graph = clean.clone();
    // A zero reference width is not declarable.
    graph.nodes[0].inputs[1].constraint = ChannelConstraint::Any { nominal: 0 };
    assert_eq!(graph.validate(), Err(GraphError::InvalidNodeLayout));
    graph = clean.clone();
    graph.nodes[0].inputs[2].constraint = ChannelConstraint::Exact(1);
    assert_eq!(graph.validate(), Err(GraphError::InvalidNodeLayout));
    graph = clean.clone();
    // Outputs remain the layout's exact pair.
    graph.nodes[0].outputs[0].constraint = ChannelConstraint::Exact(1);
    assert_eq!(graph.validate(), Err(GraphError::InvalidNodeLayout));
    graph = clean;
    assert_eq!(graph.validate(), Ok(()));
}
