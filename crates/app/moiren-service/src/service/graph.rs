//! The service owns the editable topology. Pages receive immutable projections;
//! only validated transactions replace the candidate and native startup confirms it.
use super::{
    ExportIntent, InputSelection, MediaCard, MediaState, PluginAssignment, PluginLibrary,
    RecordingCard, SessionGeneration, SessionSpec, validate_exports,
};
use moiren_core::graph::{EdgeId, LogicalGraph, NodeId, NodeKind, PortId, SendParams};
mod candidate;
mod edit;
mod journal;
mod mixer;
mod preparation;
mod revisions;
mod sidechain;
// The persisted node-state and card-value domains (builtins, compressor,
// mixer, node state, fault subjects, validators) moved to moiren-app-model;
// this re-export keeps the `crate::service::` and `super::` paths stable.
pub(crate) use candidate::edit_parameter_values;
use candidate::node_of_port;
use journal::UndoJournal;
pub use moiren_app_model::{
    BuiltinState, CompressorParameter, CompressorState, GraphFault, GraphNodeState, GraphSubject,
    MixerModeLabel, MixerState, NODE_TINT_COUNT, channel_weights, validate_node_state,
};
pub use preparation::clock_master;
pub(super) use preparation::plugin_entry;
pub use sidechain::{BuiltinValue, DynamicsProcessor, SidechainParameter, SidechainValueError};

#[derive(Debug, Clone, PartialEq)]
pub struct GraphSnapshot {
    pub exports: Vec<ExportIntent>,
    pub graph: LogicalGraph,
    pub nodes: Vec<GraphNodeState>,
    pub candidate_revision: u64,
    /// Present only while the confirmed owner is running this topology.
    pub active_revision: Option<u64>,
    pub pending_revision: Option<u64>,
    pub last_error: Option<String>,
    /// Unresolved faults, including plugins that currently render silence.
    pub faults: Vec<GraphFault>,
    /// Whether the undo/redo journal can step back / forward right now.
    pub can_undo: bool,
    pub can_redo: bool,
    /// Nodes touched by structural edits since the last activation; the
    /// engine is re-preparing these, so cards show the loading state. An
    /// edit failure or activation clears the set.
    pub preparing_nodes: Vec<NodeId>,
    /// Generation advanced only by non-structural live plugin GUI state
    /// checkpoints so autosave and dirty checks track plugin knob changes
    /// without bumping `candidate_revision` or triggering graph rebuilds.
    /// Media playback cursor checkpoints (`checkpoint_media_current`)
    /// advance it the same way.
    pub plugin_state_generation: u64,
    /// Per-node structural plugin instance revisions (bumped on bind/preset
    /// reset/replace, left unchanged on live GUI state checkpoints).
    pub plugin_revisions: std::collections::BTreeMap<NodeId, u64>,
    /// Discrete recording card state attached by the snapshot assembler:
    /// phase and file name only. The ticking duration is deliberately absent
    /// so graph-page keys stay free of per-second values.
    pub recording: Vec<RecordingCard>,
    /// Discrete media playback card state attached by the snapshot
    /// assembler: phase, highlight and missing-file indexes only (no
    /// clocks), so graph-page keys stay free of per-tick values.
    pub media: Vec<MediaCard>,
}
impl GraphSnapshot {
    pub fn node(&self, id: NodeId) -> Option<&GraphNodeState> {
        self.nodes.iter().find(|node| node.id == id)
    }

    /// Whether any fault points at `id`: a `Node` subject names it directly,
    /// a `Route` subject through both of its endpoint ports. Mixer strip keys
    /// project this per capture, so it stays allocation-free.
    pub fn node_faulted(&self, id: NodeId) -> bool {
        self.faults
            .iter()
            .any(|fault| self.subject_points_at(fault.subject, id))
    }

    /// All faults pointing at `id`, in snapshot order. The one projection the
    /// inline error UI shares (graph card tooltip and badge popover, mixer
    /// strip hover banner), so subject→node resolution lives in exactly one
    /// place.
    pub fn faults_for_node(&self, id: NodeId) -> Vec<GraphFault> {
        self.faults
            .iter()
            .filter(|fault| self.subject_points_at(fault.subject, id))
            .cloned()
            .collect()
    }

