//! Port-kind helpers over the candidate graph's nodes (design 27).
//!
//! `Sidechain` inputs are real ports: the canvas connects them, the matrix
//! grids them, the mixer tags the edges that land on them and the node
//! inspector reports what is wired into them, each under the mark described
//! below. What still treats main inputs as the ordinary ones is the mixer's
//! bookkeeping — its `n/max` cap, free-slot check and add-input popup — plus
//! the numbered captions the matrix and the inspector keep for main inputs.
//! Hiding or showing a port never edits the graph.
//!
//! How a sidechain-kind input may be *called* is a second question
//! (design 27 R-8). Only something that declares one — a built-in node's
//! port layout, or a plugin bus whose reported role is `Sidechain` — earns
//! the `SC` term; a plugin bus the format leaves unconfirmed is presented
//! as `AUX`. [`input_mark`] is the one place that classification lives, so
//! every surface that names inputs reads it. Today only VST2 produces an
//! `Aux` input bus — it carries no bus semantics, so an extra input is
//! `Sidechain` only where its pin label says so; VST3 and CLAP record every
//! extra input bus as `Sidechain`.
//!
//! How a prospective connection is judged is a separate shared rule:
//! [`RouteVerdict`] and [`classify`] are the one owner of the verdict the
//! Matrix connection inspector and the mixer's input dropdown both show,
//! and [`RouteVerdict::reason`] is the one copy for their shared reasons.

use crate::service::{GraphSnapshot, PluginLibrary};
use gpui_kit::SharedString;
use moiren_core::graph::{
    Edge, GraphError, LogicalGraph, Node, NodeId, NodeKind, Port, PortId, PortKind,
};
use moiren_i18n::t;
use moiren_plugins::spec::PluginBusRole;

/// The node's main (ordinary) inputs. A `Sidechain` input is a real port
/// of the candidate graph — it may carry edges — but it is not an ordinary
/// input. The canvas, the matrix and the node inspector enumerate every
/// input themselves; the mixer's presentation still filters through here.
pub(crate) fn main_inputs(node: &Node) -> impl Iterator<Item = &Port> {
    node.inputs()
        .iter()
        .filter(|port| port.kind() == PortKind::Main)
}

/// How many ordinary inputs `node` has: the mixer's `n/max` cap and
/// free-slot check come from here, and the matrix's route names use the
/// count to keep the "input N" suffix to multi-main-input nodes. The graph
/// canvas counts every input itself.
pub(crate) fn main_input_count(node: &Node) -> usize {
    main_inputs(node).count()
}

/// The node's incoming edges that land on ordinary inputs. An edge into a
/// sidechain-kind input is real in the candidate graph — the mixer's
/// Inputs row finds those itself and only ever manages these: this is the
/// list behind its cap, its counts and its add-input popup.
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

/// Whether a send leaving `source` may be switched to a pre-fader tap. The
/// engine enforces one boundary at compile time (`compile_inner`'s
/// `UnsupportedTap` check): the source is a Gain node — whose input is the
/// tap — or carries a channel strip. The service binds a strip for every
/// node it prepares (`GraphPreparation::mixer_configs` covers the whole
/// candidate), so every node still in the candidate qualifies, which is
/// the assumption the mixer's PRE/POST button already makes for every send
/// row. A source that has left the candidate since the panel was painted
/// does not: there is no edit to offer against it, so the connection
/// inspector keeps the read-only value rather than a switch.
pub(crate) fn pre_fader_tap_supported(snapshot: &GraphSnapshot, source: NodeId) -> bool {
    snapshot.graph.get_node(source).is_ok()
}

/// How an input port presents itself (design 27 R-8). `Main` is an
/// ordinary input. A sidechain-kind port claims `SC` only where something
/// declares it one — a built-in node's port layout, or a plugin bus whose
/// reported role is `Sidechain`; a plugin bus the format leaves
/// unconfirmed (VST2 has no bus semantics) is `Aux`: it wires and carries
/// audio exactly like a sidechain input, it just is not called one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InputMark {
    Main,
    Sidechain,
    Aux,
}

impl InputMark {
    /// The port's term, or `None` where none applies (a main input, an
    /// output). `SC` and `AUX` stay English on purpose.
    pub(crate) fn term(self) -> Option<&'static str> {
        match self {
            Self::Main => None,
            Self::Sidechain => Some("SC"),
            Self::Aux => Some("AUX"),
        }
    }
}

