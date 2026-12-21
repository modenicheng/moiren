use gpui_kit::Hsla;
use moiren_core::graph::NodeKind;
use moiren_i18n::t;

use crate::ui::theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeTemplate {
    Input,
    VirtualDevice,
    Tone,
    MediaPlaylist,
    Gain,
    Balance,
    Compressor,
    Eq,
    Gate,
    Expander,
    Ducker,
    Limiter,
    Delay,
    ChannelMapper,
    ChannelSplitter,
    Recorder,
    Meter,
    Spectrum,
    Bus,
    Plugin,
    Output,
}

/// Which kind of capture resource a Source node presents, OBS-style: the
/// library spawns a node per class, and its pickers list only that class's
/// resources (2026-11-13 decision — template splitting, not dropdown
/// grouping). A binding/UI-layer concept only: every class is still one
/// `NodeKind::Source`, and the live binding re-derives the class so a
/// restored project keeps filtering without stored presentation state
/// wherever it is bound. `Tone` keeps the generator's own picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SourceClass {
    /// WASAPI capture endpoints and ASIO drivers.
    Physical,
    /// App-owned virtual (VAD) endpoints — playback exports and their
    /// Windows device rows.
    Virtual,
    /// The prepared sine-wave generator.
    Tone,
}

impl From<SourceClass> for crate::project::SourceClassDocument {
    fn from(class: SourceClass) -> Self {
        match class {
            SourceClass::Physical => Self::Physical,
            SourceClass::Virtual => Self::Virtual,
            SourceClass::Tone => Self::Tone,
        }
    }
}

impl From<crate::project::SourceClassDocument> for SourceClass {
    fn from(class: crate::project::SourceClassDocument) -> Self {
        match class {
            crate::project::SourceClassDocument::Physical => SourceClass::Physical,
            crate::project::SourceClassDocument::Virtual => SourceClass::Virtual,
            crate::project::SourceClassDocument::Tone => SourceClass::Tone,
        }
    }
}

/// The single NodeKind presentation registry (issue #122): every surface
/// that colors or icons a node — canvas cards, drag ghosts, catalog
/// tiles, mixer/tray color bars — resolves through here, so a new kind
/// lands everywhere by extending one match.
pub(crate) fn kind_tint(kind: NodeKind) -> Hsla {
    use moiren_core::graph::NodeKind::*;
    match kind {
        // MediaPlaylist is an audio source like Source itself, so it wears
        // the same source hue.
        Source | MediaPlaylist => theme::NODE_SOURCE,
        Sink => theme::NODE_SINK,
        Bus | ChannelMapper | ChannelSplitter => theme::TEXT_FAINT,
        Recorder | Meter | SpectrumAnalyzer => theme::SIGNAL_DEVICE,
        // DSP (and any future kind without a dedicated hue) wears the shared
        // accent: `controls::FOCUS` doubles as the DSP node tint.
        _ => theme::controls::FOCUS,
    }
}

/// Human display title for a kind (issue #121): the inspector's subtitle
/// and the mixer/tray strip subtitles show this instead of the debug
/// format. Wording follows the catalog template titles where a template
/// exists ("Parametric EQ", "Mix bus", ...); kinds without a template of
/// their own get a plain name — Source and Sink each cover several
/// templates.
///
/// Runtime i18n table keys per design 21 §4: call sites wrap this in `t!`,
/// so a Chinese UI renders the translated title while the keys (the English
/// wording) stay stable here and in `tests/i18n_ledger.rs`'s runtime-key
/// allowlist.
pub(crate) fn kind_title(kind: NodeKind) -> &'static str {
    use moiren_core::graph::NodeKind::*;
    match kind {
        Source => "Input",
        Sink => "Output",
        Gain => "Gain",
        Pan => "Balance",
        Eq => "Parametric EQ",
        Compressor => "Compressor",
        Gate => "Gate",
        Expander => "Expander",
        Ducker => "Ducker",
        Limiter => "Limiter",
        Delay => "Delay",
        ChannelMapper => "Channel mapper",
        Recorder => "Recorder",
        MediaPlaylist => "Media playlist",
        Meter => "Level meter",
        SpectrumAnalyzer => "Spectrum analyzer",
        ChannelSplitter => "Channel Splitter",
        Bus => "Mix bus",
        Plugin => "Plugin",
    }
}

