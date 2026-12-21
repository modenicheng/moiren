use super::*;

#[test]
fn id_exhaustion_is_atomic_for_nodes_ports_and_edges() {
    let mut graph = LogicalGraph::new();
    graph.counts.node = u64::MAX;
    let before = graph.clone();
    assert_eq!(
        graph.create_node(NodeKind::Source, 2),
        Err(GraphError::TooManyNodes)
    );
    assert_eq!(graph, before);

    graph.counts.node = 0;
    graph.counts.port = u64::MAX - 1;
    let before = graph.clone();
    assert_eq!(
        graph.create_node(NodeKind::Gain, 2),
        Err(GraphError::TooManyPorts)
    );
    assert_eq!(graph, before);
    let bus = graph.create_node(NodeKind::Bus, 2).unwrap();
    let before = graph.clone();
    assert_eq!(graph.add_input_port(bus, 2), Err(GraphError::TooManyPorts));
    assert_eq!(graph, before);

    let mut graph = LogicalGraph::new();
    let src = graph.create_node(NodeKind::Source, 2).unwrap();
    let bus = graph.create_node(NodeKind::Bus, 2).unwrap();
    let src_port = graph.get_node(src).unwrap().outputs()[0].id();
    let dst_port = graph.add_input_port(bus, 2).unwrap();
    graph.counts.edge = u64::MAX;
    let before = graph.clone();
    assert_eq!(
        graph.connect(src_port, dst_port, SendParams::default()),
        Err(GraphError::TooManyEdges)
    );
    assert_eq!(graph, before);
    assert_eq!(
        edit::connect_to_new_bus_input(&mut graph, src_port, bus, SendParams::default()),
        Err(GraphError::TooManyEdges)
    );
    assert_eq!(graph.nodes, before.nodes);
    assert_eq!(graph.edges, before.edges);
    graph.validate().unwrap();
}

#[test]
fn connect_rejections_preserve_graph_state_across_every_rule() {
    let mut graph = LogicalGraph::new();
    let first = graph.create_node(NodeKind::Gain, 1).unwrap();
    let second = graph.create_node(NodeKind::Gain, 1).unwrap();
    let stereo = graph.create_node(NodeKind::Gain, 2).unwrap();
    let first_input = graph.get_node(first).unwrap().inputs()[0].id();
    let first_output = graph.get_node(first).unwrap().outputs()[0].id();
    let second_input = graph.get_node(second).unwrap().inputs()[0].id();
    let second_output = graph.get_node(second).unwrap().outputs()[0].id();
    let stereo_input = graph.get_node(stereo).unwrap().inputs()[0].id();
    graph
        .connect(first_output, second_input, SendParams::default())
        .unwrap();
    for (output, input, params, error) in [
        (
            second_input,
            first_output,
            SendParams::default(),
            GraphError::PortDirectionMismatch,
        ),
        (
            first_output,
            second_input,
            SendParams::default(),
            GraphError::InputAlreadyConnected,
        ),
        (
            second_output,
            first_input,
            SendParams::default(),
            GraphError::CycleDetected,
        ),
        (
            first_output,
            stereo_input,
            SendParams::default(),
            GraphError::ChannelMismatch,
        ),
        (
            second_output,
            first_input,
            SendParams {
                gain: f64::NAN,
                ..Default::default()
            },
            GraphError::InvalidSendParameters,
        ),
        (
            PortId(u64::MAX),
            first_input,
            SendParams::default(),
            GraphError::PortNotFound,
        ),
    ] {
        let original = graph.clone();
        assert_eq!(graph.connect(output, input, params), Err(error));
        assert_eq!(graph, original);
    }
    let source = graph.create_node(NodeKind::Source, 1).unwrap();
    let output = graph.get_node(source).unwrap().outputs()[0].id();
    assert!(
        graph
            .connect(output, first_input, SendParams::default())
            .is_ok()
    );
}

