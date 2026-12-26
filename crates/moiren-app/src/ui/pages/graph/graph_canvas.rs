//! Presentation-only graph projection with shared camera, layout and wire geometry.

use std::sync::Arc;

use gpui_kit::*;
use moiren_core::graph::NodeKind;
use moiren_i18n::t;

use crate::service::AppSnapshot;
use crate::ui::ports::{InputMark, input_mark};
use crate::ui::theme;

mod camera;
pub mod curves;
mod frame;
mod knob;
mod layout;
mod media;
mod overlays;
mod wire;

pub use camera::Camera;
pub use curves::CurveSpec;
pub use frame::{CanvasFrame, HitTarget, PortDirection, PortTarget};
pub use knob::{CardKnob, FaderAxis, KnobControl};
pub use layout::MediaLayout;
pub(super) use layout::matrix_cell;
pub use layout::{
    ApplicationRowLayout, ChipLayout, KnobLayout, NodeLayout, RecordingLayout, TextLayout,
};
pub use media::{MediaControl, MediaPaint};
pub use overlays::{OverlayRects, carve};
pub use wire::{WireCurve, WireGeometry};

#[cfg(test)]
mod tests;

/// One port on a canvas node: identity, its semantic class, and the channel
/// count connection compatibility is judged against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CanvasPort {
    pub id: moiren_core::graph::PortId,
    /// Main or sidechain (design 27): body drops only ever propose main
    /// inputs, and the compatibility verdict forks on the destination
    /// input's width policy.
    pub kind: moiren_core::graph::PortKind,
    /// How the input presents itself (`SC` / `AUX`, design 27 R-8). The
    /// mark only names the port in hints; wiring rules still read `kind`.
    pub mark: InputMark,
    pub channels: usize,
    /// Source width actually wired into this input port — the wired edge's
    /// source width, not the port's own declared one. `None` while
    /// unconnected, and always `None` on an output port. Feeds the named
    /// input's hint (`SC · 1ch`, `AUX · 2ch`).
    pub connected_channels: Option<usize>,
}

impl CanvasPort {
    /// The hint under the port dot. A main input and every output read as
    /// their width. A sidechain-kind input's declared width is only a nominal
    /// (design 27): it reads as its term alone until a wire lands, then as
    /// the term and the width actually plugged in.
    pub fn hint_text(&self) -> String {
        match self.mark.term() {
            None => format!("{}ch", self.channels),
            Some(term) => match self.connected_channels {
                None => term.to_string(),
                Some(channels) => format!("{term} · {channels}ch"),
            },
        }
    }
}

/// Where a connection drag would land, with the app-side compatibility
/// verdict that drives hover feedback and the release path. Commit-side
/// validation stays authoritative.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConnectionCandidate {
    pub target: ConnectionTarget,
    /// The drop resolved through the node body rather than the port dot.
    pub from_body: bool,
    /// Node the candidate port belongs to, for the body halo.
    pub node: moiren_core::graph::NodeId,
    pub status: CandidateStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionTarget {
    Port(PortTarget),
    NewBusInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateStatus {
    /// Free compatible port: the drop connects.
    Valid,
    /// The destination input already has an edge: the drop displaces it.
    Displacing,
    /// Same-direction target, or a width the destination input's policy
    /// rejects (a main input keeps strict equality; a sidechain accepts any
    /// source on this world, design 27).
    Incompatible,
    /// The edge would close a cycle, including self-connection.
    Cycles,
}

/// World-space node descriptor for the candidate session graph.
#[derive(Debug, Clone)]
pub struct CanvasNode {
    pub node_id: Option<moiren_core::graph::NodeId>,
    pub is_bus: bool,
    pub id: String,
    pub name: String,
    pub detail: String,
    pub icon: Option<&'static str>,
    pub x: f32,
    pub y: f32,
    pub input_count: usize,
    pub input_ports: Vec<CanvasPort>,
    pub output_ports: Vec<CanvasPort>,
    pub output_count: usize,
    pub tint: Option<Hsla>,
    /// Card states beyond selection: a fault landed on this node, or the
    /// engine is re-preparing it (design 18 B1). Both speak only through
    /// the outline color; the faults themselves surface in the hover
    /// tooltip.
    pub faulted: bool,
    pub preparing: bool,
    /// The service faults naming this node (or a route at one of its
    /// ports), as catalog keys translated at paint time.
    pub faults: Vec<CardFault>,
    /// Body region height in world units; kinds with richer bodies extend
    /// this and the port rail follows.
    pub body_height: f32,
    pub gain_reduction: bool,
    pub channels: usize,
    /// The dynamics card wears its sidechain audition badge (design 27
    /// §3.1): the request's `audition` flag, projected off the node's
    /// settings so the cached card repaints exactly when the switch flips.
    pub audition_sidechain: bool,
    /// Knob controls exposed on the body (design 18 B3); empty for kinds
    /// whose body is informational.
    pub knobs: Vec<CardKnob>,
    /// IO binding chip for source/sink cards.
    pub binding: Option<BindingChip>,
    /// Candidate VAD playback binding; says nothing about native readiness.
    pub vad_playback: Option<moiren_engine::node::VirtualEndpointId>,
    pub application_rows: Vec<usize>,
    pub application_generation: Option<u64>,
    pub opens_details: bool,
    /// Channel-mapper preview weights, rows × cols (capped at 8 × 8).
    pub matrix: Option<Vec<Vec<f64>>>,
    /// Output port badges identify the source channel rather than only its width.
    pub channel_splitter: bool,
    /// Static curve thumbnail (EQ response or dynamics transfer).
    pub curve: Option<curves::CurveSpec>,
    /// The spectrum analyzer's live plot body (design 18 B3): the geometry
    /// is projected here, the curve itself reaches the screen through the
    /// hot layer at paint time and never enters the projection.
    pub spectrum: bool,
    /// The recorder strip's cached phase. Clock values ride the hot layer.
    pub recording: Option<CardRecording>,
    /// The media card's discrete cached state; `None` for every other kind.
    /// Position and ticking clocks ride the hot layer.
    pub media: Option<CardMedia>,
}

/// A recorder card's service phase, with `None` for a recorder that has yet to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardRecording {
    pub phase: Option<crate::service::RecordingPhase>,
}