/// The card icon for a kind, resolved through the template's single glyph
/// mapping ([`NodeTemplate::icon`]). A Source's icon follows its presentation
/// class — the stored identity, never the live binding: what a source node
/// *is* comes from [`SourceClass`] alone, and the binding only names where
/// it is wired (see the binding chip and `source_name`).
pub(crate) fn kind_icon(kind: NodeKind, source_class: Option<SourceClass>) -> &'static str {
    use moiren_core::graph::NodeKind::*;
    let template = match kind {
        Source => match source_class {
            Some(SourceClass::Virtual) => NodeTemplate::VirtualDevice,
            Some(SourceClass::Tone) => NodeTemplate::Tone,
            // `None` only occurs on the frame before the render sync
            // materializes a class for a node that arrived without one;
            // the physical template matches what materialization will pick
            // for an unclassable node.
            Some(SourceClass::Physical) | None => NodeTemplate::Input,
        },
        Sink => NodeTemplate::Output,
        Bus => NodeTemplate::Bus,
        Recorder => NodeTemplate::Recorder,
        MediaPlaylist => NodeTemplate::MediaPlaylist,
        Meter => NodeTemplate::Meter,
        SpectrumAnalyzer => NodeTemplate::Spectrum,
        Delay => NodeTemplate::Delay,
        Gain => NodeTemplate::Gain,
        Pan => NodeTemplate::Balance,
        Eq => NodeTemplate::Eq,
        Compressor => NodeTemplate::Compressor,
        Gate => NodeTemplate::Gate,
        Expander => NodeTemplate::Expander,
        Ducker => NodeTemplate::Ducker,
        Limiter => NodeTemplate::Limiter,
        ChannelSplitter => NodeTemplate::ChannelSplitter,
        ChannelMapper => NodeTemplate::ChannelMapper,
        Plugin => NodeTemplate::Plugin,
    };
    template.icon()
}

/// The icon name every virtual-device surface wears (template card,
/// virtual-class source cards).
pub(crate) const VIRTUAL_DEVICE_ICON: &str = "repeat";

