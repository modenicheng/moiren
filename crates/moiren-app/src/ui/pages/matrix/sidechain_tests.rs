//! Pure-function evidence that the matrix presents every input port
//! (design 27): the grid's input columns and column headers, what names a
//! port beyond its node (route names and cell labels share it), and the
//! connection inspector's route names, against a plugin node that carries
//! sidechain inputs.

// Deliberately no `use super::*`: the pages prelude re-exports gpui's `test`
// attribute macro, so under that glob the plain `#[test]` below would expand
// into itself until the recursion limit. Import the unit under test by name.
use super::{InputMark, find_route, input_column_label, input_columns, input_suffix};
use moiren_core::graph::{LogicalGraph, NodeId, NodeKind, PortId, SendParams};

/// A Source upstream of a plugin whose layout carries two sidechain
/// inputs (design 27): the fixture the column and route-name guards are
/// evidenced against.
fn plugin_with_two_sidechains() -> (LogicalGraph, NodeId, PortId, PortId, PortId) {
    let mut graph = LogicalGraph::new();
    let source = graph.create_node(NodeKind::Source, 2).unwrap();
    let plugin = graph.create_node(NodeKind::Plugin, 2).unwrap();
    graph.sync_plugin_ports(plugin, 2, &[2, 1]).unwrap();
    let out = graph.get_node(source).unwrap().outputs()[0].id();
    let main_in = graph.get_node(plugin).unwrap().inputs()[0].id();
    let sidechain = graph.get_node(plugin).unwrap().inputs()[1].id();
    graph.connect(out, main_in, SendParams::default()).unwrap();
    graph
        .connect(out, sidechain, SendParams::default())
        .unwrap();
    (graph, plugin, out, main_in, sidechain)
}

#[test]
fn every_input_takes_a_column_and_marked_headers_keep_the_node_name() {
    let (graph, plugin, ..) = plugin_with_two_sidechains();
    let columns = input_columns(&graph);
    // The Source has no inputs; the plugin contributes all three of its
    // inputs in port order: the main input, then the two sidechain inputs,
    // each with a column of its own.
    assert_eq!(columns.len(), 3);
    let (node, index, port) = columns[0];
    assert_eq!(node.id(), plugin);
    assert_eq!(port.kind(), moiren_core::graph::PortKind::Main);
    assert_eq!(index, 0, "the header's in N counts main inputs only");
    let sidechains = &columns[1..];
    assert_eq!(sidechains.len(), 2);
    for (node, index, port) in sidechains {
        assert_eq!(node.id(), plugin);
        assert_eq!(port.kind(), moiren_core::graph::PortKind::Sidechain);
        assert_eq!(*index, 0, "a sidechain column carries no main index");
    }
    // Headers: a main input keeps the numbered caption; a sidechain-kind
    // input carries the node's name alone, its mark riding beside it as a
    // chip — whatever the classification.
    assert_eq!(
        input_column_label("plug", InputMark::Main, 0),
        "plug / in 1"
    );
    assert_eq!(input_column_label("plug", InputMark::Sidechain, 0), "plug");
    assert_eq!(input_column_label("plug", InputMark::Aux, 0), "plug");
}

#[test]
fn route_names_mark_sidechain_destinations_and_keep_input_suffixes() {
    let (graph, .., out, main_in, sidechain) = plugin_with_two_sidechains();
    // A sidechain destination resolves to the plugin now, and the route
    // name carries the mark suffix — SC where the input is a declared
    // sidechain…
    let (_, to, channels) = find_route(
        &graph,
        out,
        sidechain,
        |id| Some(format!("{id:?}")),
        |_, _| InputMark::Sidechain,
    )
    .unwrap();
    assert!(to.ends_with(" · SC"));
    assert_eq!(channels, 2);
    // … and AUX where the format leaves the extra input unconfirmed.
    let (_, to, _) = find_route(
        &graph,
        out,
        sidechain,
        |id| Some(format!("{id:?}")),
        |_, _| InputMark::Aux,
    )
    .unwrap();
    assert!(to.ends_with(" · AUX"));
    // The wired main input resolves with no suffix: the plugin has a
    // single main input.
    let (_, to, _) = find_route(
        &graph,
        out,
        main_in,
        |id| Some(format!("{id:?}")),
        |_, _| InputMark::Main,
    )
    .unwrap();
    assert!(!to.contains("input"));
    assert!(!to.ends_with(" · SC"));
    // A main input on a multi-main-input node keeps the "input N" suffix:
    // a Bus gets its inputs appended one by one.
    let mut graph = LogicalGraph::new();
    let source = graph.create_node(NodeKind::Source, 2).unwrap();
    let bus = graph.create_node(NodeKind::Bus, 2).unwrap();
    graph.add_input_port(bus, 2).unwrap();
    let second = graph.add_input_port(bus, 2).unwrap();
    let out = graph.get_node(source).unwrap().outputs()[0].id();
    let first = graph.get_node(bus).unwrap().inputs()[0].id();
    let (_, to, _) = find_route(
        &graph,
        out,
        first,
        |id| Some(format!("{id:?}")),
        |_, _| InputMark::Main,
    )
    .unwrap();
    assert!(to.ends_with(" · input 1"));
    let (_, to, _) = find_route(
        &graph,
        out,
        second,
        |id| Some(format!("{id:?}")),
        |_, _| InputMark::Main,
    )
    .unwrap();
    assert!(to.ends_with(" · input 2"));
}

#[test]
fn an_input_suffix_names_only_what_needs_naming() {
    let mut graph = LogicalGraph::new();
    let compressor = graph.create_node(NodeKind::Compressor, 2).unwrap();
    let gain = graph.create_node(NodeKind::Gain, 2).unwrap();
    let bus = graph.create_node(NodeKind::Bus, 2).unwrap();
    graph.add_input_port(bus, 2).unwrap();
    graph.add_input_port(bus, 2).unwrap();
    let sidechain = graph.get_node(compressor).unwrap().inputs()[1].id();
    let compressor = graph.get_node(compressor).unwrap();
    // A sidechain-kind input is named by its mark — SC where the layout
    // declares a sidechain…
    assert_eq!(
        input_suffix(compressor, sidechain, InputMark::Sidechain),
        Some(" · SC".to_string())
    );
    // … AUX where the format leaves the extra input unconfirmed.
    assert_eq!(
        input_suffix(compressor, sidechain, InputMark::Aux),
        Some(" · AUX".to_string())
    );
    // A lone main input needs no name beyond its node.
    let gain = graph.get_node(gain).unwrap();
    let gain_input = gain.inputs()[0].id();
    assert_eq!(input_suffix(gain, gain_input, InputMark::Main), None);
    // Main inputs on a multi-main-input node are named by their position.
    let bus = graph.get_node(bus).unwrap();
    let first = bus.inputs()[0].id();
    let second = bus.inputs()[1].id();
    assert_eq!(
        input_suffix(bus, first, InputMark::Main),
        Some(" · input 1".to_string())
    );
    assert_eq!(
        input_suffix(bus, second, InputMark::Main),
        Some(" · input 2".to_string())
    );
}
