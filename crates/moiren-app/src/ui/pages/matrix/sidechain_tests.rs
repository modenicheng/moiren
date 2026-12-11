//! Pure-function evidence that the matrix only treats main inputs as
//! ordinary inputs (design 27): the grid's input columns and the connection
//! inspector's route names against a plugin node that carries sidechain
//! inputs.

// Deliberately no `use super::*`: the pages prelude re-exports gpui's `test`
// attribute macro, so under that glob the plain `#[test]` below would expand
// into itself until the recursion limit. Import the unit under test by name.
use super::{find_route, input_columns};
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
fn a_sidechain_input_takes_no_column() {
    let (graph, plugin, ..) = plugin_with_two_sidechains();
    let columns = input_columns(&graph);
    // The Source has no inputs at all, and the plugin's two sidechain
    // inputs take no column: its main input is the grid's only one.
    assert_eq!(columns.len(), 1);
    let (node, index, port) = columns[0];
    assert_eq!(node.id(), plugin);
    assert_eq!(index, 0, "the column counts ordinary inputs only");
    assert_eq!(port.kind(), moiren_core::graph::PortKind::Main);
}

#[test]
fn route_names_skip_hidden_ports_and_suffixless_single_inputs() {
    let (graph, .., out, main_in, sidechain) = plugin_with_two_sidechains();
    // A port id on the hidden sidechain input belongs to no node this
    // page shows: the route resolves to nothing and the inspector shows
    // its empty state.
    assert_eq!(find_route(&graph, out, sidechain, |_| None), None);
    // The wired main input resolves with no "input N" suffix: to this
    // page the plugin is an ordinary single-input node.
    let (_, to, channels) = find_route(&graph, out, main_in, |id| Some(format!("{id:?}"))).unwrap();
    assert!(!to.contains("input"));
    assert_eq!(channels, 2);
}