/// The mark of `node`'s input port `port` (design 27 R-8). Nothing
/// resolved is the least claim: a port that is not one of the node's
/// inputs reads `Main`, a plugin without a resolvable assignment or
/// library entry reads `Aux`. A plugin's extra inputs line up with its
/// descriptor's `aux_inputs` in declaration order — except between a
/// library swap and the node's next rebind, where a port is read against a
/// descriptor it was not built from (the window the width adaptation
/// already has).
pub(crate) fn input_mark(
    graph: &GraphSnapshot,
    plugins: &PluginLibrary,
    node: NodeId,
    port: PortId,
) -> InputMark {
    // Least claim first: an unknown node, or a port outside its inputs
    // (an output, another node's port), is no sidechain input at all.
    let Some(logical) = graph.graph.get_node(node).ok() else {
        return InputMark::Main;
    };
    let Some((index, kind)) = logical
        .inputs()
        .iter()
        .enumerate()
        .find(|(_, input)| input.id() == port)
        .map(|(index, input)| (index, input.kind()))
    else {
        return InputMark::Main;
    };
    if kind != PortKind::Sidechain {
        return InputMark::Main;
    }
    // A built-in node's port layout is the declaration itself: the
    // dynamics kinds carry a dedicated sidechain input by construction.
    if logical.kind() != NodeKind::Plugin {
        return InputMark::Sidechain;
    }
    // On a plugin the descriptor is the only voice that may claim `SC`;
    // without an assignment or a library entry there is none to consult.
    let Some(assignment) = graph.node(node).and_then(|state| state.plugin.as_ref()) else {
        return InputMark::Aux;
    };
    let Some(entry) = plugins.get(&assignment.id) else {
        return InputMark::Aux;
    };
    // Input 0 is the main input; the k-th extra input lines up with
    // `aux_inputs[k - 1]` in declaration order.
    let bus = index
        .checked_sub(1)
        .and_then(|slot| entry.descriptor.buses.aux_inputs.get(slot));
    match bus {
        Some(bus) if bus.role == PluginBusRole::Sidechain => InputMark::Sidechain,
        _ => InputMark::Aux,
    }
}

/// Why a prospective connection cannot be made, classified once for every
/// routing surface. [`LogicalGraph::can_connect`] answers what `connect`
/// would enforce; this enum gives the pages a shared vocabulary for the
/// refusal, and [`RouteVerdict::reason`] the copy they show for it.
///
/// [`Self::Full`] is not a graph error: only the mixer's input dropdown knows
/// that every ordinary input of its strip is already wired, so that surface
/// overlays it on top of [`classify`]'s verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RouteVerdict {
    Allowed,
    /// The output and the input belong to the same node.
    SelfRoute,
    /// The destination already listens to the source, directly or further
    /// down; wiring it would close a loop.
    Loop,
    /// The two ends carry different channel counts.
    Width {
        from: usize,
        to: usize,
    },
    /// Every ordinary input port of the node is wired (mixer-side overlay).
    Full,
    /// Anything else the graph refuses.
    Refused,
}

impl RouteVerdict {
    pub(crate) fn blocked(self) -> bool {
        !matches!(self, Self::Allowed)
    }

    /// The surface-independent refusal copy, `None` when the pair is allowed
    /// or the verdict has a surface-specific sentence instead ([`Self::Full`]
    /// has no graph error; the mixer supplies its cap through
    /// [`Self::mixer_reason`]). The connection inspector reads its reasons
    /// here, and the mixer dropdown falls back to them for every shared one.
    pub(crate) fn reason(self) -> Option<SharedString> {
        match self {
            Self::Allowed | Self::Full => None,
            Self::SelfRoute => Some(t!("A node cannot feed itself").into()),
            Self::Loop => Some(t!("This connection would create a feedback loop").into()),
            Self::Width { from, to } => Some(
                t!(
                    "Channel counts differ (%{from} → %{to})",
                    from = from,
                    to = to
                )
                .into(),
            ),
            Self::Refused => Some(t!("This connection is not possible").into()),
        }
    }

    /// The mixer input dropdown's tooltip for a blocked row. Two verdicts
    /// keep the dropdown's existing surface-specific sentence: its loop
    /// explanation names the strip the source already feeds, and its full
    /// row names the input cap. Every other blocked verdict is the shared
    /// [`Self::reason`] text.
    pub(crate) fn mixer_reason(self, cap: usize) -> Option<SharedString> {
        match self {
            Self::Full => Some(
                t!(
                    "Input limit reached (%{max}) — release one first",
                    max = cap
                )
                .into(),
            ),
            Self::Loop => Some(
                t!("Would close a feedback loop — this source already listens to the strip").into(),
            ),
            _ => self.reason(),
        }
    }
}

