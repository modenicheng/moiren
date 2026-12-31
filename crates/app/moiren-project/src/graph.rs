use std::collections::{BTreeMap, BTreeSet};

use moiren_core::graph::{LogicalGraph, NodeId, NodeKind, PortKind, SendParams, SendTap};
use serde::{Deserialize, Serialize};

use super::{PersistenceError, SourceDocument};
use moiren_app_model::{
    BuiltinState, CompressorState, GraphNodeState, MediaState, MixerState, PluginAssignment,
    validate_node_state,
};

const MAX_PROJECT_NODES: usize = 4096;
const MAX_PROJECT_EDGES: usize = 32768;
const MAX_PROJECT_PORTS: usize = 65536;

#[cfg(test)]
thread_local! {
    static TO_GRAPH_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(super) fn reset_to_graph_calls() {
    TO_GRAPH_CALLS.with(|count| count.set(0));
}

#[cfg(test)]
pub(super) fn to_graph_calls() -> usize {
    TO_GRAPH_CALLS.with(|count| count.get())
}

/// Document-local IDs permit restoring a graph exclusively through its public
/// checked edits. Prepared engine addresses and runtime revisions are omitted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct GraphDocument {
    pub nodes: Vec<GraphNodeDocument>,
    pub edges: Vec<GraphEdgeDocument>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphNodeDocument {
    #[serde(default)]
    pub builtin: BuiltinState,
    #[serde(default)]
    pub compressor: CompressorState,
    #[serde(default)]
    pub mixer: MixerState,
    pub id: u64,
    pub kind: GraphNodeKind,
    pub channels: usize,
    /// Only channel mappers have an input width independent of `channels`.
    /// Absence retains the equal-width layout of older documents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_channels: Option<usize>,
    pub input_count: usize,
    /// Nominal width of each sidechain input port in port order; only a
    /// plugin node may declare them. An absent field restores a plugin
    /// node's main input only, matching documents written before sidechain
    /// ports existed; the builtin dynamics kinds declare their sidechain
    /// port in `port_layout` and are never documented here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sidechain_inputs: Vec<usize>,
    pub label: String,
    pub gain: f64,
    pub pan: f64,
    #[serde(default)]
    pub mono: bool,
    #[serde(default)]
    pub swap: bool,
    /// Palette-indexed card tint; absence keeps the category tint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tint: Option<u8>,
    pub source: Option<SourceDocument>,
    pub output_endpoint_id: Option<String>,
    /// The Plugin node's assignment; absence keeps the node unassigned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginAssignment>,
    /// The Media Playlist node's playlists; absence keeps the node without
    /// playlist state (older documents never contained this node kind).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<MediaState>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphNodeKind {
    Source,
    Sink,
    Gain,
    Compressor,
    Eq,
    Gate,
    Expander,
    Ducker,
    Limiter,
    Delay,
    Bus,
    Pan,
    ChannelMapper,
    Recorder,
    MediaPlaylist,
    Meter,
    SpectrumAnalyzer,
    ChannelSplitter,
    Plugin,
}

impl From<NodeKind> for GraphNodeKind {
    fn from(kind: NodeKind) -> Self {
        match kind {
            NodeKind::Source => Self::Source,
            NodeKind::Sink => Self::Sink,
            NodeKind::Gain => Self::Gain,
            NodeKind::Compressor => Self::Compressor,
            NodeKind::Eq => Self::Eq,
            NodeKind::Ducker => Self::Ducker,
            NodeKind::Gate => Self::Gate,
            NodeKind::Expander => Self::Expander,
            NodeKind::Limiter => Self::Limiter,
            NodeKind::Delay => Self::Delay,
            NodeKind::Bus => Self::Bus,
            NodeKind::Pan => Self::Pan,
            NodeKind::ChannelMapper => Self::ChannelMapper,
            NodeKind::Recorder => Self::Recorder,
            NodeKind::MediaPlaylist => Self::MediaPlaylist,
            NodeKind::Meter => Self::Meter,
            NodeKind::SpectrumAnalyzer => Self::SpectrumAnalyzer,
            NodeKind::ChannelSplitter => Self::ChannelSplitter,
            NodeKind::Plugin => Self::Plugin,
        }
    }
}

impl From<GraphNodeKind> for NodeKind {
    fn from(kind: GraphNodeKind) -> Self {
        match kind {
            GraphNodeKind::Source => Self::Source,
            GraphNodeKind::Sink => Self::Sink,
            GraphNodeKind::Gain => Self::Gain,
            GraphNodeKind::Compressor => Self::Compressor,
            GraphNodeKind::Eq => Self::Eq,
            GraphNodeKind::Ducker => Self::Ducker,
            GraphNodeKind::Gate => Self::Gate,
            GraphNodeKind::Expander => Self::Expander,
            GraphNodeKind::Limiter => Self::Limiter,
            GraphNodeKind::Delay => Self::Delay,
            GraphNodeKind::Bus => Self::Bus,
            GraphNodeKind::Pan => Self::Pan,
            GraphNodeKind::ChannelMapper => Self::ChannelMapper,
            GraphNodeKind::Recorder => Self::Recorder,
            GraphNodeKind::MediaPlaylist => Self::MediaPlaylist,
            GraphNodeKind::Meter => Self::Meter,
            GraphNodeKind::SpectrumAnalyzer => Self::SpectrumAnalyzer,
            GraphNodeKind::ChannelSplitter => Self::ChannelSplitter,
            GraphNodeKind::Plugin => Self::Plugin,
        }
    }
}

impl GraphNodeDocument {
    /// The playlist state as loaded: the document value, or an empty seeded
    /// state for a Media Playlist node whose document predates the field —
    /// the same "absence resolves against the kind" rule as `builtin`.
    fn media_state(&self) -> Option<MediaState> {
        self.media
            .clone()
            .or_else(|| (self.kind == GraphNodeKind::MediaPlaylist).then(MediaState::empty))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphEdgeDocument {
    pub source_node: u64,
    pub source_output: usize,
    pub destination_node: u64,
    pub destination_input: usize,
    pub gain: f64,
    pub pan: f64,
    pub mute: bool,
    pub tap: SendTapDocument,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SendTapDocument {
    PreFader,
    PostFader,
}

/// The mapping lets the presentation restore saved positions without keeping
/// a second topology or manufacturing LogicalGraph object identities.
pub struct RestoredGraph {
    pub graph: LogicalGraph,
    pub node_ids: BTreeMap<u64, NodeId>,
}

/// Whether a document's `input_count` can still describe `kind`'s ports.
/// The three original dynamics nodes gained a sidechain input (design 27): a
/// document written before that declares a single input for them, and that
/// older value still restores — every edge it records lands on the main
/// input, which is where all of them were. Every other kind keeps the
/// exact match.
pub(super) fn input_count_matches(kind: GraphNodeKind, declared: usize, actual: usize) -> bool {
    declared == actual
        || (matches!(
            kind,
            GraphNodeKind::Compressor | GraphNodeKind::Gate | GraphNodeKind::Limiter
        ) && declared == 1)
}

impl GraphDocument {
    /// Document projection of the candidate topology plus its node states.
    /// The caller decomposes the service snapshot into its pure parts; the
    /// runtime snapshot type never crosses into this crate.
    pub fn from_parts(
        graph: &LogicalGraph,
        states: &[GraphNodeState],
    ) -> Result<Self, PersistenceError> {
        let document = Self::from_parts_unchecked(graph, states)?;
        document.to_graph()?;
        Ok(document)
    }

    pub(super) fn from_parts_unchecked(
        graph: &LogicalGraph,
        states: &[GraphNodeState],
    ) -> Result<Self, PersistenceError> {
        let ids: BTreeMap<_, _> = graph
            .nodes()
            .iter()
            .enumerate()
            .map(|(index, node)| (node.id(), index as u64))
            .collect();
        let nodes = graph
            .nodes()
            .iter()
            .map(|node| {
                let state = states
                    .iter()
                    .find(|state| state.id == node.id())
                    .ok_or_else(|| {
                        PersistenceError::invalid("graph.nodes", "service node metadata is missing")
                    })?;
                Ok(GraphNodeDocument {
                    id: ids[&node.id()],
                    kind: node.kind().into(),
                    channels: node.channels(),
                    input_channels: (node.kind() == NodeKind::ChannelMapper)
                        .then(|| node.inputs()[0].channels()),
                    input_count: node.inputs().len(),
                    // `sidechain_inputs` records only plugin-declared ports:
                    // their nominal lives in the `Any` constraint, which
                    // `channels()` reports. The builtin dynamics nodes'
                    // sidechain input comes from the declarative layout and
                    // restores with the node, so it stays out of the
                    // document; the filter stays empty for them.
                    sidechain_inputs: node
                        .inputs()
                        .iter()
                        .filter(|port| {
                            node.kind() == NodeKind::Plugin && port.kind() == PortKind::Sidechain
                        })
                        .map(|port| port.channels())
                        .collect(),
                    label: state.label.clone(),
                    gain: state.gain,
                    pan: state.pan,
                    mono: state.mono,
                    swap: state.swap,
                    tint: state.tint,
                    mixer: state.mixer,
                    compressor: state.compressor,
                    builtin: state.builtin.resolved(node.kind()),
                    source: state.source.as_ref().map(Into::into),
                    output_endpoint_id: state.output_endpoint_id.clone(),
                    plugin: state.plugin.clone(),
                    media: state.media.clone(),
                })
            })
            .collect::<Result<Vec<_>, PersistenceError>>()?;
        let edges = graph
            .edges()
            .iter()
            .map(|edge| {
                let source = graph
                    .get_node(edge.src())
                    .map_err(|error| PersistenceError::invalid("graph.edges", error.to_string()))?;
                let destination = graph
                    .get_node(edge.dst())
                    .map_err(|error| PersistenceError::invalid("graph.edges", error.to_string()))?;
                let source_output = source
                    .outputs()
                    .iter()
                    .position(|port| port.id() == edge.src_port())
                    .ok_or_else(|| {
                        PersistenceError::invalid("graph.edges", "source output is missing")
                    })?;
                let destination_input = destination
                    .inputs()
                    .iter()
                    .position(|port| port.id() == edge.dst_port())
                    .ok_or_else(|| {
                        PersistenceError::invalid("graph.edges", "destination input is missing")
                    })?;
                let params = edge.params();
                Ok(GraphEdgeDocument {
                    source_node: ids[&source.id()],
                    source_output,
                    destination_node: ids[&destination.id()],
                    destination_input,
                    gain: params.gain,
                    pan: params.pan,
                    mute: params.mute,
                    tap: match params.tap {
                        SendTap::PreFader => SendTapDocument::PreFader,
                        SendTap::PostFader => SendTapDocument::PostFader,
                    },
                })
            })
            .collect::<Result<Vec<_>, PersistenceError>>()?;
        Ok(Self { nodes, edges })
    }

    pub fn to_graph(&self) -> Result<RestoredGraph, PersistenceError> {
        #[cfg(test)]
        TO_GRAPH_CALLS.with(|count| count.set(count.get() + 1));
        if self.nodes.len() > MAX_PROJECT_NODES || self.edges.len() > MAX_PROJECT_EDGES {
            return Err(PersistenceError::invalid(
                "graph",
                "project exceeds 4096 nodes or 32768 edges",
            ));
        }
        let mut graph = LogicalGraph::new();
        let mut node_ids = BTreeMap::new();
        let mut ids = BTreeSet::new();
        let mut total_ports = 0usize;
        for (index, node) in self.nodes.iter().enumerate() {
            let field = format!("graph.nodes[{index}]");
            if !ids.insert(node.id) {
                return Err(PersistenceError::invalid(
                    &field,
                    "duplicate document node ID",
                ));
            }
            if node.channels > 256
                || node
                    .input_channels
                    .is_some_and(|channels| channels == 0 || channels > 256)
                || node.input_count > MAX_PROJECT_PORTS
            {
                return Err(PersistenceError::invalid(
                    &field,
                    "channels exceed 256 or input count exceeds 65536",
                ));
            }
            if node.kind != GraphNodeKind::ChannelMapper && node.input_channels.is_some() {
                return Err(PersistenceError::invalid(
                    &field,
                    "only a channel mapper may declare an independent input width",
                ));
            }
            if node.kind != GraphNodeKind::Plugin && !node.sidechain_inputs.is_empty() {
                return Err(PersistenceError::invalid(
                    format!("{field}.sidechain_inputs"),
                    "only a plugin node may declare sidechain inputs",
                ));
            }
            for (slot, &width) in node.sidechain_inputs.iter().enumerate() {
                if width == 0 || width > 256 {
                    return Err(PersistenceError::invalid(
                        format!("{field}.sidechain_inputs[{slot}]"),
                        "sidechain input widths must be between 1 and 256",
                    ));
                }
            }
            // The budget counts the documented inputs. A pre-sidechain
            // document declares one input for the dynamics kinds where the
            // restored node carries two, so those documents read one port
            // short per dynamics node here; the node limit at the top of
            // this pass bounds the graph independently.
            total_ports =
                total_ports
                    .saturating_add(node.input_count)
                    .saturating_add(match node.kind {
                        GraphNodeKind::ChannelSplitter => node.channels,
                        GraphNodeKind::Sink => 0,
                        _ => 1,
                    });
            if total_ports > MAX_PROJECT_PORTS {
                return Err(PersistenceError::invalid(
                    "graph",
                    "total port count exceeds 65536",
                ));
            }
            let input_channels = node.input_channels.unwrap_or(node.channels);
            node.builtin
                .validate(node.kind.into(), input_channels, node.channels)
                .map_err(|error| PersistenceError::invalid(format!("{field}.builtin"), error))?;
            let id = if node.kind == GraphNodeKind::ChannelMapper {
                graph.create_channel_mapper(input_channels, node.channels)
            } else {
                graph.create_node(node.kind.into(), node.channels)
            }
            .map_err(|error| PersistenceError::invalid(&field, error.to_string()))?;
            // Restore the documented sidechain ports before the input-count
            // check, which must count them (one main input plus sidechains).
            // Loading never consults the plugin library: the ports and the
            // routes onto them come back exactly as documented, so an
            // unavailable plugin still keeps its wiring.
            if node.kind == GraphNodeKind::Plugin && !node.sidechain_inputs.is_empty() {
                graph
                    .sync_plugin_ports(id, node.channels, &node.sidechain_inputs)
                    .map_err(|error| {
                        PersistenceError::invalid(
                            format!("{field}.sidechain_inputs"),
                            error.to_string(),
                        )
                    })?;
            }
            if node.kind == GraphNodeKind::Bus {
                for _ in 0..node.input_count {
                    graph
                        .add_input_port(id, node.channels)
                        .map_err(|error| PersistenceError::invalid(&field, error.to_string()))?;
                }
            } else if !input_count_matches(
                node.kind,
                node.input_count,
                graph.get_node(id).expect("just created").inputs().len(),
            ) {
                return Err(PersistenceError::invalid(
                    &field,
                    "input count does not match the node kind",
                ));
            }
            // Node-state domains come from the single service source; the
            // document layer only contributes its field-path context.
            let state = GraphNodeState {
                id,
                label: node.label.clone(),
                gain: node.gain,
                pan: node.pan,
                mono: node.mono,
                swap: node.swap,
                tint: node.tint,
                mixer: node.mixer,
                compressor: node.compressor,
                builtin: node.builtin.clone(),
                source: node.source.as_ref().map(SourceDocument::to_selection),
                output_endpoint_id: node.output_endpoint_id.clone(),
                plugin: node.plugin.clone(),
                media: node.media_state(),
            };
            validate_node_state(&state, node.kind.into(), input_channels, node.channels)
                .map_err(|error| PersistenceError::invalid(&field, error))?;
            node_ids.insert(node.id, id);
        }
        for (index, edge) in self.edges.iter().enumerate() {
            let field = format!("graph.edges[{index}]");
            let source_id = node_ids
                .get(&edge.source_node)
                .ok_or_else(|| PersistenceError::invalid(&field, "source node is missing"))?;
            let destination_id = node_ids
                .get(&edge.destination_node)
                .ok_or_else(|| PersistenceError::invalid(&field, "destination node is missing"))?;
            let source = graph
                .get_node(*source_id)
                .expect("document node was created")
                .outputs()
                .get(edge.source_output)
                .ok_or_else(|| {
                    PersistenceError::invalid(&field, "source output index is out of range")
                })?
                .id();
            let destination = graph
                .get_node(*destination_id)
                .expect("document node was created")
                .inputs()
                .get(edge.destination_input)
                .ok_or_else(|| {
                    PersistenceError::invalid(&field, "destination input index is out of range")
                })?
                .id();
            graph
                .connect(
                    source,
                    destination,
                    SendParams {
                        gain: edge.gain,
                        pan: edge.pan,
                        mute: edge.mute,
                        tap: match edge.tap {
                            SendTapDocument::PreFader => SendTap::PreFader,
                            SendTapDocument::PostFader => SendTap::PostFader,
                        },
                    },
                )
                .map_err(|error| PersistenceError::invalid(&field, error.to_string()))?;
        }
        graph
            .validate()
            .map_err(|error| PersistenceError::invalid("graph", error.to_string()))?;
        Ok(RestoredGraph { graph, node_ids })
    }

    pub fn restore(&self) -> Result<(LogicalGraph, Vec<GraphNodeState>), PersistenceError> {
        let (restored, nodes) = self.restore_with_ids()?;
        Ok((restored.graph, nodes))
    }

    pub(super) fn restore_nodes(&self, restored: &RestoredGraph) -> Vec<GraphNodeState> {
        self.nodes
            .iter()
            .map(|node| GraphNodeState {
                id: restored.node_ids[&node.id],
                label: node.label.clone(),
                gain: node.gain,
                pan: node.pan,
                mono: node.mono,
                swap: node.swap,
                tint: node.tint,
                mixer: node.mixer,
                compressor: node.compressor,
                builtin: node.builtin.resolved(node.kind.into()),
                source: node.source.as_ref().map(SourceDocument::to_selection),
                output_endpoint_id: node.output_endpoint_id.clone(),
                plugin: node.plugin.clone(),
                media: node.media_state(),
            })
            .collect()
    }

    pub(super) fn restore_with_ids(
        &self,
    ) -> Result<(RestoredGraph, Vec<GraphNodeState>), PersistenceError> {
        let restored = self.to_graph()?;
        let nodes = self.restore_nodes(&restored);
        Ok((restored, nodes))
    }
}
