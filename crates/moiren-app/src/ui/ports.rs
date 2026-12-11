//! Which node inputs the UI treats as ordinary inputs (design 27).

use moiren_core::graph::{Node, Port, PortKind};

/// The inputs every page shows, counts, and hit-tests as ordinary inputs.
/// `Sidechain` inputs are real ports of the candidate graph — they may carry
/// edges — but no page enumerates them until the sidechain presentation
/// lands: hiding a port never edits the graph.
pub(crate) fn main_inputs(node: &Node) -> impl Iterator<Item = &Port> {
    node.inputs()
        .iter()
        .filter(|port| port.kind() == PortKind::Main)
}

/// How many ordinary inputs `node` has; every input count in the UI derives
/// from this one.
pub(crate) fn main_input_count(node: &Node) -> usize {
    main_inputs(node).count()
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
}
