//! Pure-function evidence that the matrix presents every input port
//! (design 27): the grid's input columns and column headers, and the
//! connection inspector's route names, against a plugin node that carries
//! sidechain inputs.

// Deliberately no `use super::*`: the pages prelude re-exports gpui's `test`
// attribute macro, so under that glob the plain `#[test]` below would expand
// into itself until the recursion limit. Import the unit under test by name.
use super::{find_route, input_column_label, input_columns};
use moiren_core::graph::{LogicalGraph, NodeId, NodeKind, PortId, PortKind, SendParams};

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
fn every_input_takes_a_column_and_sidechain_headers_carry_the_sc_mark() {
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
    // Headers: the main input keeps the numbered caption, a sidechain
    // column carries the SC mark instead.
    assert_eq!(input_column_label("plug", PortKind::Main, 0), "plug / in 1");
    assert_eq!(
        input_column_label("plug", PortKind::Sidechain, 0),
        "plug · SC"
    );
}

#[test]
fn route_names_mark_sidechain_destinations_and_keep_input_suffixes() {
    let (graph, .., out, main_in, sidechain) = plugin_with_two_sidechains();
    // A sidechain destination resolves to the plugin now, and the route
    // name carries the SC suffix.
    let (_, to, channels) =
        find_route(&graph, out, sidechain, |id| Some(format!("{id:?}"))).unwrap();
    assert!(to.ends_with(" · SC"));
    assert_eq!(channels, 2);
    // The wired main input resolves with no suffix: the plugin has a
    // single main input.
    let (_, to, _) = find_route(&graph, out, main_in, |id| Some(format!("{id:?}"))).unwrap();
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
    let (_, to, _) = find_route(&graph, out, first, |id| Some(format!("{id:?}"))).unwrap();
    assert!(to.ends_with(" · input 1"));
    let (_, to, _) = find_route(&graph, out, second, |id| Some(format!("{id:?}"))).unwrap();
    assert!(to.ends_with(" · input 2"));
}