    fn subject_points_at(&self, subject: GraphSubject, id: NodeId) -> bool {
        match subject {
            GraphSubject::Node(node) => node == id,
            GraphSubject::Route(source, destination) => {
                node_of_port(&self.graph, source) == Some(id)
                    || node_of_port(&self.graph, destination) == Some(id)
            }
            GraphSubject::Graph => false,
        }
    }

    /// Node kind of `id`, for surfaces that degrade gracefully when the
    /// topology row behind a state entry has already vanished.
    pub fn kind_of(&self, id: NodeId) -> Option<NodeKind> {
        self.graph.get_node(id).ok().map(|node| node.kind())
    }

    /// The primary node of `kind` paired with its state. Every layer that
    /// needs "the one Source/Sink/Gain/Pan" (UI selection, observation
    /// targets, meter wiring, preparation) must agree on this choice; see
    /// [`primary_node_of`] and [`GraphPreparation::primary_io_nodes`].
    pub fn node_of_kind(
        &self,
        kind: NodeKind,
    ) -> Option<(&moiren_core::graph::Node, &GraphNodeState)> {
        let node = primary_node_of(&self.graph, kind)?;
        Some((node, self.node(node.id())?))
    }
}

/// The primary node of `kind`: the first match in graph order. Node ids are
/// only ever appended, so this is also the lowest id — the same node the
/// meter bridge's former `min_by_key` scan and preparation's `min` resolved.
pub(crate) fn primary_node_of(
    graph: &LogicalGraph,
    kind: NodeKind,
) -> Option<&moiren_core::graph::Node> {
    graph.nodes().iter().find(|node| node.kind() == kind)
}

/// Single-field graph controls apply against the current candidate, so queued
/// gestures do not overwrite neighboring settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BuiltinParameter {
    DelayTime,
    DelayMix,
    EqFrequency(u8),
    EqGain(u8),
    GateThreshold,
    LimiterThreshold,
    DelayFeedback,
    EqQ(u8),
    GateAttack,
    GateRelease,
    GateHold,
    GateRange,
    LimiterRelease,
    LimiterInputGain,
    GateRatio,
    GateKnee,
    ExpanderThreshold,
    ExpanderAttack,
    ExpanderRelease,
    ExpanderHold,
    ExpanderRange,
    ExpanderRatio,
    ExpanderKnee,
    DuckerThreshold,
    DuckerDepth,
    DuckerAttack,
    DuckerHold,
    DuckerRelease,
    DuckerHysteresis,
}

