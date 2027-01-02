//! Applying a validated candidate edit: fault placement, live parameter
//! mapping, per-node state validation, and the transaction that commits a
//! new candidate revision.
use super::edit::{EditError, edit_candidate};
use super::{GraphEdit, GraphNodeState, GraphSnapshot, GraphSubject, ServiceGraph};
use crate::service::fault_causes::{EditFailureKind, MIXER_INVALID, MONO_SWAP_ONLY_BALANCE};
use moiren_core::graph::{LogicalGraph, NodeId, PortId};
use moiren_core::protocol::ParamValue;
use moiren_engine::host::ParameterTarget;
use std::collections::BTreeSet;

/// Real-time parameter intent derived from a graph edit. This mapping is the
/// single canonical source for every driver: the managed driver submits all
/// values through engine control, while the legacy driver admits only the
/// single node-addressed values its fixed session chain can address and must
/// explicitly ignore the edge- and strip-targeted values.
pub(crate) fn edit_parameter_values(edit: &GraphEdit) -> Vec<(ParameterTarget, ParamValue)> {
    use moiren_engine::{
        host::{SendParameter, StripParameter},
        processor::{Ducker, Gain, Gate, Pan},
    };
    let node = |node, parameter, value| vec![(ParameterTarget::Node { node, parameter }, value)];
    match edit {
        GraphEdit::SetBuiltinParameter {
            node: id,
            parameter,
            value,
        } => node(*id, parameter.id(), ParamValue::Float(*value)),
        GraphEdit::SetEqPoint {
            node: id,
            band,
            frequency_hz,
            gain_db,
        } => {
            use moiren_engine::processor::Eq;
            let mut values = node(*id, Eq::frequency(*band), ParamValue::Float(*frequency_hz));
            if let Some(gain_db) = gain_db {
                values.extend(node(*id, Eq::gain(*band), ParamValue::Float(*gain_db)));
            }
            values
        }
        GraphEdit::SetCompressor {
            node: id,
            parameter,
            value,
        } => node(*id, parameter.id(), ParamValue::Float(*value)),
        GraphEdit::SetSidechainParameter {
            node: id,
            processor,
            parameter,
            value,
        } => node(*id, parameter.id(*processor), value.param_value()),
        GraphEdit::SetDuckerBypass { node: id, enabled } => {
            node(*id, Ducker::BYPASS, ParamValue::Bool(*enabled))
        }
        GraphEdit::SetGateDuck { node: id, enabled } => {
            node(*id, Gate::DUCK, ParamValue::Bool(*enabled))
        }
        GraphEdit::SetGain { node: id, gain } => node(*id, Gain::LEVEL, ParamValue::Float(*gain)),
        GraphEdit::SetPan { node: id, pan } => node(*id, Pan::POSITION, ParamValue::Float(*pan)),
        GraphEdit::SetMono { node: id, mono } => node(*id, Pan::MONO, ParamValue::Bool(*mono)),
        GraphEdit::SetSwap { node: id, swap } => node(*id, Pan::SWAP, ParamValue::Bool(*swap)),
        // Direct strip fields. The effective gain and mute (dim fold, solo
        // audibility) depend on the whole graph and are submitted separately
        // by the managed driver's strip synchronization.
        GraphEdit::SetMixer { node: id, state } => {
            let strip = |parameter, value| {
                (
                    ParameterTarget::Strip {
                        node: *id,
                        parameter,
                    },
                    value,
                )
            };
            vec![
                strip(StripParameter::Balance, ParamValue::Float(state.balance)),
                strip(
                    StripParameter::Mode,
                    ParamValue::Enum(state.channel_mode as u32),
                ),
            ]
        }
        GraphEdit::SetSend { edge, params } => vec![
            (
                ParameterTarget::Edge {
                    edge: *edge,
                    parameter: SendParameter::Gain,
                },
                ParamValue::Float(params.gain),
            ),
            (
                ParameterTarget::Edge {
                    edge: *edge,
                    parameter: SendParameter::Pan,
                },
                ParamValue::Float(params.pan),
            ),
            (
                ParameterTarget::Edge {
                    edge: *edge,
                    parameter: SendParameter::Mute,
                },
                ParamValue::Bool(params.mute),
            ),
        ],
        _ => Vec::new(),
    }
}

