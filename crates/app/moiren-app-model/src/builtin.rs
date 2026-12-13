//! Persisted processor intent. Engine validation remains the authority for
//! parameter domains and channel layouts.
use moiren_core::graph::{LogicalGraph, NodeKind};
use moiren_engine::{
    host::{EngineProject, NodeConfig},
    media::MediaSettings,
    meter::MeterSettings,
    processor::{
        ChannelMapperSettings, DelaySettings, DuckerSettings, EqSettings, ExpanderSettings,
        GateSettings, LimiterSettings,
    },
    recorder::RecorderSettings,
    spectrum::SpectrumSettings,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BuiltinState {
    #[default]
    None,
    Eq(EqSettings),
    Gate(GateSettings),
    Expander(ExpanderSettings),
    Ducker(DuckerSettings),
    Limiter(LimiterSettings),
    Delay(DelaySettings),
    ChannelMapper(ChannelMapperSettings),
    Recorder(RecorderSettings),
    Meter(MeterSettings),
    SpectrumAnalyzer(SpectrumSettings),
    MediaPlaylist(MediaSettings),
}

/// Materialize the candidate routing as one row per output and column per input.
pub fn channel_weights(
    settings: &ChannelMapperSettings,
    inputs: usize,
    outputs: usize,
) -> Vec<Vec<f64>> {
    if !settings.matrix.is_empty() {
        return settings.matrix.clone();
    }
    (0..outputs)
        .map(|output| {
            let input = settings.mapping.get(output).copied().unwrap_or(output);
            (0..inputs)
                .map(|column| f64::from(column == input))
                .collect()
        })
        .collect()
}

impl BuiltinState {
    pub fn for_kind(kind: NodeKind) -> Self {
        match kind {
            NodeKind::Eq => Self::Eq(EqSettings::default()),
            NodeKind::Ducker => Self::Ducker(DuckerSettings::default()),
            NodeKind::Gate => Self::Gate(GateSettings::default()),
            NodeKind::Expander => Self::Expander(ExpanderSettings::default()),
            NodeKind::Limiter => Self::Limiter(LimiterSettings::default()),
            NodeKind::Delay => Self::Delay(DelaySettings::default()),
            NodeKind::ChannelMapper => Self::ChannelMapper(ChannelMapperSettings::default()),
            NodeKind::Recorder => Self::Recorder(RecorderSettings::default()),
            NodeKind::Meter => Self::Meter(MeterSettings::default()),
            NodeKind::SpectrumAnalyzer => Self::SpectrumAnalyzer(SpectrumSettings::default()),
            NodeKind::MediaPlaylist => Self::MediaPlaylist(MediaSettings::default()),
            _ => Self::None,
        }
    }

    /// Older documents omitted builtin state. Resolve that absence only against
    /// the topology kind; an explicitly different variant is always an error.
    pub fn resolved(&self, kind: NodeKind) -> Self {
        if matches!(self, Self::None) {
            Self::for_kind(kind)
        } else {
            self.clone()
        }
    }

    pub fn eq(&self) -> Option<&EqSettings> {
        match self {
            Self::Eq(settings) => Some(settings),
            _ => None,
        }
    }

    pub fn ducker(&self) -> Option<&DuckerSettings> {
        match self {
            Self::Ducker(settings) => Some(settings),
            _ => None,
        }
    }

    pub fn gate(&self) -> Option<&GateSettings> {
        match self {
            Self::Gate(settings) => Some(settings),
            _ => None,
        }
    }

    pub fn expander(&self) -> Option<&ExpanderSettings> {
        match self {
            Self::Expander(settings) => Some(settings),
            _ => None,
        }
    }

    pub fn limiter(&self) -> Option<&LimiterSettings> {
        match self {
            Self::Limiter(settings) => Some(settings),
            _ => None,
        }
    }

    pub fn delay(&self) -> Option<&DelaySettings> {
        match self {
            Self::Delay(settings) => Some(settings),
            _ => None,
        }
    }

    // Production readers match on `BuiltinState::ChannelMapper` directly (the
    // inspector does); the canvas matrix preview and the headless gpui
    // tests both read it.
    pub fn channel_mapper(&self) -> Option<&ChannelMapperSettings> {
        match self {
            Self::ChannelMapper(settings) => Some(settings),
            _ => None,
        }
    }

    pub fn recorder(&self) -> Option<&RecorderSettings> {
        match self {
            Self::Recorder(settings) => Some(settings),
            _ => None,
        }
    }

    pub fn meter(&self) -> Option<&MeterSettings> {
        match self {
            Self::Meter(settings) => Some(settings),
            _ => None,
        }
    }

    pub fn spectrum(&self) -> Option<&SpectrumSettings> {
        match self {
            Self::SpectrumAnalyzer(settings) => Some(settings),
            _ => None,
        }
    }

    pub fn media_playlist(&self) -> Option<&MediaSettings> {
        match self {
            Self::MediaPlaylist(settings) => Some(settings),
            _ => None,
        }
    }

    /// The settings as one engine `NodeConfig`. For dynamics nodes (like
    /// Compressor) preparation no longer calls this since design 27's S3b-2:
    /// it keeps them prepared from their default static shape and ships the
    /// real values as parameters. `BuiltinState::validate` still lowers the
    /// real settings into an isolated project for the engine to check
    /// domains and channel layouts, and preparation keeps baking the
    /// settings of the other builtin kinds into their prepared configs
    /// through here.
    pub fn node_config(&self, kind: NodeKind) -> Result<Option<NodeConfig>, String> {
        let (expected, config) = match self.resolved(kind) {
            Self::None => return Ok(None),
            Self::Eq(settings) => (NodeKind::Eq, NodeConfig::Eq(settings)),
            Self::Ducker(settings) => (NodeKind::Ducker, NodeConfig::Ducker(settings)),
            Self::Gate(settings) => (NodeKind::Gate, NodeConfig::Gate(settings)),
            Self::Expander(settings) => (NodeKind::Expander, NodeConfig::Expander(settings)),
            Self::Limiter(settings) => (NodeKind::Limiter, NodeConfig::Limiter(settings)),
            Self::Delay(settings) => (NodeKind::Delay, NodeConfig::Delay(settings)),
            Self::ChannelMapper(settings) => {
                (NodeKind::ChannelMapper, NodeConfig::ChannelMapper(settings))
            }
            Self::Recorder(settings) => (NodeKind::Recorder, NodeConfig::Recorder(settings)),
            Self::Meter(settings) => (NodeKind::Meter, NodeConfig::Meter(settings)),
            Self::SpectrumAnalyzer(settings) => (
                NodeKind::SpectrumAnalyzer,
                NodeConfig::SpectrumAnalyzer(settings),
            ),
            Self::MediaPlaylist(settings) => {
                (NodeKind::MediaPlaylist, NodeConfig::MediaPlaylist(settings))
            }
        };
        if kind != expected {
            return Err(format!(
                "builtin settings for {expected:?} cannot configure a {kind:?} node"
            ));
        }
        Ok(Some(config))
    }

    pub fn validate(
        &self,
        kind: NodeKind,
        input_channels: usize,
        output_channels: usize,
    ) -> Result<(), String> {
        let Some(config) = self.node_config(kind)? else {
            return Ok(());
        };
        // Isolated validation accepts unbound editable projects without
        // manufacturing IO resources or allocating any processor's RT storage.
        let mut graph = LogicalGraph::new();
        let id = if kind == NodeKind::ChannelMapper {
            graph.create_channel_mapper(input_channels, output_channels)
        } else {
            graph.create_node(kind, output_channels)
        }
        .map_err(|error| error.to_string())?;
        let mut project = EngineProject {
            graph,
            ..EngineProject::default()
        };
        project.nodes.insert(id, config);
        project.validate().map_err(|error| error.to_string())
    }
}