/// One track row's discrete, cacheable display information.
#[derive(Debug, Clone, PartialEq)]
pub struct CardTrack {
    pub title: String,
    /// Preformatted as "m:ss"; `—` when unknown.
    pub duration: String,
    /// The file is missing or cannot be opened (an observed fact).
    pub missing: bool,
}

/// What the media console shows about the highlighted track beyond its row:
/// the background analysis of its file. Lives with the card projection —
/// it is canvas state, not a theme metric.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CardConsole {
    /// The artist tag; absent for untagged or unanalyzed files.
    pub artist: Option<String>,
    /// Normalized waveform peaks (0..=255), one per column; `None` until
    /// the background analysis lands, or when it found nothing.
    pub peaks: Option<Arc<[u8]>>,
    /// Decoded cover pixels; `None` → the placeholder tile.
    pub cover: Option<Arc<crate::service::CoverPixels>>,
}

/// The media card's discrete state for the cached layer; time and progress
/// are per-frame values and belong to the hot layer.
#[derive(Debug, Clone, PartialEq)]
pub struct CardMedia {
    pub phase: crate::service::MediaPhase,
    pub mode: crate::service::PlayMode,
    /// Name of the active playlist (shown by the card's chip).
    pub playlist_name: String,
    /// Every track of the active list (the scroll window only decides
    /// which rows are painted).
    pub tracks: Vec<CardTrack>,
    pub current: Option<usize>,
    /// An import is running (its count is read by the hot layer).
    pub importing: bool,
    /// The highlighted track's analysis; the defaults until it lands.
    pub console: CardConsole,
}

/// One transport affordance on a recorder card. Which a phase offers is
/// decided by [`RecordAction::available`], the single list both the paint
/// (which dims the rest) and the hit test consult so the two can never
/// drift apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordAction {
    /// Begin a new file (idle, or after a terminal session).
    Record,
    /// Suspend the running session; skipped spans stay out of the file.
    Pause,
    /// Continue a paused session into the same file.
    Resume,
    /// Finalize the file and end the session.
    Stop,
}

impl RecordAction {
    /// Whether this affordance is offered in `phase`; `None` is the idle
    /// recorder. The pause slot flips to `Resume` while paused.
    pub fn available(self, phase: Option<crate::service::RecordingPhase>) -> Option<Self> {
        use crate::service::RecordingPhase;
        match (self, phase) {
            (Self::Record, None | Some(RecordingPhase::Finished | RecordingPhase::Failed)) => {
                Some(Self::Record)
            }
            (Self::Pause, Some(RecordingPhase::Recording)) => Some(Self::Pause),
            (Self::Pause, Some(RecordingPhase::Paused)) => Some(Self::Resume),
            (Self::Stop, Some(RecordingPhase::Recording | RecordingPhase::Paused)) => {
                Some(Self::Stop)
            }
            // A rebinding session has no live reader to pause, but the file
            // can still be finalized.
            (Self::Stop, Some(RecordingPhase::Rebinding)) => Some(Self::Stop),
            _ => None,
        }
    }
}

/// A card's IO binding chip: what the node is wired to outside the graph
/// (device, process, output endpoint), or the prompt to choose one.
#[derive(Debug, Clone)]
pub struct BindingChip {
    pub label: String,
    pub icon: &'static str,
    pub unbound: bool,
}

/// One fault a card wears: the service's cause and hint, kept as the
/// catalog keys it published so the tooltip translates them like the
/// error strip does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardFault {
    pub cause: String,
    pub hint: Option<String>,
}

impl CanvasNode {
    /// Every card is a strip of one width except the spectrum analyzer,
    /// whose plot earns a wider, 4:3 card, and the media playlist, whose
    /// console and right strip share one row.
    pub fn width(&self) -> f32 {
        if self.vad_playback.is_some() {
            theme::NODE_WIDTH + theme::SPACE_6
        } else if self.spectrum {
            theme::card::SPECTRUM_W
        } else if self.media.is_some() {
            theme::card::MEDIA_CARD_W
        } else {
            theme::NODE_WIDTH
        }
    }
    /// The first port's distance below the card top: under the body and the
    /// meter strip, never above the base rail a one-line body settles at.
    /// Relative to the card so the layout and the card height agree
    /// wherever the node sits in the world.
    pub fn port_offset(&self) -> f32 {
        theme::card::BODY_TOP + self.body_height + theme::card::PORT_GAP
    }
    pub fn height(&self) -> f32 {
        self.port_offset()
            + self.input_count.max(self.output_count).saturating_sub(1) as f32
                * theme::card::PORT_SPACING
            + theme::card::PORT_BOTTOM
    }
    pub fn tint(&self) -> Hsla {
        self.tint.unwrap_or(theme::controls::FOCUS)
    }
}

/// Fresh card with sensible defaults; callers refine via the builder.
fn node(id: &str, name: &str, detail: impl Into<String>) -> CanvasNode {
    CanvasNode {
        node_id: None,
        is_bus: false,
        id: id.into(),
        name: name.into(),
        detail: detail.into(),
        icon: None,
        x: 0.,
        y: 0.,
        input_count: 0,
        input_ports: Vec::new(),
        output_ports: Vec::new(),
        output_count: 0,
        tint: Some(theme::controls::FOCUS),
        faulted: false,
        preparing: false,
        faults: Vec::new(),
        body_height: theme::card::BODY_H,
        gain_reduction: false,
        audition_sidechain: false,
        channels: 2,
        knobs: Vec::new(),
        binding: None,
        vad_playback: None,
        application_rows: Vec::new(),
        application_generation: None,
        opens_details: false,
        matrix: None,
        channel_splitter: false,
        curve: None,
        spectrum: false,
        recording: None,
        media: None,
    }
}