/// The node a port belongs to, for preparing-state placement.
pub(super) fn node_of_port(graph: &LogicalGraph, port: PortId) -> Option<NodeId> {
    graph
        .nodes()
        .iter()
        .find(|node| {
            node.inputs().iter().any(|candidate| candidate.id() == port)
                || node
                    .outputs()
                    .iter()
                    .any(|candidate| candidate.id() == port)
        })
        .map(|node| node.id())
}

/// The destinations a removed node fed that still exist after the edit:
/// they lost an input and re-prepare like the far end of any disconnect.
fn surviving_downstream(
    before: &LogicalGraph,
    after: &LogicalGraph,
    removed: NodeId,
) -> Vec<NodeId> {
    before
        .edges()
        .iter()
        .filter(|edge| edge.src() == removed)
        .map(|edge| edge.dst())
        .filter(|dst| after.get_node(*dst).is_ok())
        .collect()
}

/// The channel or route an edit names, for fault placement.
fn edit_subject(edit: &GraphEdit, graph: &LogicalGraph) -> GraphSubject {
    let node = |node: &NodeId| GraphSubject::Node(*node);
    match edit {
        GraphEdit::SetBuiltinParameter { node: id, .. }
        | GraphEdit::SetEqPoint { node: id, .. }
        | GraphEdit::EditEqBand { node: id, .. }
        | GraphEdit::ToggleChannelRoute { node: id, .. }
        | GraphEdit::SetStripGain { node: id, .. }
        | GraphEdit::SetBuiltin { node: id, .. }
        | GraphEdit::SetCompressor { node: id, .. }
        | GraphEdit::SetSidechainParameter { node: id, .. }
        | GraphEdit::SetDuckerBypass { node: id, .. }
        | GraphEdit::SetGateDuck { node: id, .. }
        | GraphEdit::ClearBinding(id)
        | GraphEdit::SetMixer { node: id, .. }
        | GraphEdit::RemoveNode(id)
        | GraphEdit::SetLabel { node: id, .. }
        | GraphEdit::EditMedia { node: id, .. }
        | GraphEdit::SetNodeTint { node: id, .. }
        | GraphEdit::SetGain { node: id, .. }
        | GraphEdit::SetPan { node: id, .. }
        | GraphEdit::SetMono { node: id, .. }
        | GraphEdit::SetSwap { node: id, .. }
        | GraphEdit::BindSource { node: id, .. }
        | GraphEdit::CreateVirtualPlayback { node: id, .. }
        | GraphEdit::BindOutput { node: id, .. }
        | GraphEdit::BindPlugin { node: id, .. }
        | GraphEdit::ConnectBusInput { bus: id, .. }
        | GraphEdit::ReconnectBusInput { bus: id, .. }
        | GraphEdit::AddBusInput(id)
        | GraphEdit::RemoveBusInput { node: id, .. } => node(id),
        GraphEdit::Connect {
            source,
            destination,
        }
        | GraphEdit::ConnectReplacing {
            source,
            destination,
        } => GraphSubject::Route(*source, *destination),
        GraphEdit::Disconnect(edge) | GraphEdit::SetSend { edge, .. } => graph
            .get_edge(*edge)
            .map(|edge| GraphSubject::Route(edge.src_port(), edge.dst_port()))
            .unwrap_or(GraphSubject::Graph),
        GraphEdit::Reconnect { edge, destination } => graph
            .get_edge(*edge)
            .map(|moved| GraphSubject::Route(moved.src_port(), *destination))
            .unwrap_or(GraphSubject::Graph),
        // A batch spans several nodes; a rejection names the graph, since
        // the failing member is only known after the edit ran.
        GraphEdit::SetExports(_)
        | GraphEdit::BindExport { .. }
        | GraphEdit::AddNode { .. }
        | GraphEdit::AddPluginNode { .. }
        | GraphEdit::RemoveNodes(_) => GraphSubject::Graph,
    }
}