#[test]
fn bus_input_count_fits_engine_port_indices() {
    // The u16 boundary fill itself is covered by the native suite; Miri still
    // checks dynamic add/remove/reuse, just without 65k live port records.
    const FILLED: usize = if cfg!(miri) { 256 } else { MAX_INPUT_PORTS };
    let mut graph = LogicalGraph::new();
    let bus = graph.create_node(NodeKind::Bus, 1).unwrap();
    for _ in 0..FILLED {
        graph.add_input_port(bus, 1).unwrap();
    }
    if FILLED == MAX_INPUT_PORTS {
        let before = graph.clone();
        assert_eq!(graph.add_input_port(bus, 1), Err(GraphError::TooManyPorts));
        assert_eq!(graph, before);
    }
    let first = graph.get_node(bus).unwrap().inputs()[0].id();
    graph.remove_input_port(bus, first).unwrap();
    graph.add_input_port(bus, 1).unwrap();
    graph.validate().unwrap();
}

#[test]
fn validation_detects_corrupt_layout_and_cycle_at_the_compiler_boundary() {
    let mut graph = LogicalGraph::new();
    let node = graph.create_node(NodeKind::Gain, 2).unwrap();
    let clean = graph.clone();
    graph.nodes[0].inputs[0].constraint = ChannelConstraint::Exact(1);
    assert_eq!(graph.validate(), Err(GraphError::InvalidNodeLayout));
    graph = clean;
    graph.edges.push(Edge {
        id: EdgeId(0),
        src: node,
        dst: node,
        src_port: graph.nodes[0].outputs[0].id,
        dst_port: graph.nodes[0].inputs[0].id,
        params: SendParams::default(),
    });
    assert_eq!(graph.validate(), Err(GraphError::CycleDetected));
}

/// Resizing a width-mirroring node rewrites its ports in place: identities
/// survive, edges compatible with the new width keep flowing, and the next
/// validate agrees. A wired node whose neighbors cannot follow is rejected
/// wholesale; disconnecting the stranded routes frees the resize.
#[test]
fn set_node_channels_resizes_ports_in_place_and_keeps_compatible_edges() {
    let mut graph = LogicalGraph::new();
    let source = graph.create_node(NodeKind::Source, 2).unwrap();
    let plugin = graph.create_node(NodeKind::Plugin, 2).unwrap();
    let sink = graph.create_node(NodeKind::Sink, 2).unwrap();
    let in_port = graph.get_node(plugin).unwrap().inputs()[0].id();
    let out_port = graph.get_node(plugin).unwrap().outputs()[0].id();
    let edge_in = graph
        .connect(
            graph.get_node(source).unwrap().outputs()[0].id(),
            in_port,
            SendParams::default(),
        )
        .unwrap();
    let edge_out = graph
        .connect(
            out_port,
            graph.get_node(sink).unwrap().inputs()[0].id(),
            SendParams::default(),
        )
        .unwrap();

    // Widening only works when every far side can follow: both neighbors
    // are 2ch here, so the whole resize is rejected and nothing moved.
    assert_eq!(
        graph.set_node_channels(plugin, 6),
        Err(GraphError::StrandedEdges)
    );
    assert_eq!(graph.get_node(plugin).unwrap().channels(), 2);
    assert_eq!(graph.validate(), Ok(()));

    // Disconnecting the stranded routes frees the resize; port identities
    // survive and the widened ports accept fresh equal-width wiring.
    graph.disconnect(edge_in).unwrap();
    graph.disconnect(edge_out).unwrap();
    graph.set_node_channels(plugin, 6).unwrap();
    assert_eq!(graph.get_node(plugin).unwrap().channels(), 6);
    assert_eq!(
        graph.get_node(plugin).unwrap().inputs()[0].id(),
        in_port,
        "port identities survive the resize"
    );
    assert_eq!(graph.get_node(plugin).unwrap().inputs()[0].channels(), 6);
    assert_eq!(graph.get_node(plugin).unwrap().outputs()[0].channels(), 6);
    graph.set_node_channels(source, 6).unwrap();
    graph.set_node_channels(sink, 6).unwrap();
    graph
        .connect(
            graph.get_node(source).unwrap().outputs()[0].id(),
            in_port,
            SendParams::default(),
        )
        .unwrap();
    graph
        .connect(
            out_port,
            graph.get_node(sink).unwrap().inputs()[0].id(),
            SendParams::default(),
        )
        .unwrap();
    graph.validate().unwrap();

    // Reconnected at the new width, everything flows again — and any real
    // resize strands its incident edges by the equal-width invariant (only
    // a no-op resize can keep one), so a wired node must be freed first.
    assert_eq!(
        graph.set_node_channels(plugin, 4),
        Err(GraphError::StrandedEdges)
    );
    graph.validate().unwrap();
}

