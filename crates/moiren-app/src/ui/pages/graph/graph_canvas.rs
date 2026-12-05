//! Presentation-only graph projection with shared camera, layout and wire geometry.

use gpui_kit::*;
use rust_i18n::t;

use crate::service::AppSnapshot;
use crate::ui::theme;

mod camera;
pub mod curves;
mod frame;
mod knob;
mod layout;
mod overlays;
mod wire;

pub use camera::Camera;
pub use curves::CurveSpec;
pub use frame::{CanvasFrame, HitTarget, PortDirection, PortTarget};
pub use knob::{CardKnob, FaderAxis, KnobControl};
pub(super) use layout::matrix_cell;
pub use layout::{ChipLayout, KnobLayout, NodeLayout, RecordingLayout, TextLayout};
pub use overlays::{OverlayRects, carve};
pub use wire::{WireCurve, WireGeometry};

#[cfg(test)]
mod tests;

/// One port on a canvas node: identity plus the channel count connection
/// compatibility is judged against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CanvasPort {
    pub id: moiren_core::graph::PortId,
    pub channels: usize,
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
    /// Same-direction target or channel mismatch.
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
    /// Knob controls exposed on the body (design 18 B3); empty for kinds
    /// whose body is informational.
    pub knobs: Vec<CardKnob>,
    /// IO binding chip for source/sink cards.
    pub binding: Option<BindingChip>,
    pub opens_details: bool,
    /// Channel-mapper preview weights, rows × cols (capped at 8 × 8).
    pub matrix: Option<Vec<Vec<f64>>>,
    /// Rack stage icon names, in chain order.
    pub rack_stages: Vec<&'static str>,
    /// Static curve thumbnail (EQ response or dynamics transfer).
    pub curve: Option<curves::CurveSpec>,
    /// The spectrum analyzer's live plot body (design 18 B3): the geometry
    /// is projected here, the curve itself reaches the screen through the
    /// hot layer at paint time and never enters the projection.
    pub spectrum: bool,
    /// The recorder card's session strip: discrete state and the output
    /// file name, painted with the cached card. `None` on non-recorder
    /// kinds; the ticking duration rides the hot layer instead.
    pub recording: Option<CardRecording>,
}

/// A recorder card's session state for the canvas: the service phase, with
/// `None` meaning "no session yet", and the output file name (empty when
/// idle). Only discrete values live here — graph-page cache keys must stay
/// free of the per-second duration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardRecording {
    pub phase: Option<crate::service::RecordingPhase>,
    pub file_name: String,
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
    /// whose plot earns a wider, 4:3 card.
    pub fn width(&self) -> f32 {
        if self.spectrum {
            theme::card::SPECTRUM_W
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
        channels: 2,
        knobs: Vec::new(),
        binding: None,
        opens_details: false,
        matrix: None,
        rack_stages: Vec::new(),
        curve: None,
        spectrum: false,
        recording: None,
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
        NodeKind::Eq => state.builtin.eq().map_or_else(
            || channels.to_string(),
            |settings| {
                format!(
                    "{:.0} Hz · {:+.1} dB",
                    settings.frequency_hz, settings.gain_db
                )
            },
        ),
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
        NodeKind::Rack => state.builtin.rack().map_or_else(
            || t!("Empty rack").to_string(),
            |settings| {
                // English keeps its plural; zh-CN shares one form for both keys.
                if settings.slots.len() == 1 {
                    t!("%{count} stage", count = settings.slots.len()).to_string()
                } else {
                    t!("%{count} stages", count = settings.slots.len()).to_string()
                }
            },
        ),
        _ => channels.to_string(),
    }
}

/// One rack stage's glyph, matching the standalone card icons.
fn rack_stage_icon(processor: &moiren_engine::rack::RackProcessor) -> &'static str {
    use moiren_engine::rack::RackProcessor;
    match processor {
        RackProcessor::Gain { .. } => "volume",
        RackProcessor::Pan { .. } => "arrows-horizontal",
        RackProcessor::Compressor(_) => "arrows-minimize",
        RackProcessor::Eq(_) => "wave-square",
        RackProcessor::Gate(_) => "door",
        RackProcessor::Limiter(_) => "wall",
        RackProcessor::Delay(_) => "clock",
        RackProcessor::ChannelMapper(_) => "route",
    }
}