/// The verdict for `source` → `destination` against the complete graph,
/// without making the connection. Missing endpoints and a same-node pair are
/// classified before the graph's own `can_connect` check, so a self-route
/// names itself instead of the loop error `can_connect` reports for it.
pub(crate) fn classify(graph: &LogicalGraph, source: PortId, destination: PortId) -> RouteVerdict {
    let Some(src) = port_node(graph, source) else {
        return RouteVerdict::Refused;
    };
    let Some(dst) = port_node(graph, destination) else {
        return RouteVerdict::Refused;
    };
    if src == dst {
        return RouteVerdict::SelfRoute;
    }
    match graph.can_connect(source, destination) {
        Ok(()) => RouteVerdict::Allowed,
        Err(GraphError::CycleDetected) => RouteVerdict::Loop,
        Err(GraphError::ChannelMismatch) => RouteVerdict::Width {
            from: graph.get_port(source).map_or(0, |port| port.channels()),
            to: graph
                .get_port(destination)
                .map_or(0, |port| port.channels()),
        },
        Err(_) => RouteVerdict::Refused,
    }
}

fn port_node(graph: &LogicalGraph, port: PortId) -> Option<NodeId> {
    graph
        .nodes()
        .iter()
        .find(|node| {
            node.inputs()
                .iter()
                .chain(node.outputs().iter())
                .any(|wired| wired.id() == port)
        })
        .map(|node| node.id())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::test_support::plugin_with_roles;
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

    #[test]
    fn a_builtin_sidechain_input_is_declared_by_its_port_layout() {
        use crate::service::{GraphEdit, ServiceContext};
        use moiren_core::graph::NodeKind;
        let mut context = ServiceContext::default();
        context
            .graph
            .edit(GraphEdit::AddNode {
                kind: NodeKind::Compressor,
                channels: 2,
            })
            .unwrap();
        let snapshot = context.graph.snapshot();
        let node = snapshot.graph.nodes().last().unwrap().id();
        let inputs = snapshot.graph.get_node(node).unwrap().inputs();
        assert_eq!(inputs.len(), 2, "main input plus the declared sidechain");
        assert_eq!(
            input_mark(&snapshot, &context.plugins, node, inputs[0].id()),
            InputMark::Main
        );
        assert_eq!(
            input_mark(&snapshot, &context.plugins, node, inputs[1].id()),
            InputMark::Sidechain
        );
    }

    #[test]
    fn a_plugin_marks_its_extra_inputs_by_the_reported_bus_role() {
        let (context, node) = plugin_with_roles(&[PluginBusRole::Sidechain, PluginBusRole::Aux]);
        let snapshot = context.graph.snapshot();
        let inputs = snapshot.graph.get_node(node).unwrap().inputs();
        assert_eq!(inputs.len(), 3, "main input plus both declared buses");
        assert_eq!(
            input_mark(&snapshot, &context.plugins, node, inputs[0].id()),
            InputMark::Main
        );
        assert_eq!(
            input_mark(&snapshot, &context.plugins, node, inputs[1].id()),
            InputMark::Sidechain
        );
        assert_eq!(
            input_mark(&snapshot, &context.plugins, node, inputs[2].id()),
            InputMark::Aux
        );
    }

    #[test]
    fn an_unresolvable_plugin_input_reads_as_aux() {
        use crate::service::{GraphEdit, ServiceContext};
        use moiren_core::graph::NodeKind;
        let (mut context, node) =
            plugin_with_roles(&[PluginBusRole::Sidechain, PluginBusRole::Aux]);
        // Swap in an empty library: the ports stay, but nothing backs the
        // sidechain claim any more, so both extra inputs fall back to `Aux`.
        context.replace_plugins(crate::service::PluginLibrary::default());
        let snapshot = context.graph.snapshot();
        let inputs = snapshot.graph.get_node(node).unwrap().inputs();
        assert_eq!(inputs.len(), 3, "the ports survive the library swap");
        for port in inputs.iter().skip(1) {
            assert_eq!(
                input_mark(&snapshot, &context.plugins, node, port.id()),
                InputMark::Aux
            );
        }
        // A plugin node without an assignment at all: no descriptor to
        // consult, so its extra inputs read `Aux` too.
        let mut unassigned = ServiceContext::default();
        unassigned
            .graph
            .edit(GraphEdit::AddNode {
                kind: NodeKind::Plugin,
                channels: 2,
            })
            .unwrap();
        let mut snapshot = unassigned.graph.snapshot();
        let node = snapshot.graph.nodes().last().unwrap().id();
        snapshot.graph.sync_plugin_ports(node, 2, &[2, 2]).unwrap();
        let extra = snapshot.graph.get_node(node).unwrap().inputs()[1].id();
        assert_eq!(
            input_mark(&snapshot, &unassigned.plugins, node, extra),
            InputMark::Aux
        );
    }

    #[test]
    fn a_port_outside_the_node_s_inputs_reads_as_main() {
        let (context, node) = plugin_with_roles(&[PluginBusRole::Sidechain, PluginBusRole::Aux]);
        let snapshot = context.graph.snapshot();
        // The node's own output port is no input at all.
        let own_output = snapshot.graph.get_node(node).unwrap().outputs()[0].id();
        assert_eq!(
            input_mark(&snapshot, &context.plugins, node, own_output),
            InputMark::Main
        );
        // Another node's input, queried as if it belonged to `node`.
        let other = snapshot
            .graph
            .nodes()
            .iter()
            .find(|candidate| candidate.id() != node && !candidate.inputs().is_empty())
            .unwrap()
            .id();
        let other_input = snapshot.graph.get_node(other).unwrap().inputs()[0].id();
        assert_eq!(
            input_mark(&snapshot, &context.plugins, node, other_input),
            InputMark::Main
        );
    }

    #[test]
    fn the_roles_are_read_bus_by_bus_in_declaration_order() {
        // The same two roles the other way round: the classification reads
        // each bus's own role, not its position.
        let (context, node) = plugin_with_roles(&[PluginBusRole::Aux, PluginBusRole::Sidechain]);
        let snapshot = context.graph.snapshot();
        let inputs = snapshot.graph.get_node(node).unwrap().inputs();
        assert_eq!(
            input_mark(&snapshot, &context.plugins, node, inputs[1].id()),
            InputMark::Aux
        );
        assert_eq!(
            input_mark(&snapshot, &context.plugins, node, inputs[2].id()),
            InputMark::Sidechain
        );
    }

    #[test]
    fn an_input_beyond_the_declared_buses_reads_as_aux() {
        // A port the descriptor does not account for — what a node looks
        // like between a library swap and the rebind that follows it — has
        // no declaration behind it: the least claim applies.
        let (context, node) = plugin_with_roles(&[PluginBusRole::Sidechain]);
        let mut snapshot = context.graph.snapshot();
        snapshot.graph.sync_plugin_ports(node, 2, &[2, 2]).unwrap();
        let inputs = snapshot.graph.get_node(node).unwrap().inputs();
        assert_eq!(inputs.len(), 3, "the main input plus two extras");
        assert_eq!(
            input_mark(&snapshot, &context.plugins, node, inputs[1].id()),
            InputMark::Sidechain,
            "the first extra still lines up with the declared bus"
        );
        assert_eq!(
            input_mark(&snapshot, &context.plugins, node, inputs[2].id()),
            InputMark::Aux,
            "the second extra has no bus to read"
        );
    }

    #[test]
    fn the_terms_are_sc_and_aux_only() {
        assert_eq!(InputMark::Main.term(), None);
        assert_eq!(InputMark::Sidechain.term(), Some("SC"));
        assert_eq!(InputMark::Aux.term(), Some("AUX"));
    }

    #[test]
    fn pre_fader_tap_support_follows_the_candidate() {
        use crate::service::{GraphEdit, ServiceContext};
        let mut context = ServiceContext::default();
        let before = context.graph.snapshot();
        let (source, gain) = (before.graph.nodes()[0].id(), before.graph.nodes()[1].id());
        // Every prepared node carries a strip and a Gain node is the
        // engine's other tap source: both qualify, like every send row.
        assert!(pre_fader_tap_supported(&before, source));
        assert!(pre_fader_tap_supported(&before, gain));
        context.graph.edit(GraphEdit::RemoveNode(gain)).unwrap();
        let after = context.graph.snapshot();
        assert!(
            !pre_fader_tap_supported(&after, gain),
            "a source that left the candidate has no tap left to switch"
        );
    }
}