/// The resize contract's boundaries: fixed-stream layouts are rejected,
/// kind width rules still hold, and the graph survives untouched.
#[test]
fn set_node_channels_rejects_non_mirroring_layouts_and_invalid_widths() {
    let mut graph = LogicalGraph::new();
    let split = graph.create_node(NodeKind::ChannelSplitter, 2).unwrap();
    let mapper = graph.create_channel_mapper(1, 2).expect("mapper");
    let pan = graph.create_node(NodeKind::Pan, 2).unwrap();
    let before = graph.clone();
    assert_eq!(
        graph.set_node_channels(split, 4),
        Err(GraphError::FixedPortLayout)
    );
    assert_eq!(
        graph.set_node_channels(mapper, 4),
        Err(GraphError::FixedPortLayout)
    );
    // Pan is fixed stereo by kind rule; zero is never a width.
    assert_eq!(
        graph.set_node_channels(pan, 4),
        Err(GraphError::InvalidChannelCount)
    );
    assert_eq!(
        graph.set_node_channels(pan, 0),
        Err(GraphError::InvalidChannelCount)
    );
    assert_eq!(
        graph.set_node_channels(NodeId(u64::MAX), 2),
        Err(GraphError::NodeNotFound)
    );
    assert_eq!(graph, before, "every rejection leaves the graph untouched");

    // Bus ports mirror the width, so the bus itself resizes.
    let bus = graph.create_node(NodeKind::Bus, 2).unwrap();
    graph.add_input_port(bus, 2).unwrap();
    graph.set_node_channels(bus, 4).unwrap();
    let bus_node = graph.get_node(bus).unwrap();
    assert!(
        bus_node
            .inputs()
            .iter()
            .chain(bus_node.outputs())
            .all(|port| port.channels() == 4)
    );
    graph.validate().unwrap();
}