/// The structured kind behind a node-state validation failure: exact equality
/// against the module's own single-source messages (the constants
/// `validate_node_state` returns), never substring guessing. Failures without
/// a kind carry no hint.
fn node_state_failure_kind(error: &str) -> Option<EditFailureKind> {
    match error {
        MONO_SWAP_ONLY_BALANCE => Some(EditFailureKind::MonoSwapOnNonBalance),
        MIXER_INVALID => Some(EditFailureKind::MixerStateInvalid),
        _ => None,
    }
}

/// Whether an edit changes what a prepared plan must rebuild. Value edits of
/// parameters with live mappings (gain/pan/mono/swap/compressor, sends,
/// strips) route through engine control instead; a send tap change always
/// rebuilds because it rewires prepared routing. `previous` is the graph
/// before the edit. Drivers whose backend lacks the live strip mapping
/// (the legacy fixed session chain) treat `SetMixer` as structural.
fn edit_affects_prepared_structure(edit: &GraphEdit, previous: &LogicalGraph) -> bool {
    match edit {
        GraphEdit::AddNode { .. }
        | GraphEdit::AddPluginNode { .. }
        | GraphEdit::RemoveNode(_)
        | GraphEdit::RemoveNodes(_)
        | GraphEdit::Connect { .. }
        | GraphEdit::ConnectReplacing { .. }
        | GraphEdit::ConnectBusInput { .. }
        | GraphEdit::Reconnect { .. }
        | GraphEdit::ReconnectBusInput { .. }
        | GraphEdit::Disconnect(_)
        | GraphEdit::AddBusInput(_)
        | GraphEdit::RemoveBusInput { .. }
        | GraphEdit::SetExports(_)
        | GraphEdit::CreateVirtualPlayback { .. }
        | GraphEdit::BindExport { .. }
        | GraphEdit::EditEqBand { .. }
        | GraphEdit::SetBuiltin { .. }
        | GraphEdit::ToggleChannelRoute { .. }
        | GraphEdit::BindSource { .. }
        | GraphEdit::BindOutput { .. }
        | GraphEdit::BindPlugin { .. }
        | GraphEdit::ClearBinding(_) => true,
        GraphEdit::SetSend { edge, params } => previous
            .get_edge(*edge)
            .is_ok_and(|edge| edge.params().tap != params.tap),
        GraphEdit::SetMixer { .. }
        | GraphEdit::SetStripGain { .. }
        | GraphEdit::SetEqPoint { .. }
        | GraphEdit::SetBuiltinParameter { .. }
        | GraphEdit::SetCompressor { .. }
        | GraphEdit::SetSidechainParameter { .. }
        | GraphEdit::SetDuckerBypass { .. }
        | GraphEdit::SetGateDuck { .. }
        | GraphEdit::SetGain { .. }
        | GraphEdit::SetPan { .. }
        | GraphEdit::SetMono { .. }
        | GraphEdit::SetSwap { .. }
        | GraphEdit::SetLabel { .. }
        | GraphEdit::EditMedia { .. }
        | GraphEdit::SetNodeTint { .. } => false,
    }
}

fn same_plugin_binding(
    before: &GraphSnapshot,
    nodes: &[GraphNodeState],
    graph: &LogicalGraph,
    node: NodeId,
) -> bool {
    let Some(state) = nodes.iter().find(|state| state.id == node) else {
        return false;
    };
    before
        .node(node)
        .is_some_and(|previous| previous.plugin == state.plugin)
        && before.graph.get_node(node).ok().map(|node| node.channels())
            == graph.get_node(node).ok().map(|node| node.channels())
}

