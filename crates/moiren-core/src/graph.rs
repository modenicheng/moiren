//! Non-RT editable topology. Ports carry streams, not individual channels or
//! realtime buffer addresses. Only graph operations may mutate this model.
use std::collections::{BTreeMap, BTreeSet};

mod model;
pub use model::*;
pub mod edit;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod sidechain_tests;

// Prepared engine IO uses u16 port numbers; 0 through u16::MAX are usable.
const MAX_INPUT_PORTS: usize = u16::MAX as usize + 1;
const MAX_OUTPUT_PORTS: usize = u16::MAX as usize + 1;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct IdCounter {
    node: u64,
    port: u64,
    edge: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LogicalGraph {
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    counts: IdCounter,
}

impl LogicalGraph {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }
    pub fn edges(&self) -> &[Edge] {
        &self.edges
    }

    pub fn get_node(&self, id: NodeId) -> Result<&Node, GraphError> {
        self.nodes
            .iter()
            .find(|n| n.id == id)
            .ok_or(GraphError::NodeNotFound)
    }

    pub fn get_port(&self, id: PortId) -> Result<&Port, GraphError> {
        self.find_port(id).map(|(_, port)| port)
    }

    pub fn get_edge(&self, id: EdgeId) -> Result<&Edge, GraphError> {
        self.edges
            .iter()
            .find(|e| e.id == id)
            .ok_or(GraphError::EdgeNotFound)
    }

    fn find_port(&self, id: PortId) -> Result<(&Node, &Port), GraphError> {
        self.nodes
            .iter()
            .find_map(|node| {
                node.inputs
                    .iter()
                    .chain(&node.outputs)
                    .find(|port| port.id == id)
                    .map(|port| (node, port))
            })
            .ok_or(GraphError::PortNotFound)
    }

    /// Fixed layouts are created together; a Bus starts with no inputs.
    /// Validate and reserve the entire ID range before changing graph state.
    pub fn create_node(&mut self, kind: NodeKind, channels: usize) -> Result<NodeId, GraphError> {
        kind.validate_channels(channels)?;
        // The splitter is the one kind whose output count scales with the
        // channel count (one mono output per channel); enforce the output
        // budget before materializing its layout. Every other kind carries
        // at most one output, and Bus grows through `add_input_port`.
        if kind == NodeKind::ChannelSplitter && channels > MAX_OUTPUT_PORTS {
            return Err(GraphError::TooManyPorts);
        }
        let layout = kind.port_layout(channels);
        self.create_node_with_specs(kind, channels, &layout.inputs, &layout.outputs)
    }

    /// Explicit conversion boundary: `channels()` is the output width, while
    /// the sole input port carries the independently validated source width.
    pub fn create_channel_mapper(
        &mut self,
        input_channels: usize,
        output_channels: usize,
    ) -> Result<NodeId, GraphError> {
        if input_channels == 0 {
            return Err(GraphError::InvalidChannelCount);
        }
        let id = self.create_node(NodeKind::ChannelMapper, output_channels)?;
        self.nodes.last_mut().expect("created mapper").inputs[0].constraint =
            ChannelConstraint::Exact(input_channels);
        Ok(id)
    }

    /// Reserve the node and port ID range, then commit the node with its
    /// inputs numbered before its outputs. Any failure leaves the graph and
    /// its counters untouched.
    fn create_node_with_specs(
        &mut self,
        kind: NodeKind,
        channels: usize,
        input_specs: &[PortSpec],
        output_specs: &[PortSpec],
    ) -> Result<NodeId, GraphError> {
        let next_node = self
            .counts
            .node
            .checked_add(1)
            .ok_or(GraphError::TooManyNodes)?;
        let next_port = self
            .counts
            .port
            .checked_add((input_specs.len() + output_specs.len()) as u64)
            .ok_or(GraphError::TooManyPorts)?;
        let id = NodeId(self.counts.node);
        let mut port_id = self.counts.port;
        let mut ports = |specs: &[PortSpec], role| {
            specs
                .iter()
                .map(|&spec| {
                    let port = Port {
                        id: PortId(port_id),
                        role,
                        kind: spec.kind,
                        constraint: spec.constraint,
                    };
                    port_id += 1;
                    port
                })
                .collect()
        };
        let inputs = ports(input_specs, PortRole::Input);
        let outputs = ports(output_specs, PortRole::Output);
        self.nodes.push(Node {
            id,
            kind,
            channels,
            inputs,
            outputs,
        });
        self.counts.node = next_node;
        self.counts.port = next_port;
        Ok(id)
    }

    /// Add a Bus input matching the Bus output width.
    pub fn add_input_port(
        &mut self,
        node_id: NodeId,
        channels: usize,
    ) -> Result<PortId, GraphError> {
        if channels == 0 {
            return Err(GraphError::InvalidChannelCount);
        }
        let node = self
            .nodes
            .iter_mut()
            .find(|node| node.id == node_id)
            .ok_or(GraphError::NodeNotFound)?;
        if node.kind != NodeKind::Bus {
            return Err(GraphError::FixedPortLayout);
        }
        if node.channels != channels {
            return Err(GraphError::ChannelMismatch);
        }
        if node.inputs.len() >= MAX_INPUT_PORTS {
            return Err(GraphError::TooManyPorts);
        }
        let next = self
            .counts
            .port
            .checked_add(1)
            .ok_or(GraphError::TooManyPorts)?;
        let id = PortId(self.counts.port);
        node.inputs.push(Port {
            id,
            role: PortRole::Input,
            kind: PortKind::Main,
            constraint: ChannelConstraint::Exact(channels),
        });
        self.counts.port = next;
        Ok(id)
    }

    /// Disconnect first. Empty Bus inputs otherwise survive disconnect for reuse.
    pub fn remove_input_port(
        &mut self,
        node_id: NodeId,
        port_id: PortId,
    ) -> Result<Port, GraphError> {
        let node = self
            .nodes
            .iter_mut()
            .find(|node| node.id == node_id)
            .ok_or(GraphError::NodeNotFound)?;
        if node.kind != NodeKind::Bus {
            return Err(GraphError::FixedPortLayout);
        }
        let index = node
            .inputs
            .iter()
            .position(|port| port.id == port_id)
            .ok_or(GraphError::PortNotFound)?;
        if self.edges.iter().any(|edge| edge.dst_port == port_id) {
            return Err(GraphError::PortConnected);
        }
        Ok(node.inputs.remove(index))
    }

    /// Checks a prospective connection against the complete graph without
    /// making it: the exact contract [`Self::connect`] enforces (an output
    /// into an unoccupied input of the same width, no cycle). Pickers that
    /// offer connections ask this first, so they never dispatch one the
    /// service would only reject.
    pub fn can_connect(&self, src_port: PortId, dst_port: PortId) -> Result<(), GraphError> {
        self.connection_nodes(src_port, dst_port, SendParams::default())
            .map(|_| ())
    }

    /// Width of the edge landing on an input port; `None` when the port is
    /// unwired, not an input, or unknown. Sidechain presentation uses it to
    /// show what actually feeds a sidechain port's reference width.
    pub fn incoming_channels(&self, port_id: PortId) -> Option<usize> {
        let port = self.get_port(port_id).ok()?;
        if port.role != PortRole::Input {
            return None;
        }
        let src_port = self
            .edges
            .iter()
            .find(|edge| edge.dst_port == port_id)
            .map(|edge| edge.src_port)?;
        Some(self.get_port(src_port).ok()?.channels())
    }

    /// Resize a width-mirroring node: every `Exact` port carries the node's
    /// width. Splitter and Mapper layouts are rejected as
    /// [`GraphError::FixedPortLayout`]. Ports resize in place, so their
    /// identities — and every compatible edge — survive untouched.
    ///
    /// An incident edge on an `Exact` port whose far side does not accept
    /// the new width would violate the edge width contract (`connect`
    /// enforces it and [`Self::validate`] rechecks it), so the whole resize
    /// is rejected with [`GraphError::StrandedEdges`] and the caller
    /// disconnects those routes first. Edges on sidechain `Any` ports never
    /// strand: they accept any nonzero width whatever the strip becomes.
    /// For a `Plugin` node the sidechain `nominal` is plugin-declared fact
    /// and stays put; every other kind's sidechain `nominal` follows the
    /// strip. Nothing is partially applied: a rejected resize leaves the
    /// graph exactly as it was.
    pub fn set_node_channels(
        &mut self,
        node_id: NodeId,
        channels: usize,
    ) -> Result<(), GraphError> {
        let index = self
            .nodes
            .iter()
            .position(|n| n.id == node_id)
            .ok_or(GraphError::NodeNotFound)?;
        {
            let node = &self.nodes[index];
            if matches!(
                node.kind,
                NodeKind::ChannelSplitter | NodeKind::ChannelMapper
            ) {
                return Err(GraphError::FixedPortLayout);
            }
            node.kind.validate_channels(channels)?;
            let stranded = self.edges.iter().any(|edge| {
                // The node owns exactly one endpoint of an incident edge;
                // only edges on an Exact port constrain the resize.
                let (ours, far_port) =
                    if let Some(port) = node.inputs.iter().find(|p| p.id == edge.dst_port) {
                        (port, edge.src_port)
                    } else if let Some(port) = node.outputs.iter().find(|p| p.id == edge.src_port) {
                        (port, edge.dst_port)
                    } else {
                        return false;
                    };
                if !matches!(ours.constraint, ChannelConstraint::Exact(_)) {
                    return false;
                }
                let Ok(far) = self.get_port(far_port) else {
                    return false;
                };
                // Judge the far side with the very rule `connect` enforces,
                // against this port at its post-resize width. Parameters are
                // valid on stored edges; defaults keep the check width-only.
                let mut resized = ours.clone();
                resized.constraint = ChannelConstraint::Exact(channels);
                if far.role == PortRole::Output {
                    Self::check_edge(far, &resized, SendParams::default(), false).is_err()
                } else {
                    Self::check_edge(&resized, far, SendParams::default(), false).is_err()
                }
            });
            if stranded {
                return Err(GraphError::StrandedEdges);
            }
        }
        let node = &mut self.nodes[index];
        node.channels = channels;
        for port in node.inputs.iter_mut().chain(&mut node.outputs) {
            match port.constraint {
                ChannelConstraint::Exact(_) => port.constraint = ChannelConstraint::Exact(channels),
                // A plugin declares its sidechain reference widths itself;
                // other kinds follow the shared channel strip.
                ChannelConstraint::Any { .. } if node.kind == NodeKind::Plugin => {}
                ChannelConstraint::Any { .. } => {
                    port.constraint = ChannelConstraint::Any { nominal: channels };
                }
            }
        }
        Ok(())
    }

    /// Sync a `Plugin` node's port set to one exact-width main input/output
    /// pair followed by one sidechain input per `sidechain_nominals`
    /// element, whose `nominal` is the plugin-declared reference width.
    /// Main ports and surviving sidechain ports keep their [`PortId`];
    /// surplus old sidechain ports are removed, and new ports are appended
    /// at the end.
    ///
    /// The plugin — not the graph — owns its port facts, so this is the
    /// only way a `Plugin` layout changes. Every incident edge is checked
    /// before any mutation: a route the new layout cannot carry (a
    /// main-width neighbor, or an edge landing on a removed sidechain
    /// port) rejects the whole sync with [`GraphError::StrandedEdges`],
    /// leaving the graph and its counters exactly as they were.
    pub fn sync_plugin_ports(
        &mut self,
        node_id: NodeId,
        main_channels: usize,
        sidechain_nominals: &[usize],
    ) -> Result<(), GraphError> {
        let index = self
            .nodes
            .iter()
            .position(|n| n.id == node_id)
            .ok_or(GraphError::NodeNotFound)?;
        let node = &self.nodes[index];
        if node.kind != NodeKind::Plugin {
            return Err(GraphError::FixedPortLayout);
        }
        NodeKind::Plugin.validate_channels(main_channels)?;
        if sidechain_nominals.contains(&0) {
            return Err(GraphError::InvalidChannelCount);
        }
        // One main input plus the declared sidechains must fit the engine
        // port index space; reserve the appended port IDs up front so no
        // failure path exists past this point.
        if 1 + sidechain_nominals.len() > MAX_INPUT_PORTS {
            return Err(GraphError::TooManyPorts);
        }
        let old_sidechains = node.inputs.len().saturating_sub(1);
        let appended = sidechain_nominals.len().saturating_sub(old_sidechains);
        let next_port = self
            .counts
            .port
            .checked_add(appended as u64)
            .ok_or(GraphError::TooManyPorts)?;
        let mut port_id = self.counts.port;
        // Dangling check first: any incident edge the new layout cannot
        // carry rejects the whole sync before anything moves.
        let stranded = self.edges.iter().any(|edge| {
            if let Some(slot) = node.inputs.iter().position(|p| p.id == edge.dst_port) {
                if slot == 0 {
                    // The main input becomes Exact(main_channels): its
                    // upstream must already carry that width.
                    let mut main_in = node.inputs[0].clone();
                    main_in.constraint = ChannelConstraint::Exact(main_channels);
                    return self.get_port(edge.src_port).is_ok_and(|far| {
                        Self::check_edge(far, &main_in, SendParams::default(), false).is_err()
                    });
                }
                // A surviving sidechain input accepts any nonzero width;
                // an edge landing on a removed port (slot past the new
                // sidechain count) would dangle.
                return slot > sidechain_nominals.len();
            }
            if node.outputs.iter().any(|p| p.id == edge.src_port) {
                // A Plugin's output set is always the single main output
                // (enforced by `validate`), so every outgoing edge leaves
                // `outputs[0]`. Its width becomes main_channels; the far
                // input must still accept it, by the same rule `connect`
                // uses.
                let mut main_out = node.outputs[0].clone();
                main_out.constraint = ChannelConstraint::Exact(main_channels);
                return self.get_port(edge.dst_port).is_ok_and(|far| {
                    Self::check_edge(&main_out, far, SendParams::default(), false).is_err()
                });
            }
            false
        });
        if stranded {
            return Err(GraphError::StrandedEdges);
        }
        // All checks passed: mutate. Surviving ports keep their identities,
        // so every compatible edge stays wired.
        let node = &mut self.nodes[index];
        node.channels = main_channels;
        node.inputs[0].constraint = ChannelConstraint::Exact(main_channels);
        node.outputs[0].constraint = ChannelConstraint::Exact(main_channels);
        let common = old_sidechains.min(sidechain_nominals.len());
        for (port, &nominal) in node.inputs[1..1 + common]
            .iter_mut()
            .zip(&sidechain_nominals[..common])
        {
            port.constraint = ChannelConstraint::Any { nominal };
        }
        node.inputs.truncate(1 + common);
        for &nominal in &sidechain_nominals[common..] {
            node.inputs.push(Port {
                id: PortId(port_id),
                role: PortRole::Input,
                kind: PortKind::Sidechain,
                constraint: ChannelConstraint::Any { nominal },
            });
            port_id += 1;
        }
        self.counts.port = next_port;
        Ok(())
    }

    /// Connect existing ports only. Gain is linear; no implicit conversion or
    /// mixing is performed. Send parameters remain compiler input metadata.
    pub fn connect(
        &mut self,
        src_port: PortId,
        dst_port: PortId,
        params: SendParams,
    ) -> Result<EdgeId, GraphError> {
        let (src, dst) = self.connection_nodes(src_port, dst_port, params)?;
        let next = self
            .counts
            .edge
            .checked_add(1)
            .ok_or(GraphError::TooManyEdges)?;
        let id = EdgeId(self.counts.edge);
        self.edges.push(Edge {
            id,
            src,
            dst,
            src_port,
            dst_port,
            params,
        });
        self.counts.edge = next;
        Ok(id)
    }

    /// Validates a prospective connection against the complete graph and
    /// returns its endpoint nodes. Nothing is reserved: `connect` consumes the
    /// edge identity only after this check passes.
    fn connection_nodes(
        &self,
        src_port: PortId,
        dst_port: PortId,
        params: SendParams,
    ) -> Result<(NodeId, NodeId), GraphError> {
        let (source, src) = self.find_port(src_port)?;
        let (destination, dst) = self.find_port(dst_port)?;
        Self::check_edge(
            src,
            dst,
            params,
            self.edges.iter().any(|e| e.dst_port == dst_port),
        )?;
        let (src, dst) = (source.id, destination.id);
        if self.would_cycle(src, dst)? {
            return Err(GraphError::CycleDetected);
        }
        self.counts
            .edge
            .checked_add(1)
            .ok_or(GraphError::TooManyEdges)?;
        Ok((src, dst))
    }

    /// Single-edge contract shared by prospective sends (`connection_nodes`)
    /// and stored edges (`validate`): an edge must leave an output port,
    /// enter an input port that accepts its width, carry valid send
    /// parameters, and find its destination unoccupied. Width is judged by
    /// the destination port's policy: `Exact` pins the upstream width, while
    /// a sidechain `Any` accepts any nonzero source (source ports are always
    /// `Exact`). Callers derive `dst_occupied` from their own context — a
    /// live edge scan for a prospective send, an accumulating set when
    /// rechecking stored edges.
    fn check_edge(
        src: &Port,
        dst: &Port,
        params: SendParams,
        dst_occupied: bool,
    ) -> Result<(), GraphError> {
        if src.role != PortRole::Output || dst.role != PortRole::Input {
            return Err(GraphError::PortDirectionMismatch);
        }
        let accepted = match dst.constraint {
            ChannelConstraint::Exact(width) => src.channels() == width,
            ChannelConstraint::Any { .. } => true,
        };
        if !accepted {
            return Err(GraphError::ChannelMismatch);
        }
        params.validate()?;
        if dst_occupied {
            return Err(GraphError::InputAlreadyConnected);
        }
        Ok(())
    }

    pub fn disconnect(&mut self, edge_id: EdgeId) -> Result<Edge, GraphError> {
        let index = self
            .edges
            .iter()
            .position(|e| e.id == edge_id)
            .ok_or(GraphError::EdgeNotFound)?;
        Ok(self.edges.remove(index))
    }

    /// Node deletion removes every incident edge, including all fan-out sends.
    pub fn remove_node(&mut self, node_id: NodeId) -> Result<Node, GraphError> {
        let index = self
            .nodes
            .iter()
            .position(|n| n.id == node_id)
            .ok_or(GraphError::NodeNotFound)?;
        self.edges.retain(|e| e.src != node_id && e.dst != node_id);
        Ok(self.nodes.remove(index))
    }

    /// A control-side value edit; does not alter ports or topology.
    pub fn set_send_params(
        &mut self,
        edge_id: EdgeId,
        params: SendParams,
    ) -> Result<(), GraphError> {
        self.get_edge(edge_id)?;
        params.validate()?;
        self.edges
            .iter_mut()
            .find(|e| e.id == edge_id)
            .expect("checked edge")
            .params = params;
        Ok(())
    }

    /// Kahn ordering, choosing the oldest ready node each time. Parallel edges
    /// are counted individually. Traversal is iterative even for deep graphs.
    pub fn topological_order(&self) -> Result<Vec<NodeId>, GraphError> {
        let mut topology = self.topology()?;
        let mut ready = topology
            .indegree
            .iter()
            .enumerate()
            .filter_map(|(i, &count)| (count == 0).then_some(i))
            .collect::<BTreeSet<_>>();
        let mut order = Vec::with_capacity(self.nodes.len());
        while let Some(index) = ready.pop_first() {
            order.push(self.nodes[index].id);
            for &next in &topology.successors[index] {
                topology.indegree[next] -= 1;
                if topology.indegree[next] == 0 {
                    ready.insert(next);
                }
            }
        }
        if order.len() != self.nodes.len() {
            return Err(GraphError::CycleDetected);
        }
        Ok(order)
    }

    /// Recheck structural contracts before a future compiler consumes the graph.
    pub fn validate(&self) -> Result<(), GraphError> {
        let mut node_ids = BTreeSet::new();
        let mut port_ids = BTreeSet::new();
        for node in &self.nodes {
            node.kind.validate_channels(node.channels)?;
            let layout = node.kind.port_layout(node.channels);
            if !node_ids.insert(node.id)
                || node.outputs.len() != layout.outputs.len()
                || (node.kind != NodeKind::Bus
                    && node.kind != NodeKind::Plugin
                    && node.inputs.len() != layout.inputs.len())
                // Plugin inputs are plugin-declared, but every plugin mixes
                // into one main input.
                || (node.kind == NodeKind::Plugin && node.inputs.is_empty())
                || node.inputs.len() > MAX_INPUT_PORTS
                || node.outputs.len() > MAX_OUTPUT_PORTS
            {
                return Err(GraphError::InvalidNodeLayout);
            }
            for (ports, role) in [
                (&node.inputs, PortRole::Input),
                (&node.outputs, PortRole::Output),
            ] {
                for (index, port) in ports.iter().enumerate() {
                    let carried = PortSpec {
                        kind: port.kind,
                        constraint: port.constraint,
                    };
                    let matches_layout = match (node.kind, role) {
                        // Explicit conversion boundary: the mapper input
                        // keeps its creation-time Exact width, independent
                        // of the node's channel strip.
                        (NodeKind::ChannelMapper, PortRole::Input) => {
                            port.kind == PortKind::Main
                                && matches!(
                                    port.constraint,
                                    ChannelConstraint::Exact(width) if width > 0
                                )
                        }
                        // Bus inputs are uncounted; each must carry the
                        // layout's appendable spec.
                        (NodeKind::Bus, PortRole::Input) => {
                            Some(carried) == layout.appendable_input
                        }
                        // Plugin inputs are plugin-declared (design 27):
                        // the first must be the exact-width main input,
                        // every later one a sidechain input with a nonzero
                        // declared reference width.
                        (NodeKind::Plugin, PortRole::Input) => match index {
                            0 => {
                                port.kind == PortKind::Main
                                    && port.constraint == ChannelConstraint::Exact(node.channels)
                            }
                            _ => {
                                port.kind == PortKind::Sidechain
                                    && matches!(
                                        port.constraint,
                                        ChannelConstraint::Any { nominal } if nominal > 0
                                    )
                            }
                        },
                        // Fixed positions must match the layout
                        // spec-for-spec.
                        _ => {
                            let specs = match role {
                                PortRole::Input => &layout.inputs,
                                PortRole::Output => &layout.outputs,
                            };
                            Some(carried) == specs.get(index).copied()
                        }
                    };
                    if !port_ids.insert(port.id) || port.role != role || !matches_layout {
                        return Err(GraphError::InvalidNodeLayout);
                    }
                }
            }
        }
        let mut edge_ids = BTreeSet::new();
        let mut incoming = BTreeSet::new();
        for edge in &self.edges {
            let (source, src) = self.find_port(edge.src_port)?;
            let (destination, dst) = self.find_port(edge.dst_port)?;
            if source.id != edge.src || destination.id != edge.dst || !edge_ids.insert(edge.id) {
                return Err(GraphError::InvalidNodeLayout);
            }
            Self::check_edge(src, dst, edge.params, !incoming.insert(dst.id))?;
        }
        self.topological_order().map(|_| ())
    }

    fn topology(&self) -> Result<Topology, GraphError> {
        let indices = self
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id, i))
            .collect::<BTreeMap<_, _>>();
        let mut successors = vec![Vec::new(); self.nodes.len()];
        let mut indegree = vec![0; self.nodes.len()];
        for edge in &self.edges {
            let &src = indices.get(&edge.src).ok_or(GraphError::NodeNotFound)?;
            let &dst = indices.get(&edge.dst).ok_or(GraphError::NodeNotFound)?;
            successors[src].push(dst);
            indegree[dst] += 1;
        }
        Ok(Topology {
            indices,
            successors,
            indegree,
        })
    }

    fn would_cycle(&self, src: NodeId, dst: NodeId) -> Result<bool, GraphError> {
        if src == dst {
            return Ok(true);
        }
        let topology = self.topology()?;
        let goal = topology.indices[&src];
        let mut visited = vec![false; self.nodes.len()];
        let mut stack = vec![topology.indices[&dst]];
        while let Some(index) = stack.pop() {
            if index == goal {
                return Ok(true);
            }
            if !visited[index] {
                visited[index] = true;
                stack.extend(&topology.successors[index]);
            }
        }
        Ok(false)
    }
}

struct Topology {
    indices: BTreeMap<NodeId, usize>,
    successors: Vec<Vec<usize>>,
    indegree: Vec<usize>,
}