/// World-space wire between two port anchors.
#[derive(Debug, Clone)]
pub struct CanvasWire {
    pub id: String,
    pub source: String,
    pub destination: String,
    pub src: moiren_core::graph::NodeId,
    pub dst: moiren_core::graph::NodeId,
    pub src_port: moiren_core::graph::PortId,
    pub dst_port: moiren_core::graph::PortId,
    pub from: (f32, f32),
    pub to: (f32, f32),
    pub tint: Option<Hsla>,
}

/// The whole world payload the canvas renders. Gesture bookkeeping (snap
/// guides, the dragged selection's live offset) stays out of here on
/// purpose: the world is cached on the shell and reused across rebuilds
/// that only the camera or the pointer moved, so anything per-frame must
/// reach the paint closures separately (audit A-1).
pub struct CanvasWorld {
    pub nodes: Vec<CanvasNode>,
    pub wires: Vec<CanvasWire>,
    pub graph_bounds: Bounds<f32>,
}

/// Snap guide lines for an in-flight card drag (item F): `x` is a vertical
/// alignment line, `y` a horizontal one; either may be absent.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct DragGuides {
    pub x: Option<f32>,
    pub y: Option<f32>,
}

/// The card's informational line, shared by the canvas projection and the
/// detail window.
pub fn detail_string(
    kind: moiren_core::graph::NodeKind,
    state: &crate::service::GraphNodeState,
    channels: &str,
) -> String {
    use moiren_core::graph::NodeKind;
    match kind {
        NodeKind::Source if state.source.is_none() => t!("Choose a source").to_string(),
        NodeKind::Sink if state.output_endpoint_id.is_none() => t!("Choose an output").to_string(),
        NodeKind::Delay => state.builtin.delay().map_or_else(
            || channels.to_string(),
            |settings| {
                t!(
                    "%{ms} ms · %{percent}% wet",
                    ms = format!("{:.0}", settings.delay_ms),
                    percent = format!("{:.0}", settings.mix * 100.)
                )
                .to_string()
            },
        ),
        NodeKind::Recorder => state.builtin.recorder().map_or_else(
            || channels.to_string(),
            |settings| t!("%{frames} frame buffer", frames = settings.capacity_frames).to_string(),
        ),
        NodeKind::Meter => state.builtin.meter().map_or_else(
            || channels.to_string(),
            |settings| t!("%{frames} frame window", frames = settings.window_frames).to_string(),
        ),
        NodeKind::SpectrumAnalyzer => state.builtin.spectrum().map_or_else(
            || channels.to_string(),
            |settings| t!("FFT %{fft}", fft = settings.fft_size).to_string(),
        ),
        _ => channels.to_string(),
    }
}

/// The trigger name is a candidate routing fact, not a detector reading.
pub(in crate::ui) fn ducker_trigger(
    graph: &crate::service::GraphSnapshot,
    node: &moiren_core::graph::Node,
) -> String {
    node.inputs()
        .iter()
        .find(|port| port.kind() == moiren_core::graph::PortKind::Sidechain)
        .and_then(|port| {
            graph
                .graph
                .edges()
                .iter()
                .find(|edge| edge.dst_port() == port.id())
        })
        .and_then(|edge| graph.node(edge.src()))
        .map(crate::ui::presentation::display_label)
        .unwrap_or_else(|| t!("Not connected").into_owned())
}

impl CanvasWorld {
    /// The card whose canvas id is `canvas_id` — the id the hit test and
    /// the drag payloads carry.
    pub fn node(&self, canvas_id: &str) -> Option<&CanvasNode> {
        self.nodes.iter().find(|node| node.id == canvas_id)
    }

    /// The reverse of the render-path id conversion: the card's `NodeId`,
    /// shared by every card-anchored gesture.
    pub fn node_id(&self, canvas_id: &str) -> Option<moiren_core::graph::NodeId> {
        self.node(canvas_id).and_then(|node| node.node_id)
    }