impl ServiceGraph {
    /// Applies a validated edit and reports whether the prepared structure
    /// changed and a rebuild is required (see
    /// [`edit_affects_prepared_structure`]).
    pub fn edit(&mut self, edit: GraphEdit) -> Result<bool, String> {
        let before = self.snapshot.clone();
        let subject = edit_subject(&edit, &before.graph);
        let mut next = self.snapshot.clone();
        let result = edit_candidate(&mut next, edit.clone(), &self.plugin_library);
        if let Err(error) = result {
            let cause = error.to_string();
            self.record_error_with_subject(subject, &cause, node_state_failure_kind(&cause));
            return Err(cause);
        }
        if let Err(error) = next.graph.validate() {
            let cause = EditError::Core(error).to_string();
            self.record_error_with_subject(subject, &cause, None);
            return Err(cause);
        }
        if let Err(error) = super::validate_exports(&next.exports, &next.graph) {
            self.record_error_with_subject(subject, &error, None);
            return Err(error);
        }
        next.candidate_revision = next
            .candidate_revision
            .checked_add(1)
            .ok_or("The graph revision space is exhausted")?;
        next.last_error = None;
        let next_nodes = &next.nodes;
        let next_graph = &next.graph;
        let next_exports = &next.exports;
        next.faults.retain(|fault| {
            use crate::service::fault_causes::{
                PLUGIN_INIT_FAILED, SINK_UNBOUND, SOURCE_UNBOUND, is_plugin_preparation_cause,
            };
            let GraphSubject::Node(node) = fault.subject else {
                return false;
            };
            if is_plugin_preparation_cause(&fault.cause) || fault.cause == PLUGIN_INIT_FAILED {
                return same_plugin_binding(&before, next_nodes, next_graph, node);
            }
            if fault.cause == SOURCE_UNBOUND {
                return next_nodes
                    .iter()
                    .find(|entry| entry.id == node)
                    .is_some_and(|entry| entry.source.is_none())
                    && !next_exports
                        .iter()
                        .any(|export| export.binding == Some(node));
            }
            if fault.cause == SINK_UNBOUND {
                return next_nodes
                    .iter()
                    .find(|entry| entry.id == node)
                    .is_some_and(|entry| entry.output_endpoint_id.is_none())
                    && !next_exports
                        .iter()
                        .any(|export| export.binding == Some(node));
            }
            false
        });
        let structural = edit_affects_prepared_structure(&edit, &before.graph);
        if structural {
            // The engine will re-prepare these nodes; keep any still
            // pending ones so cards stay in the loading state.
            let mut pending: BTreeSet<NodeId> = next.preparing_nodes.drain(..).collect();
            match &subject {
                GraphSubject::Node(id) => {
                    pending.insert(*id);
                }
                GraphSubject::Route(source, destination) => {
                    pending.extend(node_of_port(&before.graph, *source));
                    pending.extend(node_of_port(&before.graph, *destination));
                }
                GraphSubject::Graph => {
                    // AddNode and export changes: the topology diff.
                    let before_nodes: BTreeSet<NodeId> =
                        before.graph.nodes().iter().map(|node| node.id()).collect();
                    pending.extend(
                        next.graph
                            .nodes()
                            .iter()
                            .map(|node| node.id())
                            .filter(|id| !before_nodes.contains(id)),
                    );
                }
            }
            match edit {
                GraphEdit::ConnectBusInput { source, .. } => {
                    pending.extend(node_of_port(&before.graph, source));
                }
                GraphEdit::Reconnect { edge, .. } | GraphEdit::ReconnectBusInput { edge, .. } => {
                    if let Ok(moved) = before.graph.get_edge(edge) {
                        pending.extend([moved.src(), moved.dst()]);
                    }
                }
                GraphEdit::RemoveNode(node) => {
                    pending.extend(surviving_downstream(&before.graph, &next.graph, node));
                }
                GraphEdit::RemoveNodes(ref nodes) => {
                    pending.extend(
                        nodes.iter().flat_map(|node| {
                            surviving_downstream(&before.graph, &next.graph, *node)
                        }),
                    );
                }
                GraphEdit::BindPlugin { node, .. } => {
                    // The bind's port sync drops the sidechain wires the
                    // freshly resolved descriptor no longer carries; their
                    // upstream nodes re-prepare like the neighbors of any
                    // other disconnect.
                    pending.extend(before.graph.edges().iter().filter_map(|edge| {
                        (edge.dst() == node && next.graph.get_edge(edge.id()).is_err())
                            .then_some(edge.src())
                    }));
                }
                _ => {}
            }
            pending.retain(|id| next.graph.get_node(*id).is_ok());
            next.preparing_nodes = pending.into_iter().collect();
        }
        self.journal.record(before, edit.undo_key());
        next.can_undo = !self.journal.undo.is_empty();
        next.can_redo = !self.journal.redo.is_empty();
        self.snapshot = next;
        // The accepted edit always advances the candidate revision, so this
        // is a real content change.
        self.bump();
        Ok(structural)
    }
}
