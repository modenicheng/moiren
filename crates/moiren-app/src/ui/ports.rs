//! Which node inputs the mixer, the matrix and the node inspector still
//! treat as ordinary inputs (design 27).

use moiren_core::graph::{Edge, LogicalGraph, Node, NodeId, Port, PortId, PortKind};

/// The inputs the pages that still hide sidechains show, count, and
/// hit-test as ordinary inputs. `Sidechain` inputs are real ports of the
/// candidate graph — they may carry edges. The graph canvas already
/// enumerates them and is not a client of this module; these pages do not
/// yet: hiding a port never edits the graph.
pub(crate) fn main_inputs(node: &Node) -> impl Iterator<Item = &Port> {
    node.inputs()
        .iter()
        .filter(|port| port.kind() == PortKind::Main)
}

/// How many ordinary inputs `node` has: the mixer's input cap and the
/// matrix's and the inspector's port lists come from here. The graph canvas
/// counts every input itself.
pub(crate) fn main_input_count(node: &Node) -> usize {
    main_inputs(node).count()
}

/// The node's incoming edges that land on ordinary inputs. An edge into a
/// `Sidechain` input is real in the candidate graph; the pages reading
/// these helpers neither show it nor offer to change it (the canvas does).
pub(crate) fn main_in_edges(graph: &LogicalGraph, node: NodeId) -> impl Iterator<Item = &Edge> {
    graph.edges().iter().filter(move |edge| {
        edge.dst() == node
            && graph
                .get_port(edge.dst_port())
                .is_ok_and(|port| port.kind() == PortKind::Main)
    })
}

/// Where `port` sits among the node's ordinary inputs, zero-based; `None`
/// when it is not one of them (a sidechain input, or another node's port).
pub(crate) fn main_input_index(node: &Node, port: PortId) -> Option<usize> {
    main_inputs(node).position(|input| input.id() == port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use moiren_core::graph::LogicalGraph;

    #[test]
    fn every_input_of_a_builtin_node_counts() {
        let mut graph = LogicalGraph::new();
        let gain = graph
            .create_node(moiren_core::graph::NodeKind::Gain, 2)
            .unwrap();
        let node = graph.get_node(gain).unwrap();
        assert_eq!(main_input_count(node), node.inputs().len());
        assert!(main_inputs(node).all(|port| port.kind() == PortKind::Main));
    }

    #[test]
    fn sidechain_inputs_are_not_ordinary_inputs() {
        let mut graph = LogicalGraph::new();
        let plugin = graph
            .create_node(moiren_core::graph::NodeKind::Plugin, 2)
            .unwrap();
        graph.sync_plugin_ports(plugin, 2, &[2, 1]).unwrap();
        let node = graph.get_node(plugin).unwrap();
        assert_eq!(node.inputs().len(), 3, "main input plus two sidechains");
        let mains: Vec<_> = main_inputs(node).collect();
        assert_eq!(mains.len(), 1);
        assert_eq!(main_input_count(node), 1);
        assert_eq!(mains[0].kind(), PortKind::Main);
        assert_eq!(mains[0].id(), node.inputs()[0].id());
    }

    #[test]
    fn main_in_edges_only_sees_edges_on_ordinary_inputs() {
        let mut graph = LogicalGraph::new();
        let source = graph
            .create_node(moiren_core::graph::NodeKind::Source, 2)
            .unwrap();
        let plugin = graph
            .create_node(moiren_core::graph::NodeKind::Plugin, 2)
            .unwrap();
        graph.sync_plugin_ports(plugin, 2, &[2, 1]).unwrap();
        let out = graph.get_node(source).unwrap().outputs()[0].id();
        let inputs = graph.get_node(plugin).unwrap().inputs();
        let main_in = inputs[0].id();
        let sidechain = inputs[1].id();
        graph
            .connect(out, main_in, moiren_core::graph::SendParams::default())
            .unwrap();
        graph
            .connect(out, sidechain, moiren_core::graph::SendParams::default())
            .unwrap();
        let landed: Vec<_> = main_in_edges(&graph, plugin).collect();
        assert_eq!(landed.len(), 1, "the sidechain edge stays invisible");
        assert_eq!(landed[0].dst_port(), main_in);
        // The upstream node — no input ports at all — sees none of its own
        // outgoing edges as inputs.
        assert!(main_in_edges(&graph, source).next().is_none());
    }

    #[test]
    fn main_input_index_locates_ordinary_inputs_only() {
        let mut graph = LogicalGraph::new();
        let plugin = graph
            .create_node(moiren_core::graph::NodeKind::Plugin, 2)
            .unwrap();
        graph.sync_plugin_ports(plugin, 2, &[2, 1]).unwrap();
        let node = graph.get_node(plugin).unwrap();
        assert_eq!(main_input_index(node, node.inputs()[0].id()), Some(0));
        assert_eq!(main_input_index(node, node.inputs()[1].id()), None);
    }
}