impl CanvasWorld {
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
            let row = rows.entry(level).or_insert(0usize);
            let key = format!("{id:?}");
            let position = positions
                .get(&id)
                .copied()
                .unwrap_or((32. + level as f32 * 330., 80. + *row as f32 * 170.));
            *row += 1;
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
            card.gain_reduction =
                matches!(logical.kind(), NodeKind::Compressor | NodeKind::Limiter);
            card.faults = faulted.remove(&id).unwrap_or_default();
            card.faulted = !card.faults.is_empty();
            card.preparing = preparing.contains(&id);
            card.channels = logical.channels();
            let knob = |control: KnobControl, label: String| {
                let value = control.current(state);
                CardKnob {
                    control,
                    label,
                    value_text: control.value_text(value),
                    position: control.position(value),
                    origin: control.spec().origin as f32,
                }
            };
            match logical.kind() {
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
                NodeKind::Eq => {
                    card.knobs
                        .push(knob(KnobControl::EqFrequency, t!("Frequency").to_string()));
                    card.knobs
                        .push(knob(KnobControl::EqGain, t!("Gain").to_string()));
                }
                NodeKind::Compressor => {
                    card.knobs.push(knob(
                        KnobControl::CompressorThreshold,
                        t!("Threshold").to_string(),
                    ));
                    card.knobs
                        .push(knob(KnobControl::CompressorRatio, t!("Ratio").to_string()));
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
            if logical.kind() == NodeKind::Recorder {
                let state = recording.remove(&id);
                card.recording = Some(CardRecording {
                    phase: state.as_ref().map(|state| state.phase),
                    file_name: state.map(|state| state.file_name).unwrap_or_default(),
                });
                card.body_height = card.body_height.max(theme::card::RECORD_BODY_H);
            }
            // IO binding chips: sources and sinks name what they are wired
            // to; tone sources show their frequency knob instead.
            let catalog = &snapshot.catalog;
            let bound_export = super::binding_choices::bound_export(snapshot, id);
            match logical.kind() {
                NodeKind::Source | NodeKind::Sink if bound_export.is_some() => {
                    if let Some(export) = bound_export {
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
                    Some(crate::service::InputSelection::Process {
                        pid,
                        creation_time_100ns,
                    }) => {
                        card.binding = Some(BindingChip {
                            label: catalog
                                .processes
                                .iter()
                                .find(|row| {
                                    row.pid == *pid
                                        && row.creation_time_100ns == *creation_time_100ns
                                })
                                .map_or_else(|| format!("PID {pid}"), |row| row.name.clone()),
                            icon: "app",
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
                                    Some(super::node_catalog::SourceClass::Application) => {
                                        t!("Choose application audio")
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
            match logical.kind() {
                NodeKind::Eq => {
                    card.curve = Some(curves::CurveSpec::Eq(
                        state.builtin.eq().cloned().unwrap_or_default(),
                    ));
                }
                NodeKind::Compressor => {
                    card.curve = Some(curves::CurveSpec::Dynamics(
                        curves::DynamicsCurve::compressor(&state.compressor),
                    ));
                }
                NodeKind::Gate => {
                    if let Some(settings) = state.builtin.gate() {
                        card.curve = Some(curves::CurveSpec::Dynamics(
                            curves::DynamicsCurve::gate(settings),
                        ));
                    }
                }
                NodeKind::Limiter => {
                    if let Some(settings) = state.builtin.limiter() {
                        card.curve = Some(curves::CurveSpec::Dynamics(
                            curves::DynamicsCurve::limiter(settings),
                        ));
                    }
                }
                _ => {}
            }
            if card.curve.is_some() {
                card.body_height = theme::card::CURVE_BODY_H
                    + if card.knobs.is_empty() {
                        0.
                    } else {
                        theme::card::KNOB_BODY_H + 8.
                    };
            }
            // The spectrum analyzer's live body (design 18 B3): a square
            // card with a log-frequency plot the hot layer paints into, and
            // the vertical meter the curve nodes use.
            if logical.kind() == NodeKind::SpectrumAnalyzer {
                card.spectrum = true;
                card.body_height = theme::card::SPECTRUM_BODY_H;
            }
            // Rack chain: one glyph per stage.
            if logical.kind() == NodeKind::Rack
                && let Some(settings) = state.builtin.rack()
            {
                card.rack_stages = settings
                    .slots
                    .iter()
                    .map(|slot| rack_stage_icon(&slot.processor))
                    .collect();
                card.body_height = theme::card::CHIP_BODY_H;
            }
            let details = match logical.kind() {
                NodeKind::ChannelMapper => Some((t!("Edit routing"), "route")),
                NodeKind::Rack => Some((t!("Edit rack"), "route")),
                NodeKind::Plugin => Some((t!("Plugin settings"), "settings")),
                NodeKind::Meter | NodeKind::SpectrumAnalyzer => Some((t!("Settings"), "settings")),
                _ => None,
            };
            if let Some((label, icon)) = details {
                card.binding = Some(BindingChip {
                    label: label.into_owned(),
                    icon,
                    unbound: false,
                });
                card.opens_details = true;
                if matches!(
                    logical.kind(),
                    NodeKind::ChannelMapper | NodeKind::SpectrumAnalyzer
                ) || !card.rack_stages.is_empty()
                {
                    card.body_height += theme::card::CHIP_BODY_H;
                }
            }
            card.input_ports = logical
                .inputs()
                .iter()
                .map(|port| CanvasPort {
                    id: port.id(),
                    channels: port.channels(),
                })
                .collect();
            card.output_count = logical.outputs().len();
            card.output_ports = logical
                .outputs()
                .iter()
                .map(|port| CanvasPort {
                    id: port.id(),
                    channels: port.channels(),
                })
                .collect();
            nodes.push(card);
        }
        let wires = graph
            .graph
            .edges()
            .iter()
            .filter_map(|edge| {
                let a = nodes.iter().find(|n| n.node_id == Some(edge.src()))?;
                let b = nodes.iter().find(|n| n.node_id == Some(edge.dst()))?;
                let input = graph
                    .graph
                    .get_node(edge.dst())
                    .ok()?
                    .inputs()
                    .iter()
                    .position(|p| p.id() == edge.dst_port())?;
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

    /// The channel count of a port on this world's nodes.
    fn channels_of(&self, port: PortTarget) -> Option<usize> {
        self.nodes.iter().find_map(|node| match port.direction {
            PortDirection::Input => node
                .input_ports
                .iter()
                .find(|p| p.id == port.id)
                .map(|p| p.channels),
            PortDirection::Output => node
                .output_ports
                .iter()
                .find(|p| p.id == port.id)
                .map(|p| p.channels),
        })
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
                _ if self.channels_of(drag).is_none()
                    || self.channels_of(target).is_none()
                    || self.channels_of(drag) != self.channels_of(target) =>
                {
                    CandidateStatus::Incompatible
                }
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