impl NodeTemplate {
    pub const ALL: [Self; 21] = [
        Self::Input,
        Self::VirtualDevice,
        Self::Tone,
        Self::MediaPlaylist,
        Self::Gain,
        Self::Balance,
        Self::Compressor,
        Self::Eq,
        Self::Gate,
        Self::Expander,
        Self::Ducker,
        Self::Limiter,
        Self::Delay,
        Self::Plugin,
        Self::Recorder,
        Self::Meter,
        Self::Spectrum,
        Self::Bus,
        Self::ChannelMapper,
        Self::ChannelSplitter,
        Self::Output,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Input => "Physical input",
            Self::VirtualDevice => "Virtual device",
            Self::Tone => "Tone generator",
            Self::MediaPlaylist => "Media playlist",
            Self::Gain => "Gain",
            Self::Balance => "Balance",
            Self::Compressor => "Compressor",
            Self::Eq => "Parametric EQ",
            Self::Gate => "Gate",
            Self::Expander => "Expander",
            Self::Ducker => "Ducker",
            Self::Limiter => "Limiter",
            Self::Delay => "Delay",
            Self::ChannelMapper => "Channel mapper",
            Self::Recorder => "Recorder",
            Self::Meter => "Level meter",
            Self::Spectrum => "Spectrum analyzer",
            Self::ChannelSplitter => "Channel Splitter",
            Self::Bus => "Mix bus",
            Self::Plugin => "VST3/CLAP plug-in",
            Self::Output => "Device output",
        }
    }

    /// The source class a node created from this template presents; only
    /// source templates carry one.
    pub fn source_class(self) -> Option<SourceClass> {
        match self {
            Self::Input => Some(SourceClass::Physical),
            Self::VirtualDevice => Some(SourceClass::Virtual),
            Self::Tone => Some(SourceClass::Tone),
            _ => None,
        }
    }

    pub fn group(self) -> &'static str {
        match self {
            Self::Input | Self::VirtualDevice | Self::Tone | Self::MediaPlaylist => "SOURCES",
            Self::Gain
            | Self::Balance
            | Self::Compressor
            | Self::Eq
            | Self::Gate
            | Self::Expander
            | Self::Ducker
            | Self::Limiter
            | Self::Delay
            | Self::Plugin => "PROCESSING",
            Self::Recorder | Self::Meter | Self::Spectrum => "OBSERVATION",
            Self::Bus | Self::ChannelMapper | Self::ChannelSplitter => "ROUTING",
            Self::Output => "DESTINATIONS",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Input => "WASAPI capture endpoint",
            Self::VirtualDevice => "Moiren virtual playback input",
            Self::Tone => "Prepared sine-wave source",
            Self::MediaPlaylist => "Play audio files from a playlist",
            Self::Gain => "Adjust linear amplitude",
            Self::Balance => "Stereo balance, mono and swap",
            Self::Compressor => "Linked peak dynamics",
            Self::Eq => "Up to 24 parametric bands",
            Self::Gate => "Linked noise gate",
            Self::Expander => "Downward expansion below threshold",
            Self::Ducker => "Fixed-depth sidechain ducking",
            Self::Limiter => "Zero-latency peak limiter",
            Self::Delay => "Bounded feedback delay",
            Self::ChannelMapper => "Static channel routing matrix",
            Self::Recorder => "Managed recording tap",
            Self::Meter => "Peak and RMS observation",
            Self::Spectrum => "Managed FFT observation",
            Self::ChannelSplitter => "One mono output per input channel",
            Self::Bus => "Bus dynamic input ports",
            Self::Plugin => "Third-party effect from the plugin library",
            Self::Output => "WASAPI render endpoint",
        }
    }

    pub fn kind(self) -> Option<NodeKind> {
        Some(match self {
            Self::Input | Self::VirtualDevice | Self::Tone => NodeKind::Source,
            Self::MediaPlaylist => NodeKind::MediaPlaylist,
            Self::Gain => NodeKind::Gain,
            Self::Balance => NodeKind::Pan,
            Self::Compressor => NodeKind::Compressor,
            Self::Eq => NodeKind::Eq,
            Self::Gate => NodeKind::Gate,
            Self::Expander => NodeKind::Expander,
            Self::Ducker => NodeKind::Ducker,
            Self::Limiter => NodeKind::Limiter,
            Self::Delay => NodeKind::Delay,
            Self::ChannelMapper => NodeKind::ChannelMapper,
            Self::Recorder => NodeKind::Recorder,
            Self::Meter => NodeKind::Meter,
            Self::Spectrum => NodeKind::SpectrumAnalyzer,
            Self::ChannelSplitter => NodeKind::ChannelSplitter,
            Self::Bus => NodeKind::Bus,
            Self::Plugin => NodeKind::Plugin,
            Self::Output => NodeKind::Sink,
        })
    }

    /// The template's glyph. This is the single icon mapping; kind-based
    /// paints reach it through [`kind_icon`].
    pub fn icon(self) -> &'static str {
        match self {
            Self::Input => "mic",
            Self::VirtualDevice => VIRTUAL_DEVICE_ICON,
            Self::Tone => "wave",
            Self::MediaPlaylist => "playlist",
            Self::Recorder => "radio",
            Self::Meter => "activity",
            Self::Spectrum => "chart-histogram",
            Self::Delay => "clock",
            Self::ChannelMapper => "route",
            Self::ChannelSplitter => "route",
            Self::Bus => "git-merge",
            Self::Plugin => "sliders",
            Self::Output => "speaker",
            Self::Gain => "volume",
            Self::Balance => "arrows-horizontal",
            Self::Compressor => "arrows-minimize",
            Self::Eq => "wave-square",
            Self::Gate => "door",
            Self::Expander => "arrows-horizontal",
            Self::Ducker => "chevron-down",
            Self::Limiter => "wall",
        }
    }

    pub fn tint(self) -> Hsla {
        self.kind().map_or(theme::controls::FOCUS, kind_tint)
    }

    pub fn matches(self, query: &str) -> bool {
        self.matches_in(query, &rust_i18n::locale())
    }

    fn matches_in(self, query: &str, locale: &str) -> bool {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        let keys = [self.title(), self.description(), self.group()];
        // Search aliases are catalog keys of their own, so a copy change moves
        // the search hits with it; the raw key still matches English queries.
        let alias_key: Option<&str> = match self {
            Self::Input => Some("Microphone"),
            Self::Bus => Some("Bus"),
            _ => None,
        };
        let alias_text = match self {
            Self::Input => Some(t!("Microphone", locale = locale)),
            Self::Bus => Some(t!("Bus", locale = locale)),
            _ => None,
        };
        keys.into_iter()
            .chain(alias_key)
            .any(|text| text.to_lowercase().contains(&query))
            || alias_text.is_some_and(|text| text.to_lowercase().contains(&query))
            || keys
                .into_iter()
                .any(|key| t!(key, locale = locale).to_lowercase().contains(&query))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_matches_the_visible_localized_titles() {
        let locale = crate::i18n::SIMPLIFIED_CHINESE;
        for template in [NodeTemplate::Gain, NodeTemplate::VirtualDevice] {
            let title = t!(template.title(), locale = locale);
            assert!(template.matches_in(&title, locale));
        }
        assert!(!NodeTemplate::Gain.matches_in("应用音频", locale));
    }

    #[test]
    fn search_matches_names_groups_and_descriptions() {
        assert!(NodeTemplate::Gain.matches("GAIN"));
        assert!(NodeTemplate::Input.matches("source"));
        assert!(NodeTemplate::VirtualDevice.matches("virtual playback"));
        assert!(!NodeTemplate::Output.matches("compressor"));
        assert!(NodeTemplate::Bus.matches("  "));
    }

    #[test]
    fn spectrum_is_visible_and_creates_a_supported_logical_node() {
        assert!(NodeTemplate::ALL.contains(&NodeTemplate::Spectrum));
        assert_eq!(
            NodeTemplate::Spectrum.kind(),
            Some(NodeKind::SpectrumAnalyzer)
        );
        assert_eq!(NodeTemplate::Gain.kind(), Some(NodeKind::Gain));
    }

    /// The OBS-style split (2026-11-13): every source template carries a
    /// class, no other template does, and the two device classes plus the
    /// generator each have exactly one template.
    #[test]
    fn source_templates_map_one_to_one_onto_classes() {
        let classes: Vec<_> = NodeTemplate::ALL
            .into_iter()
            .filter_map(NodeTemplate::source_class)
            .collect();
        for class in [
            SourceClass::Physical,
            SourceClass::Virtual,
            SourceClass::Tone,
        ] {
            assert_eq!(
                classes.iter().filter(|&&c| c == class).count(),
                1,
                "{class:?} must have exactly one template"
            );
        }
        assert_eq!(
            NodeTemplate::Input.source_class(),
            Some(SourceClass::Physical)
        );
        assert_eq!(
            NodeTemplate::VirtualDevice.source_class(),
            Some(SourceClass::Virtual)
        );
        assert_eq!(NodeTemplate::Tone.source_class(), Some(SourceClass::Tone));
        assert_eq!(NodeTemplate::Gain.source_class(), None);
        assert_eq!(NodeTemplate::VirtualDevice.kind(), Some(NodeKind::Source));
    }

    #[test]
    fn plugin_template_creates_a_plugin_node_in_the_processing_group() {
        assert!(NodeTemplate::ALL.contains(&NodeTemplate::Plugin));
        assert_eq!(
            NodeTemplate::Plugin.kind(),
            Some(NodeKind::Plugin),
            "the template lowers to the closed NodeKind enum"
        );
        assert_eq!(NodeTemplate::Plugin.group(), "PROCESSING");
        assert!(NodeTemplate::Plugin.matches("third-party"));
        let groups = NodeTemplate::ALL.map(NodeTemplate::group);
        let processing = groups
            .iter()
            .position(|group| *group == "PROCESSING")
            .unwrap();
        let last = groups
            .iter()
            .rposition(|group| *group == "PROCESSING")
            .unwrap();
        assert!(
            groups[processing..=last]
                .iter()
                .all(|group| *group == "PROCESSING")
        );
        let locale = crate::i18n::SIMPLIFIED_CHINESE;
        for template in [
            NodeTemplate::Gate,
            NodeTemplate::Expander,
            NodeTemplate::Ducker,
            NodeTemplate::Limiter,
            NodeTemplate::Delay,
            NodeTemplate::Plugin,
        ] {
            let description = t!(template.description(), locale = locale);
            assert_ne!(description, template.description());
            assert!(template.matches_in(&description, locale));
        }
    }

    #[test]
    fn channel_routing_templates_share_the_routing_group() {
        assert_eq!(NodeTemplate::ChannelMapper.group(), "ROUTING");
        assert_eq!(NodeTemplate::ChannelSplitter.group(), "ROUTING");
        let locale = crate::i18n::SIMPLIFIED_CHINESE;
        let title = t!(NodeTemplate::ChannelSplitter.title(), locale = locale);
        assert!(NodeTemplate::ChannelSplitter.matches_in(&title, locale));
    }

    #[test]
    fn catalog_exposes_every_engine_builtin_with_a_real_graph_kind() {
        let expected = [
            NodeKind::Eq,
            NodeKind::Gate,
            NodeKind::Expander,
            NodeKind::Ducker,
            NodeKind::Limiter,
            NodeKind::Delay,
            NodeKind::ChannelMapper,
            NodeKind::Recorder,
            NodeKind::Meter,
            NodeKind::SpectrumAnalyzer,
            NodeKind::ChannelSplitter,
        ];
        let actual = NodeTemplate::ALL
            .into_iter()
            .filter_map(NodeTemplate::kind)
            .collect::<Vec<_>>();

        assert!(expected.into_iter().all(|kind| actual.contains(&kind)));
        assert!(NodeTemplate::ALL.into_iter().any(|template| {
            template.title() == "Spectrum analyzer" && template.kind().is_some()
        }));
        assert!(
            NodeTemplate::ALL
                .into_iter()
                .any(|template| template.title() == "Recorder" && template.matches("managed"))
        );
    }
}