/// Regression baseline for the declarative port layout: every kind's
/// default port set — count, kind, and width per port — plus its strip
/// width, pinned across channel counts. Sidechain work (design 27) extends
/// these layouts; any change here must be deliberate.
#[test]
fn every_kind_matches_its_declared_default_port_layout() {
    let kinds = [
        NodeKind::Source,
        NodeKind::Sink,
        NodeKind::Gain,
        NodeKind::Compressor,
        NodeKind::Eq,
        NodeKind::Gate,
        NodeKind::Ducker,
        NodeKind::Expander,
        NodeKind::Limiter,
        NodeKind::Delay,
        NodeKind::Bus,
        NodeKind::Pan,
        NodeKind::ChannelMapper,
        NodeKind::ChannelSplitter,
        NodeKind::Recorder,
        NodeKind::MediaPlaylist,
        NodeKind::Meter,
        NodeKind::SpectrumAnalyzer,
        NodeKind::Plugin,
    ];
    for kind in kinds {
        for channels in [1, 2, 6] {
            if kind.validate_channels(channels).is_err() {
                // Pan is stereo-only by kind rule: other widths are
                // rejected before any port exists.
                let mut graph = LogicalGraph::new();
                assert_eq!(
                    graph.create_node(kind, channels),
                    Err(GraphError::InvalidChannelCount)
                );
                continue;
            }
            let expected_inputs = match kind {
                // The file-backed playlist is a source: it publishes into the
                // graph through its single output and owns no input.
                NodeKind::Source | NodeKind::MediaPlaylist | NodeKind::Bus => Vec::new(),
                // The builtin dynamics nodes declare their sidechain input
                // after the main one; `channels()` reports its nominal.
                NodeKind::Compressor
                | NodeKind::Gate
                | NodeKind::Ducker
                | NodeKind::Expander
                | NodeKind::Limiter => {
                    vec![(PortKind::Main, channels), (PortKind::Sidechain, channels)]
                }
                _ => vec![(PortKind::Main, channels)],
            };
            let expected_outputs = match kind {
                NodeKind::Sink => Vec::new(),
                // One mono output per input channel.
                NodeKind::ChannelSplitter => vec![(PortKind::Main, 1); channels],
                _ => vec![(PortKind::Main, channels)],
            };
            let mut graph = LogicalGraph::new();
            let id = graph.create_node(kind, channels).unwrap();
            let node = graph.get_node(id).unwrap();
            let specs = |ports: &[Port]| {
                ports
                    .iter()
                    .map(|port| (port.kind(), port.channels()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                specs(node.inputs()),
                expected_inputs,
                "{kind:?} inputs at {channels} channels"
            );
            assert_eq!(
                specs(node.outputs()),
                expected_outputs,
                "{kind:?} outputs at {channels} channels"
            );
            // Strip width follows the first output; output-less kinds fall
            // back to the node's own channel count.
            let expected_strip = expected_outputs
                .first()
                .map_or(channels, |&(_, width)| width);
            assert_eq!(
                node.strip_channels(),
                expected_strip,
                "{kind:?} strip at {channels} channels"
            );
            graph.validate().unwrap();
        }
    }
}

/// `strip_channels` computes its width without building a `PortLayout`, so
/// it is a second fact maintained next to the first output declared there.
/// This pins the two equivalent for every kind across channel counts.
#[test]
fn strip_channels_matches_the_first_output_of_every_port_layout() {
    let kinds = [
        NodeKind::Source,
        NodeKind::Sink,
        NodeKind::Gain,
        NodeKind::Compressor,
        NodeKind::Eq,
        NodeKind::Gate,
        NodeKind::Ducker,
        NodeKind::Expander,
        NodeKind::Limiter,
        NodeKind::Delay,
        NodeKind::Bus,
        NodeKind::Pan,
        NodeKind::ChannelMapper,
        NodeKind::ChannelSplitter,
        NodeKind::Recorder,
        NodeKind::MediaPlaylist,
        NodeKind::Meter,
        NodeKind::SpectrumAnalyzer,
        NodeKind::Plugin,
    ];
    for kind in kinds {
        for channels in [0, 1, 2, 8] {
            assert_eq!(
                kind.strip_channels(channels),
                kind.port_layout(channels)
                    .outputs
                    .first()
                    .map_or(channels, |spec| spec.constraint.channels()),
                "{kind:?} strip at {channels} channels"
            );
        }
    }
}

/// Bus is the only kind with dynamic inputs; every appended input carries
/// the layout's appendable spec (a Main port pinned to the node width).
#[test]
fn bus_appends_inputs_carrying_the_declared_appendable_spec() {
    for channels in [1, 2, 6] {
        let mut graph = LogicalGraph::new();
        let bus = graph.create_node(NodeKind::Bus, channels).unwrap();
        let port = graph.add_input_port(bus, channels).unwrap();
        let added = graph.get_port(port).unwrap();
        assert_eq!(added.kind(), PortKind::Main);
        assert_eq!(added.constraint(), ChannelConstraint::Exact(channels));
        assert_eq!(added.channels(), channels);
        graph.validate().unwrap();
    }
}

/// The builtin dynamics nodes' declared layout, port by port (design 27):
/// a `Main` input pinned to the strip width, then a `Sidechain` input whose
/// `Any` constraint nominally follows it, and one exact-width main output.
#[test]
fn builtin_dynamics_declare_main_plus_sidechain_input_layouts() {
    for kind in [
        NodeKind::Compressor,
        NodeKind::Gate,
        NodeKind::Ducker,
        NodeKind::Expander,
        NodeKind::Limiter,
    ] {
        for channels in [1, 2, 6] {
            let mut graph = LogicalGraph::new();
            let id = graph.create_node(kind, channels).unwrap();
            let node = graph.get_node(id).unwrap();
            let inputs = node.inputs();
            assert_eq!(inputs.len(), 2, "{kind:?} at {channels} channels");
            assert_eq!(inputs[0].kind(), PortKind::Main);
            assert_eq!(inputs[0].constraint(), ChannelConstraint::Exact(channels));
            assert_eq!(inputs[1].kind(), PortKind::Sidechain);
            assert_eq!(
                inputs[1].constraint(),
                ChannelConstraint::Any { nominal: channels }
            );
            let outputs = node.outputs();
            assert_eq!(outputs.len(), 1, "{kind:?} at {channels} channels");
            assert_eq!(outputs[0].kind(), PortKind::Main);
            assert_eq!(outputs[0].constraint(), ChannelConstraint::Exact(channels));
            graph.validate().unwrap();
        }
    }
}

/// Resizing a dynamics node's strip follows its sidechain port: both input
/// ports keep their identities, the main input re-pins to the new width,
/// and the sidechain nominal follows the strip.
#[test]
fn set_node_channels_moves_the_dynamics_sidechain_nominal_in_place() {
    let mut graph = LogicalGraph::new();
    let compressor = graph.create_node(NodeKind::Compressor, 2).unwrap();
    let inputs = graph.get_node(compressor).unwrap().inputs();
    let (main, sidechain) = (inputs[0].id(), inputs[1].id());
    graph.set_node_channels(compressor, 6).unwrap();
    let inputs = graph.get_node(compressor).unwrap().inputs();
    assert_eq!(inputs.len(), 2);
    assert_eq!(inputs[0].id(), main, "port identities survive the resize");
    assert_eq!(inputs[1].id(), sidechain);
    assert_eq!(inputs[0].constraint(), ChannelConstraint::Exact(6));
    assert_eq!(
        inputs[1].constraint(),
        ChannelConstraint::Any { nominal: 6 }
    );
    graph.validate().unwrap();
}

/// The declared sidechain port is a real input: a route onto it closes a
/// cycle just like a main-input route, while a route from another node is
/// accepted by `connect` and passes validation — the flip makes the port
/// wireable.
#[test]
fn dynamics_sidechain_ports_reject_cycles_and_accept_cross_node_routes() {
    let mut graph = LogicalGraph::new();
    let gate = graph.create_node(NodeKind::Gate, 2).unwrap();
    let source = graph.create_node(NodeKind::Source, 2).unwrap();
    let gate_out = graph.get_node(gate).unwrap().outputs()[0].id();
    let sidechain = graph.get_node(gate).unwrap().inputs()[1].id();
    assert_eq!(
        graph.connect(gate_out, sidechain, SendParams::default()),
        Err(GraphError::CycleDetected),
        "a gate feeding its own sidechain closes a cycle"
    );
    let source_out = graph.get_node(source).unwrap().outputs()[0].id();
    graph
        .connect(source_out, sidechain, SendParams::default())
        .unwrap();
    let edge = graph.edges().last().unwrap();
    assert_eq!(
        edge.dst_port(),
        sidechain,
        "the route lands on the sidechain"
    );
    graph.validate().unwrap();
}

#[test]
fn media_playlist_prepares_one_output_without_inputs() {
    let mut graph = LogicalGraph::new();
    let node = graph.create_node(NodeKind::MediaPlaylist, 2).unwrap();
    let media = graph.get_node(node).unwrap();
    assert_eq!(media.kind(), NodeKind::MediaPlaylist);
    assert!(media.inputs().is_empty());
    assert_eq!(media.outputs().len(), 1);
    assert_eq!(media.outputs()[0].channels(), 2);
    assert_eq!(media.strip_channels(), 2);
    graph.validate().unwrap();
}

#[test]
fn media_playlist_output_routes_into_sinks_and_added_bus_inputs() {
    let mut graph = LogicalGraph::new();
    let media = graph.create_node(NodeKind::MediaPlaylist, 2).unwrap();
    let sink = graph.create_node(NodeKind::Sink, 2).unwrap();
    let bus = graph.create_node(NodeKind::Bus, 2).unwrap();
    let media_output = graph.get_node(media).unwrap().outputs()[0].id();
    let sink_input = graph.get_node(sink).unwrap().inputs()[0].id();
    graph
        .connect(media_output, sink_input, SendParams::default())
        .unwrap();
    let bus_input = graph.add_input_port(bus, 2).unwrap();
    graph
        .connect(media_output, bus_input, SendParams::default())
        .unwrap();
    graph.validate().unwrap();
    // Only Bus inputs can be added or removed independently; a playlist node
    // owns a fixed 0-input layout exactly like a Source.
    assert_eq!(
        graph.add_input_port(media, 2),
        Err(GraphError::FixedPortLayout)
    );
    graph.validate().unwrap();
}