impl BuiltinParameter {
    pub fn id(self) -> moiren_core::protocol::ParameterId {
        use moiren_engine::processor::{Delay, Ducker, Eq, Expander, Gate, Limiter};
        match self {
            Self::DelayTime => Delay::DELAY,
            Self::DelayMix => Delay::MIX,
            Self::EqFrequency(band) => Eq::frequency(band),
            Self::EqGain(band) => Eq::gain(band),
            Self::GateThreshold => Gate::THRESHOLD,
            Self::LimiterThreshold => Limiter::THRESHOLD,
            Self::DelayFeedback => Delay::FEEDBACK,
            Self::EqQ(band) => Eq::q(band),
            Self::GateAttack => Gate::ATTACK,
            Self::GateRelease => Gate::RELEASE,
            Self::GateHold => Gate::HOLD,
            Self::GateRange => Gate::RANGE,
            Self::LimiterRelease => Limiter::RELEASE,
            Self::LimiterInputGain => Limiter::INPUT_GAIN,
            Self::GateRatio => Gate::RATIO,
            Self::GateKnee => Gate::KNEE,
            Self::ExpanderThreshold => Expander::THRESHOLD,
            Self::ExpanderAttack => Expander::ATTACK,
            Self::ExpanderRelease => Expander::RELEASE,
            Self::ExpanderHold => Expander::HOLD,
            Self::ExpanderRange => Expander::RANGE,
            Self::ExpanderRatio => Expander::RATIO,
            Self::ExpanderKnee => Expander::KNEE,
            Self::DuckerThreshold => Ducker::THRESHOLD,
            Self::DuckerDepth => Ducker::DEPTH,
            Self::DuckerAttack => Ducker::ATTACK,
            Self::DuckerHold => Ducker::HOLD,
            Self::DuckerRelease => Ducker::RELEASE,
            Self::DuckerHysteresis => Ducker::HYSTERESIS,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EqBandEdit {
    Add(moiren_engine::processor::EqBand),
    Remove(u8),
    SetShape(u8, moiren_engine::processor::EqShape),
    SetSlope(u8, moiren_engine::processor::EqSlope),
    Toggle(u8),
}

#[derive(Debug, Clone, PartialEq)]
pub enum GraphEdit {
    SetExports(Vec<ExportIntent>),
    CreateVirtualPlayback {
        endpoint_id: moiren_engine::node::VirtualEndpointId,
        node: NodeId,
        name: String,
    },
    EditEqBand {
        node: NodeId,
        edit: EqBandEdit,
    },
    SetEqPoint {
        node: NodeId,
        band: u8,
        frequency_hz: f64,
        gain_db: Option<f64>,
    },
    SetBuiltin {
        node: NodeId,
        state: BuiltinState,
    },
    SetBuiltinParameter {
        node: NodeId,
        parameter: BuiltinParameter,
        value: f64,
    },
    ToggleChannelRoute {
        node: NodeId,
        output: usize,
        input: usize,
    },
    SetStripGain {
        node: NodeId,
        gain: f64,
    },
    SetCompressor {
        node: NodeId,
        parameter: CompressorParameter,
        value: f64,
    },
    /// One shared realtime-parameter channel for the dynamics processors'
    /// sidechain detector (design 27, R-ar/R-an): `processor` names the owner
    /// because the id resolution runs without the graph, and the value kind
    /// must fit the parameter (`BuiltinValue`, R-as) instead of coercing
    /// switches and the source choice through `f64`.
    SetSidechainParameter {
        node: NodeId,
        processor: DynamicsProcessor,
        parameter: SidechainParameter,
        value: BuiltinValue,
    },
    SetDuckerBypass {
        node: NodeId,
        enabled: bool,
    },
    /// The Gate's duck (invert) switch (design 27, S3a): a boolean edit like
    /// `SetMono`/`SetSwap` rather than a `BuiltinParameter`, so the float
    /// enum keeps carrying only the `f64` parameters (R-at).
    SetGateDuck {
        node: NodeId,
        enabled: bool,
    },
    ClearBinding(NodeId),
    SetMixer {
        node: NodeId,
        state: MixerState,
    },
    AddNode {
        kind: NodeKind,
        channels: usize,
    },
    /// Create a Plugin node with an initial plugin assignment and sanitized
    /// label in a single candidate revision and undo step.
    AddPluginNode {
        label: String,
        channels: usize,
        assignment: PluginAssignment,
    },
    RemoveNode(NodeId),
    /// Remove several nodes in one candidate revision and one undo step,
    /// in a stable order (sorted by id, duplicates collapsed) so the edit's
    /// identity does not depend on how the selection iterates. Everything
    /// each node would have released on its own — edges, the Bus inputs its
    /// outgoing wires occupied, its state and any export binding to it —
    /// goes into the same transaction; a failure on any node rejects the
    /// whole edit with the candidate intact.
    RemoveNodes(Vec<NodeId>),
    Connect {
        source: PortId,
        destination: PortId,
    },
    /// Connect that first displaces whatever currently feeds
    /// `destination`. Input ports are single-connection, so a drop on an
    /// occupied input reroutes it instead of failing: one candidate
    /// revision, one undo step, and if the connect half fails the whole
    /// candidate rolls back with the displaced edge intact.
    ConnectReplacing {
        source: PortId,
        destination: PortId,
    },
    /// Create a Bus input and connect it in the same candidate revision.
    ConnectBusInput {
        source: PortId,
        bus: NodeId,
    },
    /// Move an existing edge's destination, displacing whatever feeds the
    /// new one: the drag-a-wire-head-off-an-input gesture commits as one
    /// atomic edit, so a reroute is a single undo step and a failed
    /// connect half rolls the moved edge (and the displaced one) back
    /// exactly where they were.
    Reconnect {
        edge: EdgeId,
        destination: PortId,
    },
    /// Move an edge to a new Bus input, releasing its former Bus input.
    ReconnectBusInput {
        edge: EdgeId,
        bus: NodeId,
    },
    Disconnect(EdgeId),
    SetSend {
        edge: EdgeId,
        params: SendParams,
    },
    AddBusInput(NodeId),
    RemoveBusInput {
        node: NodeId,
        port: PortId,
    },
    SetLabel {
        node: NodeId,
        label: String,
    },
    SetNodeTint {
        node: NodeId,
        tint: Option<u8>,
    },
    SetGain {
        node: NodeId,
        gain: f64,
    },
    SetPan {
        node: NodeId,
        pan: f64,
    },
    SetMono {
        node: NodeId,
        mono: bool,
    },
    SetSwap {
        node: NodeId,
        swap: bool,
    },
    BindSource {
        node: NodeId,
        source: InputSelection,
    },
    BindOutput {
        node: NodeId,
        endpoint_id: String,
    },
    /// Assign a Plugin node's plugin (resolved by stable id against the
    /// service's plugin library at preparation time) or clear the
    /// assignment. Assignment is structural: it rebuilds the node's
    /// processor. `adapt_channels` also resizes the node to the assigned
    /// plugin's bus width as part of the same edit and undo step — the
    /// picker only proposes it when no connected route would strand (the
    /// core rejects a resize that would leave an edge width-mismatched), so
    /// a bind that cannot adapt safely keeps the preparation width fault as
    /// the presentation.
    BindPlugin {
        node: NodeId,
        assignment: Option<PluginAssignment>,
        adapt_channels: Option<usize>,
    },
    BindExport {
        endpoint_id: moiren_engine::node::VirtualEndpointId,
        node: Option<NodeId>,
    },
    /// Edit a Media Playlist node's content. Content never changes the prepared
    /// plan: no rebuild, no `preparing_nodes` entry.
    EditMedia {
        node: NodeId,
        edit: crate::service::media::MediaEdit,
    },
}

impl GraphEdit {
    /// Undo coalescing identity: rapid edits of the same control collapse
    /// into one undo step. `None` marks structural edits, which never
    /// coalesce with anything.
    fn undo_key(&self) -> Option<String> {
        match self {
            Self::SetCompressor {
                node, parameter, ..
            } => Some(format!("compressor:{node:?}:{}", parameter.label())),
            Self::SetSidechainParameter {
                node, parameter, ..
            } => Some(format!("sidechain:{node:?}:{parameter:?}")),
            Self::SetDuckerBypass { node, .. } => Some(format!("ducker-bypass:{node:?}")),
            Self::SetGateDuck { node, .. } => Some(format!("gate-duck:{node:?}")),
            Self::SetGain { node, .. } => Some(format!("gain:{node:?}")),
            Self::SetPan { node, .. } => Some(format!("pan:{node:?}")),
            Self::SetMono { node, .. } => Some(format!("mono:{node:?}")),
            Self::SetSwap { node, .. } => Some(format!("swap:{node:?}")),
            Self::SetSend { edge, .. } => Some(format!("send:{edge:?}")),
            Self::SetMixer { node, .. } => Some(format!("mixer:{node:?}")),
            Self::SetStripGain { node, .. } => Some(format!("strip-gain:{node:?}")),
            Self::SetBuiltinParameter {
                node, parameter, ..
            } => Some(format!("builtin:{node:?}:{parameter:?}")),
            Self::SetEqPoint { node, band, .. } => Some(format!("eq-point:{node:?}:{band}")),
            Self::SetBuiltin { node, .. } => Some(format!("builtin:{node:?}")),
            Self::SetLabel { node, .. } => Some(format!("label:{node:?}")),
            Self::SetNodeTint { node, .. } => Some(format!("tint:{node:?}")),
            Self::BindPlugin { node, .. } => Some(format!("plugin:{node:?}")),
            // Tapping through the play modes merges into one step; every
            // other playlist edit stays its own undo entry (`_ => None`).
            Self::EditMedia {
                node,
                edit: crate::service::media::MediaEdit::SetMode(_),
            } => Some(format!("media-mode:{node:?}")),
            _ => None,
        }
    }
}

/// Owned worker preparation input; no UI entity or native handle crosses here.
#[derive(Debug, Clone)]
pub struct GraphPreparation {
    pub exports: Vec<ExportIntent>,
    pub graph: LogicalGraph,
    pub nodes: Vec<GraphNodeState>,
    pub revision: u64,
    pub plugin_revisions: std::collections::BTreeMap<NodeId, u64>,
    /// The plugin library Plugin-node assignments resolve against; the
    /// lifecycle caller stamps the service's current snapshot in before
    /// translating to an engine project.
    pub plugins: std::sync::Arc<PluginLibrary>,
}
pub struct ServiceGraph {
    snapshot: GraphSnapshot,
    journal: UndoJournal,
    pending_generation: Option<SessionGeneration>,
    /// The plugin library a `BindPlugin` edit resolves its assignment's
    /// descriptor against for the atomic port sync. The context stamps its
    /// current library in on every swap (see [`Self::set_plugin_library`]),
    /// so the edit-time view never diverges from the preparation-time one.
    /// `ServiceContext::replace_plugins` is the only production entry that
    /// swaps the library; assigning `ServiceContext::plugins` directly
    /// would leave this copy stale.
    plugin_library: std::sync::Arc<PluginLibrary>,
    /// Content token for the snapshot publisher: bumped by every mutation
    /// that can change the projected [`GraphSnapshot`]. The service loop
    /// compares this instead of rebuilding the graph projection every
    /// round, so each mutation path in this file must keep its bump in
    /// step with the writes it performs.
    state_epoch: u64,
}
impl Default for ServiceGraph {
    fn default() -> Self {
        // Default stereo session graph: direct input -> output.
        let mut graph = moiren_core::graph::LogicalGraph::new();
        let source = graph
            .create_node(NodeKind::Source, 2)
            .expect("default stereo source");
        let sink = graph
            .create_node(NodeKind::Sink, 2)
            .expect("default stereo sink");
        graph
            .connect(
                graph.get_node(source).unwrap().outputs()[0].id(),
                graph.get_node(sink).unwrap().inputs()[0].id(),
                moiren_core::graph::SendParams::default(),
            )
            .expect("default stereo route");
        let nodes = graph
            .nodes()
            .iter()
            .map(|node| GraphNodeState {
                id: node.id(),
                label: default_label(node.kind()).into(),
                gain: 1.0,
                pan: 0.0,
                mono: false,
                swap: false,
                // Startup stays muted until a session or the user sets a gain:
                // paths that never call `configure_session` (ASIO, missing
                // defaults) run this graph directly.
                mixer: if node.kind() == NodeKind::Sink {
                    MixerState {
                        gain: 0.0,
                        ..MixerState::default()
                    }
                } else {
                    MixerState::default()
                },
                compressor: CompressorState::default(),
                builtin: BuiltinState::for_kind(node.kind()),
                source: (node.kind() == NodeKind::Source).then_some(InputSelection::Tone {
                    frequency_hz: 440.0,
                }),
                output_endpoint_id: None,
                plugin: None,
                tint: None,
                media: (node.kind() == NodeKind::MediaPlaylist).then_some(MediaState::empty()),
            })
            .collect();
        Self {
            snapshot: GraphSnapshot {
                exports: Vec::new(),
                graph,
                nodes,
                candidate_revision: 1,
                active_revision: None,
                pending_revision: None,
                last_error: None,
                faults: Vec::new(),
                can_undo: false,
                can_redo: false,
                preparing_nodes: Vec::new(),
                plugin_state_generation: 0,
                plugin_revisions: std::collections::BTreeMap::new(),
                recording: Vec::new(),
                media: Vec::new(),
            },
            journal: UndoJournal::default(),
            pending_generation: None,
            plugin_library: super::plugins::empty_library(),
            state_epoch: 0,
        }
    }
}
/// Default label for freshly created nodes. A Source/Sink node still carrying
/// its default label follows the bound device name in presentation instead.
///
/// Ratified: labels are user-editable data, not UI chrome, so the canonical
/// stored strings are intentionally English and are never localized — only
/// genuinely translatable chrome goes through `t!`.
pub fn default_label(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Source => "Input",
        NodeKind::Sink => "Output",
        NodeKind::Gain => "Gain",
        NodeKind::Pan => "Balance",
        NodeKind::Bus => "Bus",
        NodeKind::Compressor => "Compressor",
        NodeKind::Eq => "EQ",
        NodeKind::Gate => "Gate",
        NodeKind::Expander => "Expander",
        NodeKind::Ducker => "Ducker",
        NodeKind::Limiter => "Limiter",
        NodeKind::Delay => "Delay",
        NodeKind::ChannelMapper => "Channel Mapper",
        NodeKind::Recorder => "Recorder",
        NodeKind::MediaPlaylist => "Media playlist",
        NodeKind::Meter => "Meter",
        NodeKind::SpectrumAnalyzer => "Spectrum Analyzer",
        NodeKind::ChannelSplitter => "Channel Splitter",
        NodeKind::Plugin => "Plugin",
    }
}
impl ServiceGraph {
    pub fn snapshot(&self) -> GraphSnapshot {
        self.snapshot.clone()
    }
    /// Shared view of the current snapshot for read-only projections. Poll
    /// paths that only inspect a field or feed `statuses` must take this
    /// instead of the deep [`ServiceGraph::snapshot`] copy.
    pub fn snapshot_ref(&self) -> &GraphSnapshot {
        &self.snapshot
    }
    /// Light revision accessors: reading one field must not pay the full
    /// snapshot deep copy.
    pub fn candidate_revision(&self) -> u64 {
        self.snapshot.candidate_revision
    }
    pub fn active_revision(&self) -> Option<u64> {
        self.snapshot.active_revision
    }
    pub fn pending_revision(&self) -> Option<u64> {
        self.snapshot.pending_revision
    }
    /// Content token advanced by every snapshot mutation below.
    pub fn state_epoch(&self) -> u64 {
        self.state_epoch
    }
    fn bump(&mut self) {
        self.state_epoch = self.state_epoch.wrapping_add(1);
    }
    pub fn preparation(&self) -> GraphPreparation {
        GraphPreparation {
            exports: self.snapshot.exports.clone(),
            graph: self.snapshot.graph.clone(),
            nodes: self.snapshot.nodes.clone(),
            revision: self.snapshot.candidate_revision,
            plugin_revisions: self.snapshot.plugin_revisions.clone(),
            plugins: super::plugins::empty_library(),
        }
    }
    /// Borrowed mixer-strip projection avoiding a full graph clone on live edits.
    pub(crate) fn mixer_configs(&self) -> Vec<(NodeId, moiren_engine::processor::StripConfig)> {
        mixer::mixer_configs(&self.snapshot.graph, &self.snapshot.nodes)
    }
    /// Borrowed primary Gain/Pan lookup avoiding a full graph clone.
    pub(crate) fn gain_pan_nodes(&self) -> Option<(NodeId, NodeId)> {
        preparation::gain_pan_nodes(&self.snapshot.graph)
    }

    /// Stamp the current plugin library into the graph domain: `BindPlugin`
    /// resolves the assigned plugin's descriptor against it for the atomic
    /// port sync. The context calls this whenever it swaps its library, so
    /// edit-time resolution and preparation-time resolution agree. Tests
    /// that need a library reach this either through
    /// `ServiceContext::replace_plugins` or directly when driving a bare
    /// `ServiceGraph`.
    pub(super) fn set_plugin_library(&mut self, library: std::sync::Arc<PluginLibrary>) {
        self.plugin_library = library;
    }

    /// Persist a live plugin GUI state checkpoint without bumping
    /// `candidate_revision`, adding an undo entry, or bumping the node's
    /// structural `plugin_revisions` entry. Returns `true` when state changed.
    pub(crate) fn checkpoint_plugin_state(&mut self, node: NodeId, bytes: Vec<u8>) -> bool {
        if bytes.len() > 16 * 1024 * 1024 || self.snapshot.preparing_nodes.contains(&node) {
            return false;
        }
        let Some(entry) = self
            .snapshot
            .nodes
            .iter_mut()
            .find(|entry| entry.id == node)
        else {
            return false;
        };
        let Some(plugin) = entry.plugin.as_mut() else {
            return false;
        };
        if plugin.preset.as_deref() == Some(bytes.as_slice()) && plugin.preset_program.is_none() {
            return false;
        }
        plugin.preset = Some(bytes);
        plugin.preset_program = None;
        self.snapshot.plugin_state_generation =
            self.snapshot.plugin_state_generation.wrapping_add(1);
        self.bump();
        true
    }

    /// Record which track the player is on without bumping
    /// `candidate_revision`, adding an undo entry, or marking the node as
    /// preparing. `current` is an index into the active playlist; `None`
    /// means nothing selected. Returns `true` when state changed.
    pub fn checkpoint_media_current(&mut self, node: NodeId, current: Option<usize>) -> bool {
        let Some(entry) = self
            .snapshot
            .nodes
            .iter_mut()
            .find(|entry| entry.id == node)
        else {
            return false;
        };
        let Some(media) = entry.media.as_mut() else {
            return false;
        };
        // A cursor past the end of the active list would fail validation, so
        // a stale checkpoint from a shrinking playlist is dropped instead.
        if let Some(index) = current
            && index >= media.active().map_or(0, |list| list.tracks.len())
        {
            return false;
        }
        if media.current == current {
            return false;
        }
        media.current = current;
        self.snapshot.plugin_state_generation =
            self.snapshot.plugin_state_generation.wrapping_add(1);
        self.bump();
        true
    }
    pub fn record_error(&mut self, error: impl ToString) {
        let error = error.to_string();
        self.record_fault(GraphFault {
            subject: GraphSubject::Graph,
            cause: error.clone(),
            hint: None,
        });
        if self.snapshot.last_error.as_deref() != Some(error.as_str()) {
            self.snapshot.last_error = Some(error);
            self.bump();
        }
    }
    /// Record a fault whose subject is already known (a rejected edit names
    /// its own channel or route). A structured failure kind adds the
    /// catalogued hint; causes without one carry no hint.
    pub(crate) fn record_error_with_subject(
        &mut self,
        subject: GraphSubject,
        error: &str,
        kind: Option<crate::service::fault_causes::EditFailureKind>,
    ) {
        self.record_fault(GraphFault {
            subject,
            cause: error.to_string(),
            hint: kind
                .map(crate::service::fault_causes::edit_hint)
                .map(str::to_string),
        });
        if self.snapshot.last_error.as_deref() != Some(error) {
            self.snapshot.last_error = Some(error.to_string());
            self.bump();
        }
    }
    /// Returns whether the fault was new content; duplicate faults are
    /// dropped without changing the snapshot.
    pub fn record_fault(&mut self, fault: GraphFault) -> bool {
        let fresh = !self
            .snapshot
            .faults
            .iter()
            .any(|existing| existing.subject == fault.subject && existing.cause == fault.cause);
        if fresh {
            self.snapshot.faults.push(fault);
            self.bump();
        }
        fresh
    }
    pub(super) fn replace_preparation_faults(&mut self, faults: Vec<GraphFault>) {
        use super::fault_causes::is_nonfatal_preparation_cause;
        if self
            .snapshot
            .faults
            .iter()
            .filter(|fault| is_nonfatal_preparation_cause(&fault.cause))
            .eq(&faults)
        {
            return;
        }
        self.retain_faults(|fault| !is_nonfatal_preparation_cause(&fault.cause));
        if !faults.is_empty() {
            self.snapshot.faults.extend(faults);
            self.bump();
        }
    }

    pub(super) fn retain_faults(&mut self, keep: impl FnMut(&GraphFault) -> bool) {
        let before = self.snapshot.faults.len();
        self.snapshot.faults.retain(keep);
        if self.snapshot.faults.len() != before {
            self.bump();
        }
    }

    pub fn configure_session(&mut self, spec: &SessionSpec) -> Result<(), String> {
        spec.validate().map_err(|e| e.to_string())?;
        let preparation = self.preparation();
        let (source, output) = preparation.primary_io_nodes()?;
        // The legacy session summary binds both endpoints; a one-sided graph
        // cannot carry it (the always-on graph path has no such requirement).
        let (Some(source), Some(output)) = (source, output) else {
            return Err("The graph needs a Source node and a Sink node".into());
        };
        let mut next = self.snapshot.clone();
        for state in &mut next.nodes {
            if state.id == source {
                state.source = Some(spec.source.clone());
            }
            if state.id == output {
                state.output_endpoint_id = Some(spec.output_endpoint_id.clone());
            }
        }
        if let Some((gain, pan)) = preparation.gain_pan_nodes() {
            next.nodes
                .iter_mut()
                .find(|s| s.id == gain)
                .expect("gain state")
                .gain = spec.gain;
            next.nodes
                .iter_mut()
                .find(|s| s.id == pan)
                .expect("pan state")
                .pan = spec.pan;
        } else if let Some(sink) = next.nodes.iter_mut().find(|s| s.id == output) {
            // Preserve muted startup and session gain/pan intent on the direct
            // input -> output default graph via the primary Sink's strip.
            sink.mixer.gain = spec.gain;
            sink.mixer.balance = spec.pan;
        }
        if next != self.snapshot {
            next.candidate_revision = next
                .candidate_revision
                .checked_add(1)
                .ok_or("The graph revision space is exhausted")?;
            next.last_error = None;
            self.snapshot = next;
            self.bump();
        }
        Ok(())
    }
    /// Only legacy sessions have a two-endpoint summary. The managed host uses
    /// the validated EngineProject for virtual or mixed graph resource intent.
    /// A project paced by the virtual clock (no physical master output), a
    /// one-sided graph, or one whose primary IO is a virtual export boundary
    /// has no summary at all.
    pub(crate) fn managed_session_spec(
        &self,
        current: Option<&SessionSpec>,
    ) -> Result<Option<SessionSpec>, String> {
        let prep = self.preparation();
        let (source, output) = prep.primary_io_nodes()?;
        if clock_master(&prep.graph, &prep.nodes, &prep.exports).is_none() {
            return Ok(None);
        }
        let (Some(source), Some(output)) = (source, output) else {
            return Ok(None);
        };
        if self
            .snapshot
            .node(source)
            .and_then(|s| s.source.as_ref())
            .is_none()
            || self
                .snapshot
                .node(output)
                .and_then(|s| s.output_endpoint_id.as_ref())
                .is_none()
        {
            return Ok(None);
        }
        if prep
            .exports
            .iter()
            .any(|export| matches!(export.binding, Some(node) if node == source || node == output))
        {
            return Ok(None);
        }
        Ok(Some(self.session_spec(current)?))
    }
    pub fn session_spec(&self, current: Option<&SessionSpec>) -> Result<SessionSpec, String> {
        let prep = self.preparation();
        let (source, output) = prep.primary_io_nodes()?;
        let source = source
            .and_then(|node| self.snapshot.node(node))
            .and_then(|s| s.source.clone())
            .ok_or("Choose an input resource")?;
        let output_endpoint_id = output
            .and_then(|node| self.snapshot.node(node))
            .and_then(|s| s.output_endpoint_id.clone())
            .ok_or("Choose an output device")?;
        let mut spec = current.cloned().unwrap_or(SessionSpec {
            source: source.clone(),
            output_endpoint_id: output_endpoint_id.clone(),
            gain: 1.0,
            pan: 0.0,
            max_block_frames: 256,
        });
        spec.source = source;
        spec.output_endpoint_id = output_endpoint_id;
        if let Some((gain, pan)) = prep.gain_pan_nodes() {
            spec.gain = self.snapshot.node(gain).expect("gain state").gain.min(1.0);
            spec.pan = self.snapshot.node(pan).expect("pan state").pan;
        } else if let Some(sink) = output.and_then(|node| self.snapshot.node(node)) {
            spec.gain = sink.mixer.gain.min(1.0);
            spec.pan = sink.mixer.balance;
        }
        spec.validate().map_err(|e| e.to_string())?;
        Ok(spec)
    }
}
#[cfg(test)]
mod tests;
