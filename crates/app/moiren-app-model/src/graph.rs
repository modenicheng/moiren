//! Candidate node state: the validated per-node values that travel with the
//! graph topology — one plain struct per node plus the single validation
//! source every admitting layer (candidate edits, session preparation and
//! project documents) routes through.

use moiren_core::graph::{NodeId, NodeKind, PortId};
use moiren_engine::processor::SidechainSettings;

use super::builtin::BuiltinState;
use super::compressor::CompressorState;
use super::media::MediaState;
use super::mixer::MixerState;
use super::model::InputSelection;
use super::plugins::PluginAssignment;

#[derive(Debug, Clone, PartialEq)]
pub struct GraphNodeState {
    pub id: NodeId,
    pub label: String,
    pub gain: f64,
    pub pan: f64,
    pub mono: bool,
    pub swap: bool,
    pub mixer: MixerState,
    pub compressor: CompressorState,
    pub builtin: BuiltinState,
    pub source: Option<InputSelection>,
    pub output_endpoint_id: Option<String>,
    /// The Plugin node's assignment, resolved against the service's plugin
    /// library at preparation time; `None` on every other kind.
    pub plugin: Option<PluginAssignment>,
    /// User-chosen card tint as an index into the fixed theme palette
    /// (see [`NODE_TINT_COUNT`]); `None` keeps the category tint.
    pub tint: Option<u8>,
    /// The Media playlist node's playlists; `None` on every other kind.
    pub media: Option<MediaState>,
}

impl GraphNodeState {
    /// The sidechain detector front end a dynamics node of `kind` carries
    /// (design 27): the Compressor keeps its copy on `compressor.sidechain`,
    /// the other dynamics kinds inside their builtin settings. `None` for
    /// every other kind, and for a dynamics kind whose builtin state is not
    /// the matching variant. This is the *request*; the source the engine
    /// actually used is an observation, never read from here.
    pub fn sidechain(&self, kind: NodeKind) -> Option<&SidechainSettings> {
        match kind {
            NodeKind::Compressor => {
                matches!(self.builtin, BuiltinState::None).then_some(&self.compressor.sidechain)
            }
            NodeKind::Ducker => self.builtin.ducker().map(|settings| &settings.sidechain),
            NodeKind::Gate => self.builtin.gate().map(|settings| &settings.sidechain),
            NodeKind::Expander => self.builtin.expander().map(|settings| &settings.sidechain),
            NodeKind::Limiter => self.builtin.limiter().map(|settings| &settings.sidechain),
            _ => None,
        }
    }
}

/// How many entries the node tint palette has. The palette itself is a
/// UI concern; the service only guards the index.
pub const NODE_TINT_COUNT: u8 = 8;

/// Where a fault points, in user-visible terms: a channel strip, a route
/// between two ports, or the project as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphSubject {
    Node(NodeId),
    Route(PortId, PortId),
    Graph,
}

/// A rustc-style fault: what is wrong, where, and how to fix it. Causes are
/// user language and never describe internal runtime state.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphFault {
    pub subject: GraphSubject,
    pub cause: String,
    pub hint: Option<String>,
}

/// Validation messages that double as fault-cause catalog keys: the
/// session/restore paths surface them verbatim, and the app's i18n ledger
/// keeps both strings resolvable in the shipped catalog.
pub const MIXER_INVALID: &str = "Mixer gain or channel mode is invalid";
pub const MONO_SWAP_ONLY_BALANCE: &str = "Mono and Swap only apply to Balance nodes";

/// Single source for per-node candidate-state domains. Every layer that
/// admits graph state — candidate edits, session preparation, and project
/// documents — routes through here; callers keep their own location context
/// for error reporting but never restate the rules or their messages.
pub fn validate_node_state(
    state: &GraphNodeState,
    kind: NodeKind,
    input_channels: usize,
    channels: usize,
) -> Result<(), String> {
    state.builtin.validate(kind, input_channels, channels)?;
    if kind != NodeKind::Pan && (state.mono || state.swap) {
        return Err(MONO_SWAP_ONLY_BALANCE.into());
    }
    if !state.compressor.valid() {
        return Err("Compressor parameters are outside their valid range".into());
    }
    if !state.mixer.valid(kind.strip_channels(channels)) {
        return Err(MIXER_INVALID.into());
    }
    if state.label.trim().is_empty() || state.label.len() > 256 || state.label.contains('\0') {
        return Err("Node names cannot be empty and are limited to 256 bytes".into());
    }
    if !state.gain.is_finite() || !(0.0..=16.0).contains(&state.gain) {
        return Err("The Gain node's gain must be a finite value in 0..16".into());
    }
    if !state.pan.is_finite() || !(-1.0..=1.0).contains(&state.pan) {
        return Err("The Balance node's position must be a finite value in -1..1".into());
    }
    if let Some(source) = &state.source {
        if kind != NodeKind::Source {
            return Err("Only Source nodes can bind an input source".into());
        }
        source
            .validate()
            .map_err(|_| "The input source configuration is invalid".to_string())?;
    }
    if let Some(output) = &state.output_endpoint_id
        && (kind != NodeKind::Sink || output.is_empty() || output.contains('\0'))
    {
        return Err("Only Sink nodes can bind a valid output device".into());
    }
    if let Some(plugin) = &state.plugin {
        if kind != NodeKind::Plugin {
            return Err("Only Plugin nodes can carry a plugin assignment".into());
        }
        // Library keys are short printable composites; the bound is generous.
        if plugin.id.trim().is_empty() || plugin.id.len() > 1024 || plugin.id.contains('\0') {
            return Err("The plugin assignment id is invalid".into());
        }
        if plugin
            .preset
            .as_ref()
            .is_some_and(|preset| preset.len() > 16 * 1024 * 1024)
        {
            return Err("The plugin preset is too large".into());
        }
        // The two preset forms resolve differently (state chunk vs factory
        // program index); both set is a corrupt assignment, not a fallback.
        if plugin.preset.is_some() && plugin.preset_program.is_some() {
            return Err(
                "A plugin assignment carries either a state chunk or a factory preset, not both"
                    .into(),
            );
        }
    }
    if let Some(media) = &state.media {
        if kind != NodeKind::MediaPlaylist {
            return Err("Only Media Playlist nodes can carry a playlist".into());
        }
        media.validate()?;
    } else if kind == NodeKind::MediaPlaylist {
        return Err("The Media Playlist node is missing its playlist state".into());
    }
    Ok(())
}