    /// The service snapshot is the only topology authority. Positions and
    /// source classes are presentation only — the class table is what a
    /// source node *is* (see [`super::node_catalog::SourceClass`]); the
    /// binding contributes only the chip's wired-to text.
    pub fn positioned(
        snapshot: &AppSnapshot,
        positions: &std::collections::HashMap<moiren_core::graph::NodeId, (f32, f32)>,
        source_classes: &std::collections::HashMap<
            moiren_core::graph::NodeId,
            super::node_catalog::SourceClass,
        >,
    ) -> Self {
        use moiren_core::graph::NodeKind;
        let graph = &snapshot.graph;
        // Card states (design 18 B1): a fault marks the node it names, or
        // both endpoint cards of a route, and rides along for the hover
        // tooltip; the subject→node resolution is the shared projection on
        // `GraphSnapshot`, and the preparing set comes straight from the
        // service's structural-edit tracking.
        let mut faulted: std::collections::BTreeMap<moiren_core::graph::NodeId, Vec<CardFault>> =
            std::collections::BTreeMap::new();
        for state in &graph.nodes {
            let faults = graph.faults_for_node(state.id);
            if !faults.is_empty() {
                faulted.insert(
                    state.id,
                    faults
                        .into_iter()
                        .map(|fault| CardFault {
                            cause: fault.cause,
                            hint: fault.hint,
                        })
                        .collect(),
                );
            }
        }
        let preparing: std::collections::BTreeSet<moiren_core::graph::NodeId> =
            graph.preparing_nodes.iter().copied().collect();
        // Recording card state is discrete by construction (phase and file
        // name only); it rides the cached card so the strip repaints exactly
        // when a session phase changes, never per second.
        let mut recording: std::collections::BTreeMap<
            moiren_core::graph::NodeId,
            crate::service::RecordingCard,
        > = graph
            .recording
            .iter()
            .map(|card| (card.node, card.clone()))
            .collect();
        // Media card state is discrete by construction (phase, highlight,
        // missing indexes and list content — no clocks); it rides the cached
        // card so the body repaints exactly on phase or list changes, never
        // per tick.
        let mut media_cards: std::collections::BTreeMap<
            moiren_core::graph::NodeId,
            crate::service::MediaCard,
        > = graph
            .media
            .iter()
            .map(|card| (card.node, card.clone()))
            .collect();
        let order = graph.graph.topological_order().unwrap_or_default();
        let mut depth = std::collections::HashMap::new();
        let mut rows = std::collections::HashMap::new();
        let mut nodes = Vec::new();
        for id in order {
            let logical = graph.graph.get_node(id).expect("validated snapshot node");
            let state = graph.node(id).expect("service node state");
            let level = graph
                .graph
                .edges()
                .iter()
                .filter(|edge| edge.dst() == id)
                .filter_map(|edge| depth.get(&edge.src()))
                .copied()
                .max()
                .map_or(0, |n: usize| n + 1);
            depth.insert(id, level);
            let row = rows.entry(level).or_insert(80.);
            let key = format!("{id:?}");
            let position = positions
                .get(&id)
                .copied()
                .unwrap_or((32. + level as f32 * 330., *row));

            let channels = if logical.channels() == 2 {
                t!("L/R").into_owned()
            } else {
                t!("%{channels} ch", channels = logical.channels()).into_owned()
            };
            let detail = detail_string(logical.kind(), state, &channels);
            let source_class = (logical.kind() == NodeKind::Source).then(|| {
                super::binding_choices::effective_source_class(
                    snapshot,
                    state,
                    source_classes.get(&id).copied(),
                )
            });
            let (icon, tint) = (
                super::node_catalog::kind_icon(logical.kind(), source_class),
                super::node_catalog::kind_tint(logical.kind()),
            );
            let mut card = node(&key, &crate::ui::presentation::display_label(state), detail)
                .at(position.0, position.1)
                .icon(icon)
                .ports(!logical.inputs().is_empty(), !logical.outputs().is_empty())
                .with_tint(state.tint.and_then(theme::node_tint).unwrap_or(tint));
            card.input_count = logical.inputs().len();
            card.node_id = Some(id);
            card.is_bus = logical.kind() == NodeKind::Bus;
            card.gain_reduction = has_gain_reduction(logical.kind());
            card.faults = faulted.remove(&id).unwrap_or_default();
            card.faulted = !card.faults.is_empty();
            card.preparing = preparing.contains(&id);
            card.channels = logical.channels();
            populate_default_knobs(&mut card, logical.kind(), state);
            if logical.kind() == NodeKind::Recorder {
                let state = recording.remove(&id);
                card.recording = Some(CardRecording {
                    phase: state.map(|state| state.phase),
                });
                card.body_height = card.body_height.max(theme::card::RECORD_BODY_H);
            }
            if logical.kind() == NodeKind::MediaPlaylist {
                use crate::service::{MediaPhase, PlayMode};
                let card_state = media_cards.remove(&id);
                // List content comes from the node's own media state (the
                // active playlist); the card only contributes phase,
                // highlight and the missing-file observations. A card the
                // service has not spoken about yet is simply stopped.
                let media_state = state.media.as_ref();
                let active = media_state.and_then(|media| media.active());
                let tracks = active
                    .map(|list| {
                        list.tracks
                            .iter()
                            .enumerate()
                            .map(|(index, track)| CardTrack {
                                title: track.title.clone(),
                                duration: crate::ui::presentation::media_duration_text(
                                    track.duration_secs,
                                ),
                                missing: card_state
                                    .as_ref()
                                    .is_some_and(|card| card.missing.contains(&index)),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                // The highlight: the service card's current track, falling
                // back to the node's own selection.
                let current = card_state
                    .as_ref()
                    .and_then(|card| card.current)
                    .or_else(|| media_state.and_then(|media| media.current));
                // The console's artist, peaks and cover ride the analysis
                // of the track `current` resolves to in the active list.
                // Empty peaks mean the analysis found nothing to draw; a
                // card without an analysis (or a highlight) rests on the
                // defaults.
                let console = current
                    .and_then(|index| {
                        active.and_then(|list| list.tracks.get(index))?;
                        let analysis = card_state.as_ref()?.analysis.as_ref()?;
                        Some(CardConsole {
                            artist: analysis.artist.clone(),
                            peaks: (!analysis.peaks.is_empty()).then(|| analysis.peaks.clone()),
                            cover: analysis.cover.clone(),
                        })
                    })
                    .unwrap_or_default();
                card.media = Some(CardMedia {
                    phase: card_state
                        .as_ref()
                        .map_or(MediaPhase::Stopped, |card| card.phase),
                    mode: media_state.map_or(PlayMode::Sequential, |media| media.mode),
                    playlist_name: active.map_or(String::new(), |list| list.name.clone()),
                    tracks,
                    current,
                    importing: snapshot
                        .media_imports
                        .iter()
                        .any(|import| import.node == id),
                    console,
                });
                card.body_height = card.body_height.max(theme::card::MEDIA_BODY_H);
                // The output fader rides the generic knob pipeline: it reads
                // and writes the node's strip gain like the virtual input's
                // does. Pushed after the body-height settle above, so the
                // "knobs own the body height" rule never applies here.
                card.knobs.push(make_knob(
                    state,
                    KnobControl::VirtualInputGain,
                    t!("Gain").to_string(),
                ));
            }
            // IO binding chips: sources and sinks name what they are wired
            // to; tone sources show their frequency knob instead.
            let catalog = &snapshot.catalog;
            let bound_export = super::binding_choices::bound_export(snapshot, id);
            match logical.kind() {
                NodeKind::Source | NodeKind::Sink if bound_export.is_some() => {
                    if let Some(export) = bound_export {
                        if logical.kind() == NodeKind::Source
                            && export.direction == crate::service::ExportDirection::Playback
                        {
                            card.vad_playback = Some(export.endpoint_id);
                            // The export owns this input even when a saved tone binding is present.
                            card.knobs.clear();
                            card.knobs.push(make_knob(
                                state,
                                KnobControl::VirtualInputGain,
                                t!("Gain").to_string(),
                            ));
                            if let Some((_, sessions)) =
                                super::virtual_apps::sessions(snapshot, export.endpoint_id)
                            {
                                card.application_rows = super::virtual_apps::visible_rows(
                                    snapshot,
                                    export.endpoint_id,
                                    sessions,
                                );
                                card.application_generation = Some(sessions.generation);
                            }
                        }
                        card.binding = Some(BindingChip {
                            label: export.name.clone(),
                            icon: super::node_catalog::VIRTUAL_DEVICE_ICON,
                            unbound: false,
                        });
                    }
                }
                NodeKind::Source => match &state.source {
                    Some(crate::service::InputSelection::Physical { endpoint_id }) => {
                        card.binding = Some(BindingChip {
                            label: catalog
                                .inputs
                                .iter()
                                .find(|row| &row.endpoint_id == endpoint_id)
                                .map_or(endpoint_id.clone(), |row| row.name.clone()),
                            icon,
                            unbound: false,
                        });
                    }
                    Some(crate::service::InputSelection::Tone { .. }) | None => {
                        if state.source.is_none() {
                            card.binding = Some(BindingChip {
                                label: match source_class {
                                    Some(super::node_catalog::SourceClass::Virtual) => {
                                        t!("Choose virtual input")
                                    }
                                    _ => t!("Choose a source"),
                                }
                                .into_owned(),
                                icon,
                                unbound: true,
                            });
                        }
                    }
                },
                NodeKind::Sink => {
                    card.binding = Some(match &state.output_endpoint_id {
                        Some(endpoint_id) => BindingChip {
                            label: catalog
                                .outputs
                                .iter()
                                .find(|row| &row.endpoint_id == endpoint_id)
                                .map_or(endpoint_id.clone(), |row| row.name.clone()),
                            icon: "speaker",
                            unbound: false,
                        },
                        None => BindingChip {
                            label: t!("Choose an output").to_string(),
                            icon: "speaker",
                            unbound: true,
                        },
                    });
                }
                _ => {}
            }
            if card.binding.is_some() {
                card.body_height += theme::card::CHIP_BODY_H;
            }
            if card.vad_playback.is_some() {
                card.body_height = theme::card::CHIP_BODY_H
                    + theme::card::APPLICATION_ROW_H * theme::card::VIRTUAL_INPUT_ROWS as f32;
            }
            // Channel-mapper preview: the explicit weighted matrix, or the
            // mapping rendered as a permutation matrix; capped at 8 × 8.
            if logical.kind() == NodeKind::ChannelMapper
                && let Some(settings) = state.builtin.channel_mapper()
            {
                let width = logical.inputs().first().map_or(0, |port| port.channels());
                let preview = crate::service::channel_weights(settings, width, logical.channels());
                let shown_rows = preview.len().min(theme::card::MATRIX_LIMIT);
                card.matrix = Some(preview);
                card.body_height = theme::card::MATRIX_LABEL_H
                    + theme::card::MATRIX_STRIDE * shown_rows as f32
                    + 8.;
            }
            // Curve thumbnails (design 18 B3): EQ response and the
            // dynamics family's transfer curve, with a vertical meter.
            if logical.kind() == NodeKind::Ducker {
                card.detail = ducker_trigger(graph, logical);
            }
            populate_curve(
                &mut card,
                logical.kind(),
                state,
                snapshot.audio_settings.processing.sample_rate as f64,
            );
            // The spectrum analyzer's live body (design 18 B3): a square
            // card with a log-frequency plot the hot layer paints into, and
            // the vertical meter the curve nodes use.
            if logical.kind() == NodeKind::SpectrumAnalyzer {
                card.spectrum = true;
                card.body_height = theme::card::SPECTRUM_BODY_H;
            }
            card.channel_splitter = logical.kind() == NodeKind::ChannelSplitter;
            populate_details_chip(&mut card, logical.kind(), state.plugin.is_some());
            // Source widths wired into this node's inputs: one input port
            // carries at most one edge, so the width of whichever edge lands
            // on it is the port's connected width (a sidechain hint shows it,
            // not the port's declared nominal).
            let connected: std::collections::HashMap<moiren_core::graph::PortId, usize> = graph
                .graph
                .edges()
                .iter()
                .filter(|edge| edge.dst() == id)
                .filter_map(|edge| {
                    let source = graph.graph.get_node(edge.src()).ok()?;
                    let width = source
                        .outputs()
                        .iter()
                        .find(|port| port.id() == edge.src_port())?
                        .channels();
                    Some((edge.dst_port(), width))
                })
                .collect();
            card.input_ports = logical
                .inputs()
                .iter()
                .map(|port| CanvasPort {
                    id: port.id(),
                    kind: port.kind(),
                    mark: input_mark(graph, &snapshot.plugins, id, port.id()),
                    channels: port.channels(),
                    connected_channels: connected.get(&port.id()).copied(),
                })
                .collect();
            card.output_count = logical.outputs().len();
            card.output_ports = logical
                .outputs()
                .iter()
                .map(|port| CanvasPort {
                    id: port.id(),
                    kind: moiren_core::graph::PortKind::Main,
                    mark: InputMark::Main,
                    channels: port.channels(),
                    connected_channels: None,
                })
                .collect();
            *row += if card.vad_playback.is_some() {
                (card.height() + 24.).max(170.)
            } else {
                170.
            };
            nodes.push(card);
        }
        let wires = graph
            .graph
            .edges()
            .iter()
            .filter_map(|edge| {
                let a = nodes.iter().find(|n| n.node_id == Some(edge.src()))?;
                let b = nodes.iter().find(|n| n.node_id == Some(edge.dst()))?;
                // Every graph port projects a canvas port, so each edge end
                // resolves; an unmatched id would drop the edge entirely.
                let input = b
                    .input_ports
                    .iter()
                    .position(|port| port.id == edge.dst_port())?;
                let output = a
                    .output_ports
                    .iter()
                    .position(|port| port.id == edge.src_port())?;
                Some(CanvasWire {
                    id: format!("{:?}", edge.id()),
                    source: a.id.clone(),
                    destination: b.id.clone(),
                    src: edge.src(),
                    dst: edge.dst(),
                    src_port: edge.src_port(),
                    dst_port: edge.dst_port(),
                    from: *NodeLayout::new(a).outputs.get(output)?,
                    to: *NodeLayout::new(b).inputs.get(input)?,
                    tint: Some(if edge.params().mute {
                        theme::TEXT_FAINT
                    } else {
                        a.tint()
                    }),
                })
            })
            .collect();
        Self::new(nodes, wires)
    }

    pub fn new(nodes: Vec<CanvasNode>, wires: Vec<CanvasWire>) -> Self {
        let graph_bounds = nodes
            .iter()
            .map(|node| NodeLayout::new(node).card)
            .chain(
                wires
                    .iter()
                    .map(|wire| WireCurve::new(wire.from, wire.to).bounds()),
            )
            .reduce(|bounds, next| bounds.union(&next))
            .unwrap_or(Bounds {
                origin: point(0., 0.),
                size: size(400., 220.),
            });
        Self {
            nodes,
            wires,
            graph_bounds: Bounds {
                origin: graph_bounds.origin - point(8., 8.),
                size: graph_bounds.size + size(16., 16.),
            },
        }
    }

    /// The node a port belongs to, by direction-aware identity.
    pub fn node_of_port(&self, port: PortTarget) -> Option<moiren_core::graph::NodeId> {
        self.nodes
            .iter()
            .find(|node| match port.direction {
                PortDirection::Input => node.input_ports.iter().any(|p| p.id == port.id),
                PortDirection::Output => node.output_ports.iter().any(|p| p.id == port.id),
            })
            .and_then(|node| node.node_id)
    }

    /// The port record for a direction-aware identity.
    fn port_of(&self, port: PortTarget) -> Option<&CanvasPort> {
        self.nodes.iter().find_map(|node| match port.direction {
            PortDirection::Input => node.input_ports.iter().find(|p| p.id == port.id),
            PortDirection::Output => node.output_ports.iter().find(|p| p.id == port.id),
        })
    }

    /// The channel count of a port on this world's nodes.
    fn channels_of(&self, port: PortTarget) -> Option<usize> {
        self.port_of(port).map(|found| found.channels)
    }

    /// Whether an edge `src -> dst` would close a cycle over this world's
    /// wires: it does when `src` is already reachable from `dst`. Mirrors
    /// the core's `would_cycle` (private there) for hover feedback only;
    /// commit-side validation stays authoritative.
    pub fn would_cycle(
        &self,
        src: moiren_core::graph::NodeId,
        dst: moiren_core::graph::NodeId,
    ) -> bool {
        let mut stack = vec![dst];
        let mut visited = std::collections::BTreeSet::new();
        while let Some(current) = stack.pop() {
            if !visited.insert(current) {
                continue;
            }
            if current == src {
                return true;
            }
            for wire in &self.wires {
                if wire.src == current {
                    stack.push(wire.dst);
                }
            }
        }
        false
    }

    /// Compatibility verdict for a drag `drag` released onto `target`
    /// (a port of `node`). The displaced edge, when one exists, is the one
    /// feeding the destination input whichever end was dragged.
    pub fn resolve_candidate(
        &self,
        drag: PortTarget,
        target: PortTarget,
        node: moiren_core::graph::NodeId,
        from_body: bool,
    ) -> ConnectionCandidate {
        let status = if target.direction == drag.direction {
            CandidateStatus::Incompatible
        } else {
            let (source, destination) = match drag.direction {
                PortDirection::Output => (drag.id, target.id),
                PortDirection::Input => (target.id, drag.id),
            };
            let source_node = self.node_of_port(PortTarget {
                id: source,
                direction: PortDirection::Output,
            });
            let destination_node = self.node_of_port(PortTarget {
                id: destination,
                direction: PortDirection::Input,
            });
            match (source_node, destination_node) {
                (Some(src), Some(dst)) if src == dst => CandidateStatus::Cycles,
                (Some(src), Some(dst)) if self.would_cycle(src, dst) => CandidateStatus::Cycles,
                _ if !self.width_compatible(drag, target) => CandidateStatus::Incompatible,
                _ if self.wires.iter().any(|wire| wire.dst_port == destination) => {
                    CandidateStatus::Displacing
                }
                _ => CandidateStatus::Valid,
            }
        };
        ConnectionCandidate {
            target: ConnectionTarget::Port(target),
            from_body,
            node,
            status,
        }
    }

    /// Whether the drag's width fits the destination input, judged by that
    /// port's own width policy (design 27): a sidechain input accepts any
    /// source on this world, a main input still requires equal widths. A
    /// port missing from the world stays incompatible, as before.
    fn width_compatible(&self, drag: PortTarget, target: PortTarget) -> bool {
        // Whichever end was picked up, the input is the destination and the
        // output across the drag is the source whose width is judged: an
        // input-started drag must not be measured against itself.
        let (source, destination) = match drag.direction {
            PortDirection::Output => (drag, target),
            PortDirection::Input => (target, drag),
        };
        let (Some(source_width), Some(input)) = (
            self.port_of(source).map(|port| port.channels),
            self.port_of(destination),
        ) else {
            return false;
        };
        match input.kind {
            moiren_core::graph::PortKind::Sidechain => true,
            moiren_core::graph::PortKind::Main => input.channels == source_width,
        }
    }

    fn resolve_bus_append(
        &self,
        drag: PortTarget,
        node: moiren_core::graph::NodeId,
        channels: usize,
    ) -> ConnectionCandidate {
        let status = match self.node_of_port(drag) {
            Some(source) if self.would_cycle(source, node) => CandidateStatus::Cycles,
            Some(_) if self.channels_of(drag) == Some(channels) => CandidateStatus::Valid,
            _ => CandidateStatus::Incompatible,
        };
        ConnectionCandidate {
            target: ConnectionTarget::NewBusInput,
            from_body: true,
            node,
            status,
        }
    }
}

impl CanvasNode {
    fn icon(mut self, icon: &'static str) -> Self {
        self.icon = Some(icon);
        self
    }
    fn at(mut self, x: f32, y: f32) -> Self {
        self.x = x;
        self.y = y;
        self
    }
    fn ports(mut self, input: bool, output: bool) -> Self {
        self.input_count = usize::from(input);
        self.output_count = usize::from(output);
        self
    }
    fn with_tint(mut self, tint: Hsla) -> Self {
        self.tint = Some(tint);
        self
    }
}

fn has_gain_reduction(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Compressor
            | NodeKind::Gate
            | NodeKind::Expander
            | NodeKind::Ducker
            | NodeKind::Limiter
    )
}

fn make_knob(
    state: &crate::service::GraphNodeState,
    control: KnobControl,
    label: String,
) -> CardKnob {
    let value = control.current(state);
    CardKnob {
        control,
        label,
        value_text: control.snapshot_text(state, value),
        position: control.position(value),
        origin: control.spec().origin as f32,
    }
}

fn populate_default_knobs(
    card: &mut CanvasNode,
    kind: NodeKind,
    state: &crate::service::GraphNodeState,
) {
    let knob = |control: KnobControl, label: String| make_knob(state, control, label);
    match kind {
        NodeKind::Source | NodeKind::Sink | NodeKind::Bus => {
            card.knobs
                .push(knob(KnobControl::StripLevel, t!("Gain").to_string()));
            if matches!(
                state.source,
                Some(crate::service::InputSelection::Tone { .. })
            ) {
                card.knobs.push(knob(
                    KnobControl::ToneFrequency,
                    t!("Frequency").to_string(),
                ));
            }
        }
        NodeKind::Gain => {
            card.knobs
                .push(knob(KnobControl::GainLevel, t!("Gain").to_string()));
        }
        NodeKind::Pan => {
            card.knobs
                .push(knob(KnobControl::PanPosition, t!("Balance").to_string()));
        }
        NodeKind::Delay => {
            card.knobs
                .push(knob(KnobControl::DelayTime, t!("Time").to_string()));
            card.knobs
                .push(knob(KnobControl::DelayMix, t!("Wet mix").to_string()));
        }
        NodeKind::Compressor => {
            card.knobs.push(knob(
                KnobControl::CompressorThreshold,
                t!("Threshold").to_string(),
            ));
            card.knobs
                .push(knob(KnobControl::CompressorRatio, t!("Ratio").to_string()));
        }
        NodeKind::Ducker => {
            card.knobs.push(knob(
                KnobControl::DuckerThreshold,
                t!("Threshold").to_string(),
            ));
            card.knobs
                .push(knob(KnobControl::DuckerDepth, t!("Depth").to_string()));
        }
        NodeKind::Expander => {
            card.knobs.push(knob(
                KnobControl::ExpanderThreshold,
                t!("Threshold").to_string(),
            ));
            card.knobs
                .push(knob(KnobControl::ExpanderRatio, t!("Ratio").to_string()));
        }
        NodeKind::Gate => card.knobs.push(knob(
            KnobControl::GateThreshold,
            t!("Threshold").to_string(),
        )),
        NodeKind::Limiter => card.knobs.push(knob(
            KnobControl::LimiterThreshold,
            t!("Threshold").to_string(),
        )),
        _ => {}
    }
    if !card.knobs.is_empty() {
        card.body_height = theme::card::KNOB_BODY_H
            * if card.knobs[0].control.horizontal() {
                card.knobs.len() as f32
            } else {
                1.
            };
    }
}

fn populate_curve(
    card: &mut CanvasNode,
    kind: NodeKind,
    state: &crate::service::GraphNodeState,
    sample_rate: f64,
) {
    match kind {
        NodeKind::Eq => {
            card.curve = Some(curves::CurveSpec::Eq {
                settings: state.builtin.eq().cloned().unwrap_or_default(),
                sample_rate,
            });
        }
        NodeKind::Compressor => {
            card.curve = Some(curves::CurveSpec::Dynamics(
                curves::DynamicsCurve::compressor(&state.compressor),
            ));
        }
        NodeKind::Ducker => {
            card.curve = state
                .builtin
                .ducker()
                .copied()
                .map(curves::CurveSpec::Ducker);
        }
        NodeKind::Expander => {
            card.curve = state
                .builtin
                .expander()
                .map(curves::DynamicsCurve::expander)
                .map(curves::CurveSpec::Dynamics);
        }
        NodeKind::Gate => {
            if let Some(settings) = state.builtin.gate() {
                card.curve = Some(curves::CurveSpec::Dynamics(curves::DynamicsCurve::gate(
                    settings,
                )));
            }
        }
        NodeKind::Limiter => {
            if let Some(settings) = state.builtin.limiter() {
                card.curve = Some(curves::CurveSpec::Dynamics(curves::DynamicsCurve::limiter(
                    settings,
                )));
            }
        }
        _ => {}
    }
    // Every dynamics card wears the audition badge off the same request
    // (design 27 §3.1): the Ducker reads its copy through the same accessor
    // as the four kinds whose curve is a plain transfer.
    card.audition_sidechain = state
        .sidechain(kind)
        .is_some_and(|settings| settings.audition);
    if card.curve.is_some() {
        card.body_height = theme::card::CURVE_BODY_H
            + if card.knobs.is_empty() {
                0.
            } else {
                theme::card::KNOB_BODY_H + 8.
            };
    }
}

pub(super) fn populate_details_chip(card: &mut CanvasNode, kind: NodeKind, has_plugin: bool) {
    let details = match kind {
        NodeKind::ChannelMapper => Some((t!("Edit routing"), "route", false)),
        NodeKind::Plugin => Some(if has_plugin {
            (t!("Open UI"), "sliders", false)
        } else {
            (t!("Choose plugin"), "plug", true)
        }),
        NodeKind::Meter | NodeKind::SpectrumAnalyzer => Some((t!("Settings"), "settings", false)),
        _ => None,
    };
    if let Some((label, icon, unbound)) = details {
        card.binding = Some(BindingChip {
            label: label.into_owned(),
            icon,
            unbound,
        });
        card.opens_details = true;
        if matches!(kind, NodeKind::ChannelMapper | NodeKind::SpectrumAnalyzer) {
            card.body_height += theme::card::CHIP_BODY_H;
        }
    }
}

/// Build the WYSIWYG drag-preview card for a library template using the exact
/// same knob, curve, chip and body-height assembly as live canvas cards.
pub(super) fn template_preview_card(
    template: super::node_catalog::NodeTemplate,
    origin: (f32, f32),
    (input_count, has_output): (usize, bool),
) -> CanvasNode {
    use super::node_catalog::NodeTemplate;
    let kind = template.kind().unwrap_or(NodeKind::Plugin);
    let icon = template.icon();
    let tint = template.tint();
    let mut preview_graph = moiren_core::graph::LogicalGraph::new();
    let preview_id = preview_graph
        .create_node(kind, 2)
        .expect("stereo preview node");
    let state = crate::service::GraphNodeState {
        id: preview_id,
        label: String::new(),
        gain: 1.,
        pan: 0.,
        mono: false,
        swap: false,
        mixer: Default::default(),
        compressor: Default::default(),
        builtin: crate::service::BuiltinState::for_kind(kind),
        source: (template == NodeTemplate::Tone)
            .then_some(crate::service::InputSelection::Tone { frequency_hz: 440. }),
        output_endpoint_id: None,
        plugin: None,
        tint: None,
        media: None,
    };
    let detail = match template {
        NodeTemplate::Input => t!("Choose a source").into_owned(),
        NodeTemplate::VirtualDevice => t!("Choose virtual input").into_owned(),
        NodeTemplate::Output => t!("Choose an output").into_owned(),
        NodeTemplate::Ducker => t!("Not connected").into_owned(),
        _ => t!("L/R").into_owned(),
    };
    let mut card = node("drag-preview", &t!(template.title()), detail)
        .at(origin.0, origin.1)
        .icon(icon)
        .with_tint(tint);
    card.is_bus = kind == NodeKind::Bus;
    card.input_count = input_count;
    card.output_count = usize::from(has_output);
    card.gain_reduction = has_gain_reduction(kind);
    populate_default_knobs(&mut card, kind, &state);
    if kind == NodeKind::Recorder {
        card.recording = Some(CardRecording { phase: None });
        card.body_height = card.body_height.max(theme::card::RECORD_BODY_H);
    }
    if kind == NodeKind::MediaPlaylist {
        card.media = Some(CardMedia {
            phase: crate::service::MediaPhase::Stopped,
            mode: crate::service::PlayMode::Sequential,
            playlist_name: String::new(),
            tracks: Vec::new(),
            current: None,
            importing: false,
            console: CardConsole::default(),
        });
        card.body_height = card.body_height.max(theme::card::MEDIA_BODY_H);
        card.knobs.push(make_knob(
            &state,
            KnobControl::VirtualInputGain,
            t!("Gain").to_string(),
        ));
    }
    match template {
        NodeTemplate::Input => {
            card.binding = Some(BindingChip {
                label: t!("Choose a source").into_owned(),
                icon,
                unbound: true,
            });
            card.body_height += theme::card::CHIP_BODY_H;
        }
        NodeTemplate::VirtualDevice => {
            card.binding = Some(BindingChip {
                label: t!("Choose virtual input").into_owned(),
                icon,
                unbound: true,
            });
            card.body_height += theme::card::CHIP_BODY_H;
        }
        NodeTemplate::Output => {
            card.binding = Some(BindingChip {
                label: t!("Choose an output").into_owned(),
                icon: "speaker",
                unbound: true,
            });
            card.body_height += theme::card::CHIP_BODY_H;
        }
        _ => {}
    }
    if kind == NodeKind::ChannelMapper
        && let Some(settings) = state.builtin.channel_mapper()
    {
        let preview = crate::service::channel_weights(settings, 2, 2);
        let shown_rows = preview.len().min(theme::card::MATRIX_LIMIT);
        card.matrix = Some(preview);
        card.body_height =
            theme::card::MATRIX_LABEL_H + theme::card::MATRIX_STRIDE * shown_rows as f32 + 8.;
    }
    populate_curve(&mut card, kind, &state, 48_000.);
    if kind == NodeKind::SpectrumAnalyzer {
        card.spectrum = true;
        card.body_height = theme::card::SPECTRUM_BODY_H;
    }
    card.channel_splitter = kind == NodeKind::ChannelSplitter;
    populate_details_chip(&mut card, kind, false);
    card
}
