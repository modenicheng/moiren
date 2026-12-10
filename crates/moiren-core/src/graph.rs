//! Non-RT editable topology. Ports carry streams, not individual channels or
//! realtime buffer addresses. Only graph operations may mutate this model.
use std::collections::{BTreeMap, BTreeSet};

mod model;
pub use model::*;
pub mod edit;

#[cfg(test)]
mod tests;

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

    /// Resize a width-mirroring node: every kind whose ports all carry the
    /// node's width. Splitter and Mapper layouts are rejected as
    /// [`GraphError::FixedPortLayout`]. Ports resize in place, so their
    /// identities — and every compatible edge — survive untouched.
    ///
    /// An incident edge whose far side does not carry the new width would
    /// violate the equal-width edge contract (`connect` enforces it and
    /// [`Self::validate`] rechecks it), so the whole resize is rejected with
    /// [`GraphError::StrandedEdges`] and the caller disconnects those routes
    /// first. Nothing is partially applied: a rejected resize leaves the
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
                // the other endpoint's width must already match the new one.
                let far_port = if node.inputs.iter().any(|p| p.id == edge.dst_port) {
                    edge.src_port
                } else if node.outputs.iter().any(|p| p.id == edge.src_port) {
                    edge.dst_port
                } else {
                    return false;
                };
                self.get_port(far_port)
                    .is_ok_and(|far| far.channels() != channels)
            });
            if stranded {
                return Err(GraphError::StrandedEdges);
            }
        }
        let node = &mut self.nodes[index];
        node.channels = channels;
        for port in node.inputs.iter_mut().chain(&mut node.outputs) {
            port.constraint = ChannelConstraint::Exact(channels);
        }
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
    /// and stored edges (`validate`): an edge must leave an output port, enter
    /// an input port of the same width, carry valid send parameters, and find
    /// its destination unoccupied. Callers derive `dst_occupied` from their own
    /// context — a live edge scan for a prospective send, an accumulating set
    /// when rechecking stored edges.
    fn check_edge(
        src: &Port,
        dst: &Port,
        params: SendParams,
        dst_occupied: bool,
    ) -> Result<(), GraphError> {
        if src.role != PortRole::Output || dst.role != PortRole::Input {
            return Err(GraphError::PortDirectionMismatch);
        }
        if src.channels() != dst.channels() {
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
                || (node.kind != NodeKind::Bus && node.inputs.len() != layout.inputs.len())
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
