use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum GraphError {
    #[error("no such node in the graph")]
    NodeNotFound,
    #[error("no such port in the graph or the specified node")]
    PortNotFound,
    #[error("no such edge in the graph")]
    EdgeNotFound,
    #[error("port ID or per-node port index capacity exhausted")]
    TooManyPorts,
    #[error("node ID capacity exhausted")]
    TooManyNodes,
    #[error("edge ID capacity exhausted")]
    TooManyEdges,
    #[error("channel count is zero or unsupported by the node kind")]
    InvalidChannelCount,
    #[error("source and destination channel counts differ")]
    ChannelMismatch,
    #[error("edges must connect an output port to an input port")]
    PortDirectionMismatch,
    #[error("the input port already has an incoming edge")]
    InputAlreadyConnected,
    #[error("the connection would create a cycle")]
    CycleDetected,
    #[error(
        "only Bus inputs can be added or removed independently, and only Plugin ports can be synced"
    )]
    FixedPortLayout,
    #[error("disconnect the port before removing it")]
    PortConnected,
    #[error("this width change would strand connected routes; disconnect them first")]
    StrandedEdges,
    #[error("gain must be finite and nonnegative, pan must be finite in [-1, 1]")]
    InvalidSendParameters,
    #[error("node layout or graph object identity violates the model contract")]
    InvalidNodeLayout,
}

#[derive(Debug, PartialEq, PartialOrd, Ord, Eq, Clone, Copy, Hash)]
pub struct NodeId(pub(super) u64);
#[derive(Debug, PartialEq, PartialOrd, Ord, Eq, Clone, Copy, Hash)]
pub struct EdgeId(pub(super) u64);
#[derive(Debug, PartialEq, PartialOrd, Ord, Eq, Clone, Copy, Hash)]
pub struct PortId(pub(super) u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Source,
    Sink,
    Gain,
    /// Linked peak compressor with main and sidechain inputs plus one
    /// output of matching nominal width.
    Compressor,
    /// Parametric equalizer.
    Eq,
    /// Linked peak downward expander/gate.
    Gate,
    /// Fixed-depth attenuation triggered only by an external sidechain.
    Ducker,
    /// Downward expansion with optional external detection.
    Expander,
    /// Zero-latency linked peak limiter.
    Limiter,
    /// Stateful delay line with one input and output.
    Delay,
    Bus,
    /// Stereo balance with one stereo input and output.
    Pan,
    /// Static channel routing/mixing matrix.
    ChannelMapper,
    /// One multichannel input and one mono output for each input channel.
    ChannelSplitter,
    /// Pass-through node whose prepared backend may consume recorded blocks.
    Recorder,
    /// File-backed media playlist source with one output and no inputs.
    MediaPlaylist,
    /// Pass-through node with a level measurement tap.
    Meter,
    /// Pass-through node with a spectrum measurement tap.
    SpectrumAnalyzer,
    /// Third-party plugin instance (CLAP/VST2/VST3) loaded by the engine.
    Plugin,
}

impl NodeKind {
    pub(super) fn validate_channels(self, channels: usize) -> Result<(), GraphError> {
        if channels == 0 || (self == Self::Pan && channels != 2) {
            return Err(GraphError::InvalidChannelCount);
        }
        Ok(())
    }
    /// Width of each stream controlled by a node's shared channel strip:
    /// the layout's first output, or the channel count itself when the kind
    /// declares no output (Sink). Computed without building a layout, so the
    /// match below and `port_layout` are two parallel facts; the equivalence
    /// unit test pins them together.
    pub fn strip_channels(self, channels: usize) -> usize {
        match self {
            Self::Source
            | Self::Sink
            | Self::Bus
            | Self::Gain
            | Self::Compressor
            | Self::Eq
            | Self::Gate
            | Self::Ducker
            | Self::Expander
            | Self::Limiter
            | Self::Delay
            | Self::Pan
            | Self::ChannelMapper
            | Self::Recorder
            | Self::MediaPlaylist
            | Self::Meter
            | Self::SpectrumAnalyzer
            | Self::Plugin => channels,
            // `port_layout` declares one mono output per channel, so the
            // first output is `Exact(1)` whenever one exists. Zero channels
            // is never a valid node width; its empty output list makes
            // `map_or` fall back to `channels`, which this guard mirrors.
            Self::ChannelSplitter if channels == 0 => channels,
            Self::ChannelSplitter => 1,
        }
    }

    /// Declarative port layout: the single source of truth for which ports
    /// a kind carries at `channels`, how wide they are, and which input a
    /// Bus may append. Port creation and `validate` read from it. Strip
    /// width is maintained in parallel by `strip_channels`, which must stay
    /// allocation-free on the UI render path; the equivalence unit test pins
    /// the two facts together.
    pub(super) fn port_layout(self, channels: usize) -> PortLayout {
        match self {
            Self::Source | Self::MediaPlaylist => PortLayout {
                inputs: Vec::new(),
                outputs: vec![PortSpec::main(ChannelConstraint::Exact(channels))],
                appendable_input: None,
            },
            Self::Sink => PortLayout {
                inputs: vec![PortSpec::main(ChannelConstraint::Exact(channels))],
                outputs: Vec::new(),
                appendable_input: None,
            },
            Self::Bus => PortLayout {
                // Created without inputs; same-spec inputs are appended one
                // by one afterwards, all matching the output width.
                inputs: Vec::new(),
                outputs: vec![PortSpec::main(ChannelConstraint::Exact(channels))],
                appendable_input: Some(PortSpec::main(ChannelConstraint::Exact(channels))),
            },
            Self::ChannelSplitter => PortLayout {
                inputs: vec![PortSpec::main(ChannelConstraint::Exact(channels))],
                outputs: vec![PortSpec::main(ChannelConstraint::Exact(1)); channels],
                appendable_input: None,
            },
            // The builtin dynamics nodes carry a dedicated sidechain input
            // (design 27): its nominal width follows the shared channel
            // strip, and plugin nodes get theirs from `sync_plugin_ports`
            // instead.
            Self::Compressor | Self::Gate | Self::Ducker | Self::Expander | Self::Limiter => {
                PortLayout {
                    inputs: vec![
                        PortSpec::main(ChannelConstraint::Exact(channels)),
                        PortSpec::sidechain(ChannelConstraint::Any { nominal: channels }),
                    ],
                    outputs: vec![PortSpec::main(ChannelConstraint::Exact(channels))],
                    appendable_input: None,
                }
            }
            Self::Gain
            | Self::Pan
            | Self::Eq
            | Self::Delay
            | Self::ChannelMapper
            | Self::Recorder
            | Self::Meter
            | Self::SpectrumAnalyzer
            | Self::Plugin => PortLayout {
                inputs: vec![PortSpec::main(ChannelConstraint::Exact(channels))],
                outputs: vec![PortSpec::main(ChannelConstraint::Exact(channels))],
                appendable_input: None,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortRole {
    Input,
    Output,
}

/// Semantic class of a port. Declarative layouts contain `Main` ports plus
/// the builtin dynamics nodes' sidechain input; plugin node sidechains are
/// created by `LogicalGraph::sync_plugin_ports` (design 27).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PortKind {
    #[default]
    Main,
    /// Dedicated sidechain input: declared on the builtin dynamics nodes,
    /// created on plugin nodes by `LogicalGraph::sync_plugin_ports`.
    Sidechain,
}

/// A port's channel-count policy and the single source of truth for its
/// width. `Exact` pins the width; `Any` is reserved for sidechain ports,
/// which accept any nonzero upstream width (design 27).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelConstraint {
    Exact(usize),
    /// Accepts any nonzero width; `nominal` is the declared reference width
    /// for display and default adaptation, never a connection limit.
    Any {
        nominal: usize,
    },
}
impl ChannelConstraint {
    /// The width a port carrying this constraint presents.
    pub fn channels(self) -> usize {
        match self {
            Self::Exact(width) => width,
            Self::Any { nominal } => nominal,
        }
    }
}

/// One port position in a [`PortLayout`]: semantic kind plus width policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PortSpec {
    pub(super) kind: PortKind,
    pub(super) constraint: ChannelConstraint,
}
impl PortSpec {
    /// A declared `Main` position; sidechain positions use
    /// [`Self::sidechain`].
    const fn main(constraint: ChannelConstraint) -> Self {
        Self {
            kind: PortKind::Main,
            constraint,
        }
    }
    /// A declared sidechain position; today only the builtin dynamics
    /// layouts carry one. `sync_plugin_ports` builds plugin sidechain inputs
    /// the same way.
    const fn sidechain(constraint: ChannelConstraint) -> Self {
        Self {
            kind: PortKind::Sidechain,
            constraint,
        }
    }
}

/// The declared port set of a [`NodeKind`] at a given channel count, shared
/// by port creation and `validate`. Strip width is derived separately by
/// `strip_channels` without allocating this layout; the equivalence test
/// keeps both in sync. Bus inputs are uncounted: the layout declares the
/// spec appended inputs must carry instead of a fixed list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PortLayout {
    pub(super) inputs: Vec<PortSpec>,
    pub(super) outputs: Vec<PortSpec>,
    /// Spec every dynamically appended input must carry; `None` when the
    /// kind has no dynamic inputs beyond the fixed list.
    pub(super) appendable_input: Option<PortSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    pub(super) id: PortId,
    pub(super) role: PortRole,
    pub(super) kind: PortKind,
    pub(super) constraint: ChannelConstraint,
}
impl Port {
    pub fn id(&self) -> PortId {
        self.id
    }
    pub fn role(&self) -> PortRole {
        self.role
    }
    /// Semantic class of this port; `Sidechain` on the builtin dynamics
    /// nodes' declared layout and on plugin input ports created by
    /// `sync_plugin_ports`.
    pub fn kind(&self) -> PortKind {
        self.kind
    }
    /// Width of the stream this port carries, derived from its constraint.
    pub fn channels(&self) -> usize {
        self.constraint.channels()
    }
    /// The port's channel-count policy — the single width truth.
    pub fn constraint(&self) -> ChannelConstraint {
        self.constraint
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub(super) id: NodeId,
    pub(super) kind: NodeKind,
    pub(super) channels: usize,
    pub(super) inputs: Vec<Port>,
    pub(super) outputs: Vec<Port>,
}
impl Node {
    pub fn id(&self) -> NodeId {
        self.id
    }
    pub fn kind(&self) -> NodeKind {
        self.kind
    }
    pub fn channels(&self) -> usize {
        self.channels
    }
    /// Width of the streams a shared channel strip controls independently.
    pub fn strip_channels(&self) -> usize {
        self.kind.strip_channels(self.channels)
    }
    pub fn inputs(&self) -> &[Port] {
        &self.inputs
    }
    pub fn outputs(&self) -> &[Port] {
        &self.outputs
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SendTap {
    PreFader,
    #[default]
    PostFader,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SendParams {
    /// Linear amplitude, preserving headroom. No arbitrary upper gain limit.
    pub gain: f64,
    /// -1 = left, 0 = center, 1 = right; interpreted by future route lowering.
    pub pan: f64,
    pub mute: bool,
    pub tap: SendTap,
}
impl Default for SendParams {
    fn default() -> Self {
        Self {
            gain: 1.0,
            pan: 0.0,
            mute: false,
            tap: SendTap::PostFader,
        }
    }
}
impl SendParams {
    pub fn validate(self) -> Result<(), GraphError> {
        if !self.gain.is_finite()
            || self.gain < 0.0
            || !self.pan.is_finite()
            || !(-1.0..=1.0).contains(&self.pan)
        {
            return Err(GraphError::InvalidSendParameters);
        }
        Ok(())
    }
}

/// One routing edge, including its send parameters. No parallel Send identity.
#[derive(Debug, Clone, PartialEq)]
pub struct Edge {
    pub(super) id: EdgeId,
    pub(super) src: NodeId,
    pub(super) dst: NodeId,
    pub(super) src_port: PortId,
    pub(super) dst_port: PortId,
    pub(super) params: SendParams,
}
impl Edge {
    pub fn id(&self) -> EdgeId {
        self.id
    }
    pub fn src(&self) -> NodeId {
        self.src
    }
    pub fn dst(&self) -> NodeId {
        self.dst
    }
    pub fn src_port(&self) -> PortId {
        self.src_port
    }
    pub fn dst_port(&self) -> PortId {
        self.dst_port
    }
    pub fn params(&self) -> &SendParams {
        &self.params
    }
}
