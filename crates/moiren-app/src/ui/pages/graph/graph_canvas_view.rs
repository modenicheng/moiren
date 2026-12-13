//! Graph painting and input consume the same prepaint frame and viewport clip.

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::prelude::*;
use gpui_kit::*;
use moiren_i18n::t;

use super::graph_canvas::{
    Camera, CanvasFrame, CanvasNode, CanvasWire, CanvasWorld, ConnectionCandidate,
    ConnectionTarget, DragGuides, HitTarget, KnobControl, MediaControl, MediaPaint, OverlayRects,
    PortDirection, PortTarget, RecordAction, WireCurve, WireGeometry,
};
use crate::ui::monitoring::{DisplayLevel, SpectrumCurve};
use crate::ui::observe::TestObserve;
use crate::ui::shared_frame::SharedFrame;
use crate::ui::theme;

use super::virtual_apps::{self, RowPress};
mod nodes;
pub(in crate::ui::pages::graph) use nodes::{
    ApplicationsPaint, MediaRowContext, paint_app_drag, paint_application_status,
    paint_applications, paint_media_row_content, warning_lead,
};
pub(in crate::ui::pages::graph) use nodes::{card_clip_hit, fader_clip_bounds, media_mode_icon};

/// The transport-look decision, re-exported for the canvas
/// layout tests.
#[cfg(test)]
pub(in crate::ui) use nodes::transport_look;
pub(in crate::ui) use nodes::{CanvasShapesHandle, Paint};
pub(in crate::ui) use nodes::{
    paint_fader_track, paint_fault_banner, paint_fault_tooltip, paint_meter_bars, paint_node,
    paint_recording_clocks, paint_spectrum_body, paint_virtual_fader,
};

// The callback aliases ride `pub(in crate::ui)` so the window-side page
// builders can name them when they construct [`CanvasCallbacks`] fields.
pub(in crate::ui) type WindowAppFn<Argument> = Box<dyn Fn(Argument, &mut Window, &mut App)>;
pub(in crate::ui) type WindowAppCallback<Argument> = dyn Fn(Argument, &mut Window, &mut App);
pub(in crate::ui) type CameraFitFn = dyn Fn(&Camera, Size<Pixels>, &mut Window, &mut App);
pub(in crate::ui) type SelectFn = dyn Fn(&str, &mut Window, &mut App);
pub(in crate::ui) type ZoomFn = dyn Fn((f32, Point<Pixels>, ZoomInput), &mut Window, &mut App);

#[derive(Clone, Copy)]
pub(in crate::ui) enum ZoomInput {
    Wheel,
    Pinch(TouchPhase),
}

/// One node's live meter reading: display ballistics plus the latched clip
/// state, read at paint time so meter motion repaints without re-projecting
/// the graph.
#[derive(Debug, Clone, Copy)]
pub(in crate::ui) struct NodeMeterReading {
    pub levels: Option<[DisplayLevel; 2]>,
    pub mono: Option<DisplayLevel>,
    pub clips: [bool; 2],
    pub reduction_db: Option<f32>,
}

pub(in crate::ui) type NodeLevelsFn =
    dyn Fn(moiren_core::graph::NodeId, &App) -> Option<NodeMeterReading>;
/// One analyzer's curve for the cached canvas: an owned copy taken at
/// rebuild time, so the paint closure needs no borrow into the shell's
/// subscription table (the hot layer reads that table directly).
pub(in crate::ui) struct NodeSpectrumReading {
    pub points: Box<[f32]>,
    pub lo_hz: f64,
    pub hi_hz: f64,
}

impl NodeSpectrumReading {
    pub fn curve(&self) -> SpectrumCurve<'_> {
        SpectrumCurve {
            points: &self.points,
            lo_hz: self.lo_hz,
            hi_hz: self.hi_hz,
        }
    }
}

pub(in crate::ui) type NodeSpectrumFn =
    dyn Fn(moiren_core::graph::NodeId, &App) -> Option<NodeSpectrumReading>;

/// What a card's live surfaces show in one paint: the meter reading, the
/// analyzer curve and the media card's scroll/drag bundle, all read (or
/// assembled) at paint time, none part of the projection.
#[derive(Clone, Copy, Default)]
pub(in crate::ui) struct NodeLive<'a> {
    pub meters: Option<&'a NodeMeterReading>,
    pub spectrum: Option<SpectrumCurve<'a>>,
    /// A media card's paint state; [`MediaPaint::default`] for every other
    /// kind.
    pub media: MediaPaint,
}

/// The shell's readers for those surfaces, consulted per visible card.
#[derive(Clone, Copy)]
struct LiveReaders<'a> {
    levels: &'a NodeLevelsFn,
    spectrum: &'a NodeSpectrumFn,
}
/// The frame the canvas prepaint projected most recently. Shell-owned so the
/// page's hot layer can repaint bars over the cached canvas between cache
/// rebuilds, exactly like the canvas painted them.
pub(in crate::ui) type PreparedFrame = SharedFrame<CanvasFrame>;

pub(super) struct KnobPress {
    pub node: String,
    pub control: KnobControl,
    pub axis: f32,
    pub fader: Option<super::graph_canvas::FaderAxis>,
}

pub type PluginDropFn =
    WindowAppCallback<(super::library::PluginDragItem, (f32, f32), Option<String>)>;

pub struct CanvasCallbacks {
    pub focus: FocusHandle,
    /// The connection drag in flight: the port it pulls from, the cursor in
    /// world units, and — when the drag picked an edge up off its input —
    /// that input, which the caller has already dropped from the world so
    /// the head paints free.
    pub connection: Option<(PortTarget, (f32, f32), Option<moiren_core::graph::PortId>)>,
    /// Live ballistics-smoothed bar readings per node, consulted at paint
    /// time so meter motion repaints without rebuilding this element tree.
    pub node_levels: Rc<NodeLevelsFn>,
    /// Live spectrum curves per analyzer node, for the same reason.
    pub node_spectrum: Rc<NodeSpectrumFn>,
    pub on_port_down: Rc<WindowAppCallback<(PortTarget, (f32, f32))>>,
    pub on_port_up: Rc<WindowAppCallback<Option<ConnectionCandidate>>>,
    /// A knob dial press: canvas node id, control, window y. Starts a
    /// value drag (or a double-click reset).
    pub(super) on_knob_down: Rc<WindowAppCallback<KnobPress>>,
    /// Wheel notches over a knob dial: positive = up = increase.
    pub on_matrix_cell: Rc<WindowAppCallback<(String, usize, usize)>>,
    pub on_knob_wheel: Rc<WindowAppCallback<(String, KnobControl, f32)>>,
    /// The expander glyph was pressed; opens the detail window.
    pub on_expand: Rc<WindowAppCallback<String>>,
    /// A binding chip was pressed: canvas node id plus the chip's window
    /// rect, which anchors the endpoint menu.
    pub on_chip: Rc<WindowAppCallback<(String, Bounds<Pixels>)>>,
    pub(super) on_app_row: Rc<WindowAppCallback<RowPress>>,
    pub(super) on_app_release: Rc<WindowAppCallback<Option<Point<Pixels>>>>,
    /// A recorder card's transport slot was pressed, carrying the affordance
    /// the phase offered at that position.
    pub on_record: Rc<WindowAppCallback<(String, RecordAction)>>,
    /// A media card's inner control was pressed: canvas node id plus the
    /// control. Transport, mode, row select/remove and import dispatch here.
    pub(super) on_media_control: Rc<WindowAppCallback<(String, MediaControl)>>,
    /// A track row's drag handle was pressed: the resolved node id plus the
    /// row index. Starts the track reorder gesture.
    pub(super) on_media_handle: Rc<WindowAppCallback<super::media_card::HandlePress>>,
    /// The left button came up (or was lost outside the window): commits
    /// or cancels the track reorder gesture.
    pub(super) on_media_release: Rc<WindowAppCallback<Option<Point<Pixels>>>>,
    /// A waveform scrub press on a media card: the resolved node id. Arms
    /// the seek gesture; the release dispatches.
    pub(super) on_media_seek_press: Rc<WindowAppCallback<super::media_seek::SeekPress>>,
    /// The left button came up (or was lost outside the window): settles
    /// the waveform scrub — one final seek, or a cancel when lost.
    pub(super) on_media_seek_release: Rc<WindowAppCallback<Option<Point<Pixels>>>>,
    /// A faulted card's "!" badge was pressed: canvas node id plus the
    /// badge's window rect, which anchors the fault detail popover.
    pub on_badge: Rc<WindowAppCallback<(String, Bounds<Pixels>)>>,
    pub on_connection_move: Rc<WindowAppCallback<(f32, f32)>>,
    pub on_delete: Rc<WindowAppCallback<()>>,
    pub on_cancel: Rc<WindowAppCallback<()>>,
    pub on_drop_node: Rc<WindowAppCallback<(super::node_catalog::NodeTemplate, (f32, f32))>>,
    pub on_drop_plugin: Rc<PluginDropFn>,
    pub on_background_down: Rc<WindowAppCallback<(MouseDownEvent, Bounds<Pixels>)>>,
    pub on_canvas_mouse_move: WindowAppFn<(Point<Pixels>, Option<MouseButton>)>,

    pub on_zoom: Rc<ZoomFn>,
    pub on_pan: WindowAppFn<(f32, f32)>,
    pub(super) on_application_scroll: virtual_apps::ScrollApplications,
    /// Wheel over a media card's list window: `(node, position, delta, limit)`.
    pub(super) on_media_scroll: super::media_card::ScrollMedia,
    pub on_select_node: Rc<SelectFn>,
    pub on_select_wire: Rc<SelectFn>,
    pub on_camera_fit: Rc<CameraFitFn>,
}

fn paint_grid(frame: &CanvasFrame, window: &mut Window) {
    let zoom = frame.camera.zoom;
    let minor = theme::CANVAS_GRID * zoom;
    let minor_alpha = ((zoom - 0.5) / 0.35).clamp(0., 1.);
    let viewport = frame.viewport();
    for (spacing, color) in [
        (minor, theme::GRID_LINE.opacity(minor_alpha)),
        (major_grid_step(zoom), theme::GRID_MAJOR_LINE),
    ] {
        if color.a <= 0. {
            continue;
        }
        let mut left = frame.camera.pan_x.rem_euclid(spacing);
        while left < viewport.size.width {
            window.paint_quad(fill(
                frame.window_rect(Bounds {
                    origin: point(left.round(), 0.),
                    size: size(1., viewport.size.height),
                }),
                color,
            ));
            left += spacing;
        }
        let mut top = frame.camera.pan_y.rem_euclid(spacing);
        while top < viewport.size.height {
            window.paint_quad(fill(
                frame.window_rect(Bounds {
                    origin: point(0., top.round()),
                    size: size(viewport.size.width, 1.),
                }),
                color,
            ));
            top += spacing;
        }
    }
}

fn major_grid_step(zoom: f32) -> f32 {
    // Keep major lines on the same world lattice when fit zooms below 25%.
    let level = (0.25 / zoom).log2().ceil().max(0.);
    theme::CANVAS_GRID * 4. * level.exp2() * zoom
}

/// The snap alignment guides (item F): world-space vertical/horizontal
/// lines painted above the grid while a card drag is aligned. The guides
/// ride the rebuild capture, not the cached world: the world is reused
/// across drag rebuilds, and the guide value changes only when the snap
/// target does (audit A-1).
fn paint_snap_guides(frame: &CanvasFrame, guides: DragGuides, window: &mut Window) {
    let viewport = frame.viewport();
    if let Some(x) = guides.x {
        let left = frame.camera.world_to_canvas((x, 0.)).0;
        if (0. ..=viewport.size.width).contains(&left) {
            window.paint_quad(fill(
                frame.window_rect(Bounds {
                    origin: point(left, 0.),
                    size: size(1., viewport.size.height),
                }),
                theme::controls::FOCUS,
            ));
        }
    }
    if let Some(y) = guides.y {
        let top = frame.camera.world_to_canvas((0., y)).1;
        if (0. ..=viewport.size.height).contains(&top) {
            window.paint_quad(fill(
                frame.window_rect(Bounds {
                    origin: point(0., top),
                    size: size(viewport.size.width, 1.),
                }),
                theme::controls::FOCUS,
            ));
        }
    }
}

/// One wire between its endpoints, shared by the cached canvas and the hot
/// layer's dragged-entity paint so both stroke identically.
pub(in crate::ui) fn paint_wire(
    frame: &CanvasFrame,
    wire: &CanvasWire,
    geometry: &WireGeometry,
    origin: (f32, f32),
    selected: bool,
    connected: bool,
    window: &mut Window,
) {
    let width = ((if selected {
        2.8
    } else if connected {
        2.
    } else {
        1.6
    }) * frame.camera.zoom)
        .max(if selected { 1.8 } else { 0.75 });
    if selected && let Ok(halo) = geometry.stroke(width + 5., origin) {
        window.paint_path(halo, theme::halo(theme::controls::FOCUS));
    }
    if let Ok(path) = geometry.stroke(width, origin) {
        window.paint_path(
            path,
            if selected {
                theme::TEXT
            } else {
                wire.tint.unwrap_or(theme::controls::FOCUS)
            },
        );
    }
}

/// The gesture and selection capture the cached canvas paint closure replays
/// between rebuilds: the selection's canvas-id identity, the selected wire,
/// the snap guides, and the dragged entities the cached canvas freezes out
/// (they paint through the hot layer at the live drag offset — audit A-1).
/// The page captures these at rebuild time; the key guarantees a rebuild
/// whenever any of them changes.
pub struct CanvasPaintState {
    pub selected_nodes: std::rc::Rc<Vec<String>>,
    pub selected_wire: Option<std::rc::Rc<str>>,
    pub guides: DragGuides,
    pub drag_hidden: Vec<moiren_core::graph::NodeId>,
    pub application_scroll: std::collections::BTreeMap<moiren_core::graph::NodeId, f32>,
    pub media_scroll: std::collections::BTreeMap<moiren_core::graph::NodeId, f32>,
    /// The track drag-sort past its threshold: the card and the row it
    /// picked up. The cached canvas paints that row's slot empty for the
    /// gesture's whole duration (the hot layer's ghost stands in for it),
    /// so the key flips exactly at the gesture's start and end.
    pub media_drag: Option<(moiren_core::graph::NodeId, usize)>,
}

fn paint_canvas_layer(
    frame: &CanvasFrame,
    state: &CanvasPaintState,
    readers: LiveReaders<'_>,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let CanvasPaintState {
        selected_nodes,
        selected_wire,
        guides,
        drag_hidden,
        media_drag,
        ..
    } = state;
    let Paint { shapes, window } = paint;
    window.with_content_mask(
        Some(ContentMask {
            bounds: frame.bounds,
        }),
        |window| {
            paint_grid(frame, window);
            paint_snap_guides(frame, *guides, window);
            let origin = (
                f32::from(frame.bounds.origin.x),
                f32::from(frame.bounds.origin.y),
            );
            for (wire, geometry) in frame.world.wires.iter().zip(&frame.wires) {
                // The dragged selection's wires move with the cards: the
                // hot layer paints them live at the drag offset, so the
                // cached canvas leaves them out of its frozen paint.
                if drag_hidden.contains(&wire.src) || drag_hidden.contains(&wire.dst) {
                    continue;
                }
                let selected = selected_wire.as_deref() == Some(wire.id.as_str());
                let connected = selected_nodes
                    .iter()
                    .any(|node| node == &wire.source || node == &wire.destination);
                paint_wire(frame, wire, geometry, origin, selected, connected, window);
            }
            for (node, layout) in frame.world.nodes.iter().zip(&frame.nodes) {
                // A dragged card paints through the hot layer at its live
                // offset; the cached canvas freezes it out (audit A-1).
                if node.node_id.is_some_and(|id| drag_hidden.contains(&id)) {
                    continue;
                }
                if layout.card.intersects(&frame.viewport()) {
                    let spectrum = node
                        .spectrum
                        .then(|| node.node_id.and_then(|id| (readers.spectrum)(id, cx)))
                        .flatten();
                    // A transparent reduction rail cannot erase a stale cached fill.
                    let meters =
                        node.node_id
                            .and_then(|id| (readers.levels)(id, cx))
                            .map(|mut reading| {
                                reading.reduction_db = None;
                                reading
                            });
                    paint_node(
                        frame,
                        node,
                        layout,
                        selected_nodes.iter().any(|selected| selected == &node.id),
                        NodeLive {
                            meters: meters.as_ref(),
                            spectrum: spectrum.as_ref().map(NodeSpectrumReading::curve),
                            // The cached canvas cannot reach the shell, so
                            // the hover highlight rides the hot layer (the
                            // application rows' rule); the scroll offset
                            // rides the prepaint frame and the dragged row
                            // the rebuild capture.
                            media: MediaPaint {
                                scroll: node.node_id.map_or(0., |id| frame.media_scroll(id)),
                                dragging: media_drag
                                    .filter(|(id, _)| Some(*id) == node.node_id)
                                    .map(|(_, from)| from),
                            },
                        },
                        Paint {
                            shapes: &mut *shapes,
                            window: &mut *window,
                        },
                        cx,
                    );
                }
            }
        },
    );
}

/// The connection drag's ghost line and hover verdict: the line snaps to
/// the resolved candidate port when the drop would land (port or body),
/// colors itself by the verdict, and rings the target so the release is
/// never a surprise (design 18 A3). Painted by the hot layer per frame —
/// the drag's cursor must not ride the panel key, so the cached canvas
/// never sees it (audit A-1).
pub(in crate::ui) fn paint_connection_drag(
    frame: &CanvasFrame,
    port: PortTarget,
    cursor: (f32, f32),
    window: &mut Window,
) {
    use super::graph_canvas::CandidateStatus;
    let Some(anchor) = frame.port_position(port) else {
        return;
    };
    let cursor = frame.camera.world_to_canvas(cursor);
    let window_cursor = (
        cursor.0 + f32::from(frame.bounds.origin.x),
        cursor.1 + f32::from(frame.bounds.origin.y),
    );
    let candidate = frame.connection_candidate(window_cursor, port);
    let snap = candidate
        .as_ref()
        .filter(|candidate| {
            matches!(
                candidate.status,
                CandidateStatus::Valid | CandidateStatus::Displacing
            )
        })
        .and_then(|candidate| frame.candidate_position(*candidate));
    let (from, to) = match port.direction {
        PortDirection::Output => (anchor, snap.unwrap_or(cursor)),
        PortDirection::Input => (snap.unwrap_or(cursor), anchor),
    };
    let color = match candidate.as_ref().map(|candidate| candidate.status) {
        Some(CandidateStatus::Incompatible | CandidateStatus::Cycles) => theme::DANGER,
        Some(CandidateStatus::Displacing) => theme::WARNING,
        _ => theme::controls::FOCUS,
    };
    let origin = (
        f32::from(frame.bounds.origin.x),
        f32::from(frame.bounds.origin.y),
    );
    if let Ok(path) = WireCurve::new(from, to)
        .project(Camera {
            zoom: 1.,
            adjusted: true,
            ..Default::default()
        })
        .stroke(2., origin)
    {
        window.paint_path(path, color);
    }
    let Some(candidate) = candidate else {
        return;
    };
    let status_color = match candidate.status {
        CandidateStatus::Valid => theme::controls::FOCUS,
        CandidateStatus::Displacing => theme::WARNING,
        CandidateStatus::Incompatible | CandidateStatus::Cycles => theme::DANGER,
    };
    if let Some(anchor) = frame.candidate_position(candidate) {
        let radius = 9.;
        window.paint_quad(fill(
            frame.window_rect(Bounds {
                origin: point(anchor.0 - radius, anchor.1 - radius),
                size: size(radius * 2., radius * 2.),
            }),
            theme::soft(status_color),
        ));
    }
    if candidate.from_body
        && let Some((_, layout)) = frame
            .world
            .nodes
            .iter()
            .zip(&frame.nodes)
            .find(|(node, _)| node.node_id == Some(candidate.node))
    {
        let card = frame.window_rect(layout.card);
        window.paint_quad(PaintQuad {
            bounds: card,
            corner_radii: (theme::card::RADIUS * layout.scale).into(),
            background: theme::controls::TRANSPARENT.into(),
            border_widths: theme::card::OUTLINE_W.into(),
            border_color: status_color,
            border_style: BorderStyle::default(),
        });
    }
    // A displacing drop fades the wire it would replace before the
    // release commits it.
    if candidate.status == CandidateStatus::Displacing
        && let ConnectionTarget::Port(target) = candidate.target
        && let Some(index) = frame.world.wires.iter().position(|wire| {
            wire.dst_port
                == if port.direction == PortDirection::Input {
                    port.id
                } else {
                    target.id
                }
        })
        && let Ok(path) = frame.wires[index].stroke(3., origin)
    {
        window.paint_path(path, theme::dim(theme::WINDOW_BG));
    }
}

/// Port dots straddle the card edge by their radius; pad the ghost so they
/// stay inside the element.
const PREVIEW_PORT_PAD: f32 = 4.;

/// A fresh template card's port shape: sources only output, the sink only
/// inputs, and the dynamics family already declares its sidechain input
/// (design 27) so the ghost matches the card a drop creates. Split from
/// [`node_drag_preview`] so tests can pin the counts against the real
/// cards' projections.
pub(super) fn ghost_card_ports(template: super::node_catalog::NodeTemplate) -> (usize, bool) {
    use super::node_catalog::NodeTemplate;
    match template {
        NodeTemplate::Input | NodeTemplate::Tone | NodeTemplate::Bus => (0, true),
        NodeTemplate::Output => (1, false),
        NodeTemplate::Compressor | NodeTemplate::Gate | NodeTemplate::Limiter => (2, true),
        _ => (1, true),
    }
}

/// Drag ghost for a library template: the exact default card the drop will
/// create, painted by the shared node painter instead of a bare placeholder.
pub(in crate::ui) fn node_drag_preview(
    template: super::node_catalog::NodeTemplate,
) -> impl IntoElement {
    use super::node_catalog::NodeTemplate;
    // The ghost paints the library's own glyph for the kind, so the card
    // that lands looks exactly like the card that was dragged.
    let icon = template.icon();
    let tint = template.tint();
    let (input_count, has_output) = ghost_card_ports(template);
    // The analyzer's ghost is the analyzer's shape: the wide 4:3 card with
    // its plot furniture, so the drop lands what the drag showed.
    let spectrum = template == NodeTemplate::Spectrum;
    let node = CanvasNode {
        node_id: None,
        is_bus: template == NodeTemplate::Bus,
        id: "drag-preview".into(),
        name: t!(template.title()).to_string(),
        detail: match template {
            NodeTemplate::Input => t!("Choose a source").to_string(),
            NodeTemplate::Output => t!("Choose an output").to_string(),
            _ => t!("L/R").into_owned(),
        },
        icon: Some(icon),
        x: PREVIEW_PORT_PAD,
        y: PREVIEW_PORT_PAD,
        input_count,
        input_ports: Vec::new(),
        output_ports: Vec::new(),
        output_count: usize::from(has_output),
        tint: Some(tint),
        faulted: false,
        preparing: false,
        faults: Vec::new(),
        body_height: if spectrum {
            theme::card::SPECTRUM_BODY_H
        } else {
            theme::card::BODY_H
        },
        gain_reduction: false,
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
        spectrum,
        recording: None,
        media: None,
    };
    drag_preview_canvas(node)
}
pub(in crate::ui) fn plugin_drag_preview(
    name: String,
    format_label: String,
    channels: usize,
    sidechain_inputs: usize,
) -> impl IntoElement {
    let node = CanvasNode {
        node_id: None,
        is_bus: false,
        id: "plugin-drag-preview".into(),
        name,
        detail: format_label,
        icon: Some("plug"),
        x: PREVIEW_PORT_PAD,
        y: PREVIEW_PORT_PAD,
        // One main input plus every sidechain the descriptor declares: the
        // ghost shows the port count the drop's port sync will create
        // (design 27), even though a ghost carries no port ids yet.
        input_count: 1 + sidechain_inputs,
        input_ports: Vec::new(),
        output_ports: Vec::new(),
        output_count: 1,
        tint: Some(super::node_catalog::NodeTemplate::Plugin.tint()),
        faulted: false,
        preparing: false,
        faults: Vec::new(),
        body_height: theme::card::BODY_H,
        gain_reduction: false,
        channels: channels.clamp(1, 256),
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
    };
    drag_preview_canvas(node)
}

fn drag_preview_canvas(node: CanvasNode) -> impl IntoElement {
    let size = (
        node.width() + PREVIEW_PORT_PAD * 2.,
        node.height() + PREVIEW_PORT_PAD * 2.,
    );
    let world = Arc::new(CanvasWorld::new(vec![node], Vec::new()));
    // The preview paints per frame while a template drag moves; its ghost
    // card's labels shape once and replay from their own small cache.
    let shapes: CanvasShapesHandle = Default::default();
    canvas(
        move |bounds, _, _| {
            CanvasFrame::new(
                world,
                Camera {
                    adjusted: true,
                    ..Default::default()
                },
                bounds,
            )
        },
        {
            let shapes = shapes.clone();
            move |_, frame, window, cx| {
                let mut shapes = shapes.borrow_mut();
                paint_node(
                    &frame,
                    &frame.world.nodes[0],
                    &frame.nodes[0],
                    false,
                    NodeLive::default(),
                    Paint {
                        shapes: &mut shapes,
                        window,
                    },
                    cx,
                );
            }
        },
    )
    .w(px(size.0))
    .h(px(size.1))
}

fn overview(prepared: PreparedFrame, overlays: &OverlayRects) -> impl IntoElement {
    div()
        .absolute()
        .bottom(px(theme::HUD_INSET))
        .right(px(theme::HUD_INSET))
        .w(px(164.))
        .p(px(theme::SPACE_2))
        .rounded(px(theme::RADIUS_SM))
        .bg(theme::SURFACE)
        .border_1()
        .border_color(theme::BORDER)
        .overflow_hidden()
        .child(overlays.probe("overview"))
        .child(
            div()
                .text_size(px(theme::TEXT_XS))
                .text_color(theme::TEXT_MUTED)
                .child(t!("Overview")),
        )
        .child(
            canvas(
                move |bounds, _, _| bounds,
                move |bounds, _, window, _| {
                    let Some(frame) = prepared.read() else {
                        return;
                    };
                    let overview = frame.overview(size(
                        f32::from(bounds.size.width),
                        f32::from(bounds.size.height),
                    ));
                    let project = |rect: Bounds<f32>| Bounds {
                        origin: bounds.origin + point(px(rect.origin.x), px(rect.origin.y)),
                        size: size(px(rect.size.width), px(rect.size.height)),
                    };
                    window.with_content_mask(Some(ContentMask { bounds }), |window| {
                        for node in &frame.world.nodes {
                            let layout = super::graph_canvas::NodeLayout::new(node);
                            window.paint_quad(fill(
                                project(overview.camera.project_rect(layout.card)),
                                theme::soft(node.tint()),
                            ));
                        }
                        window.paint_quad(PaintQuad {
                            bounds: project(overview.viewport),
                            corner_radii: 0f32.into(),
                            background: theme::controls::TRANSPARENT.into(),
                            border_widths: 1f32.into(),
                            border_color: theme::TEXT_MUTED,
                            border_style: BorderStyle::default(),
                        });
                    });
                },
            )
            .w_full()
            .h(px(64.)),
        )
}

pub fn graph_canvas_view(
    world: Arc<CanvasWorld>,
    camera: Camera,
    state: CanvasPaintState,
    callbacks: CanvasCallbacks,
    prepared: PreparedFrame,
    overlays: &OverlayRects,
    shapes: CanvasShapesHandle,
) -> impl IntoElement {
    let CanvasCallbacks {
        on_drop_node,
        on_drop_plugin,
        on_background_down,
        on_canvas_mouse_move,
        on_zoom,
        on_pan,
        on_application_scroll,
        on_select_node,
        on_select_wire,
        on_camera_fit,
        node_levels,
        node_spectrum,
        focus,
        connection,
        on_port_down,
        on_port_up,
        on_knob_down,
        on_matrix_cell,
        on_knob_wheel,
        on_expand,
        on_chip,
        on_app_row,
        on_app_release,
        on_record,
        on_media_control,
        on_media_handle,
        on_media_release,
        on_media_seek_press,
        on_media_seek_release,
        on_badge,
        on_connection_move,
        on_delete,
        on_cancel,
        on_media_scroll,
    } = callbacks;
    // The painter and the release path only need the head and the port it
    // pulls from; the picked-up input already shaped the world. The ghost
    // line itself paints through the hot layer, which reads the drag's live
    // cursor — the cached paint closure is only rebuilt on key changes.
    let connection = connection.map(|(port, cursor, _)| (port, cursor));
    // The left handler moves `focus`; keep one clone for the right handler,
    // which must also focus the canvas so right-button drags keep keys alive.
    let right_focus = focus.clone();
    let application_scroll = state.application_scroll.clone();
    let media_scroll = state.media_scroll.clone();
    let input_move: Rc<WindowAppCallback<(Point<Pixels>, Option<MouseButton>)>> =
        Rc::from(on_canvas_mouse_move);
    div()
        .id("graph-canvas")
        .relative()
        .size_full()
        .bg(theme::WINDOW_BG)
        .overflow_hidden()
        .child(
            canvas(
                {
                    let prepared = prepared.clone();
                    move |bounds, window, cx| {
                        let mut frame = CanvasFrame::new(world.clone(), camera, bounds);
                        frame.application_scroll.clone_from(&application_scroll);
                        frame.media_scroll.clone_from(&media_scroll);
                        let frame = Rc::new(frame);
                        prepared.publish(Rc::clone(&frame));
                        on_camera_fit(&frame.camera, bounds.size, window, cx);
                        frame
                    }
                },
                move |_, frame, window, cx| {
                    let mut shapes = shapes.borrow_mut();
                    paint_canvas_layer(
                        &frame,
                        &state,
                        LiveReaders {
                            levels: node_levels.as_ref(),
                            spectrum: node_spectrum.as_ref(),
                        },
                        Paint {
                            shapes: &mut shapes,
                            window,
                        },
                        cx,
                    );
                },
            )
            .size_full(),
        )
        .child(
            div()
                .id("graph-canvas-input")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .track_focus(&focus)
                // Pointer reports stop at the canvas edge: a pointer leaving
                // for a panel or the chrome would strand the media tooltip
                // and the hover dress on the control it left, so the
                // hover-out settles both.
                .on_hover(|hovered, window, cx| {
                    if !hovered {
                        super::media_tooltip::leave(window, cx);
                    }
                })
                .on_key_down(move |event, window, cx| {
                    match event.keystroke.key.as_str() {
                        "backspace" | "delete" => on_delete((), window, cx),
                        "escape" => on_cancel((), window, cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                })
                .on_drop({
                    let prepared = prepared.clone();
                    move |template: &super::node_catalog::NodeTemplate, window, cx| {
                        if let Some(frame) = prepared.read() {
                            let position = window.mouse_position();
                            let local = frame
                                .local_position((f32::from(position.x), f32::from(position.y)));
                            on_drop_node(
                                (*template, frame.camera.canvas_to_world(local)),
                                window,
                                cx,
                            );
                        }
                    }
                })
                .on_drop({
                    let prepared = prepared.clone();
                    move |plugin: &super::library::PluginDragItem, window, cx| {
                        if let Some(frame) = prepared.read() {
                            let position = window.mouse_position();
                            let pointer = (f32::from(position.x), f32::from(position.y));
                            let local = frame.local_position(pointer);
                            let target = match frame.hit_test(pointer) {
                                Some(
                                    HitTarget::Node(id)
                                    | HitTarget::Chip { node: id }
                                    | HitTarget::Badge { node: id }
                                    | HitTarget::Meter { node: id }
                                    | HitTarget::Expand { node: id },
                                ) => Some(id.to_owned()),
                                _ => None,
                            };
                            on_drop_plugin(
                                (plugin.clone(), frame.camera.canvas_to_world(local), target),
                                window,
                                cx,
                            );
                        }
                    }
                })
                // External file drags arrive translated into an internal
                // `ExternalPaths` drag, so the same listener kinds the node
                // templates use answer them. The adapters resolve the shell
                // off the window root; the drop never spawns a node, it
                // only imports into the media card under the pointer.
                .on_drag_move::<ExternalPaths>(move |event, window, cx| {
                    super::media_drop::drag_move(event.event.position, window, cx);
                })
                .on_drop::<ExternalPaths>(move |paths: &ExternalPaths, window, cx| {
                    super::media_drop::dropped(paths.paths(), window, cx);
                })
                // The OS drag left the window without dropping: kill the
                // hover highlight so it cannot outlive the drag.
                .on_file_drop_exit(move |_, window, cx| {
                    super::media_drop::drag_exit(window, cx);
                })
                .on_mouse_down(MouseButton::Left, {
                    let prepared = prepared.clone();
                    let on_background_down = on_background_down.clone();
                    let on_knob_down = on_knob_down.clone();
                    let on_matrix_cell = on_matrix_cell.clone();
                    let on_expand = on_expand.clone();
                    let on_chip = on_chip.clone();
                    let on_record = on_record.clone();
                    let on_badge = on_badge.clone();
                    move |event, window, cx| {
                        window.focus(&focus, cx);
                        // A press dismisses the canvas tooltip at once, the
                        // way the element-side triggers do.
                        super::media_tooltip::press(window, cx);
                        let Some(frame) = prepared.read() else {
                            return;
                        };
                        match frame
                            .hit_test((f32::from(event.position.x), f32::from(event.position.y)))
                        {
                            Some(HitTarget::Port(port)) => on_port_down(
                                (
                                    port,
                                    frame.camera.canvas_to_world(frame.local_position((
                                        f32::from(event.position.x),
                                        f32::from(event.position.y),
                                    ))),
                                ),
                                window,
                                cx,
                            ),
                            Some(HitTarget::Knob { node, control }) => {
                                let fader = control
                                    .fader()
                                    .then(|| {
                                        frame
                                            .world
                                            .nodes
                                            .iter()
                                            .zip(&frame.nodes)
                                            .find(|(card, _)| card.id == node)
                                            .and_then(|(_, layout)| {
                                                layout.knobs.first().map(|knob| {
                                                    layout.fader_axis(&frame, knob.dial)
                                                })
                                            })
                                    })
                                    .flatten();
                                let axis = fader.map_or(f32::from(event.position.y), |axis| {
                                    axis.coordinate(event.position)
                                });
                                on_knob_down(
                                    KnobPress {
                                        node: node.to_string(),
                                        control,
                                        axis,
                                        fader,
                                    },
                                    window,
                                    cx,
                                );
                            }
                            Some(HitTarget::MatrixCell {
                                node,
                                output,
                                input,
                            }) => on_matrix_cell((node.to_string(), output, input), window, cx),
                            Some(HitTarget::Expand { node }) => {
                                on_expand(node.to_string(), window, cx)
                            }
                            Some(HitTarget::Chip { node }) => {
                                let anchor = frame
                                    .world
                                    .nodes
                                    .iter()
                                    .position(|candidate| candidate.id == node)
                                    .and_then(|index| frame.nodes[index].chip.as_ref())
                                    .map(|chip| frame.window_rect(chip.bounds));
                                if let Some(anchor) = anchor {
                                    on_chip((node.to_string(), anchor), window, cx)
                                }
                            }
                            Some(HitTarget::Application {
                                node,
                                index,
                                row,
                                control,
                            }) => {
                                if let Some((card, layout)) = frame
                                    .world
                                    .nodes
                                    .iter()
                                    .zip(&frame.nodes)
                                    .find(|(card, _)| card.id == node)
                                    && let Some(device) = card.vad_playback
                                    && let Some(generation) = card.application_generation
                                {
                                    let local = frame.local_position((
                                        f32::from(event.position.x),
                                        f32::from(event.position.y),
                                    ));
                                    on_app_row(
                                        RowPress {
                                            device,
                                            generation,
                                            row: index,
                                            control,
                                            axis: virtual_apps::row_axis(&frame, row, layout.scale),
                                            grab: point(
                                                local.0 - row.bounds.origin.x,
                                                local.1 - row.bounds.origin.y,
                                            ),
                                        },
                                        window,
                                        cx,
                                    );
                                }
                            }
                            Some(HitTarget::CardAction { node, action }) => {
                                on_record((node.to_string(), action), window, cx)
                            }
                            Some(HitTarget::Media { node, control }) => {
                                // The row handle starts the reorder drag and
                                // the waveform strip the seek scrub; every
                                // other control rides the card's click
                                // dispatch. The handle's row number comes
                                // off the control itself.
                                if let MediaControl::Handle { .. } = control
                                    && let Some(node_id) = frame
                                        .world
                                        .nodes
                                        .iter()
                                        .find(|card| card.id == node)
                                        .and_then(|card| card.node_id)
                                    && let Some(index) = control.row()
                                {
                                    on_media_handle(
                                        super::media_card::HandlePress {
                                            node: node_id,
                                            index,
                                        },
                                        window,
                                        cx,
                                    );
                                } else if control == MediaControl::Seek
                                    && let Some(node_id) = frame
                                        .world
                                        .nodes
                                        .iter()
                                        .find(|card| card.id == node)
                                        .and_then(|card| card.node_id)
                                {
                                    on_media_seek_press(
                                        super::media_seek::SeekPress { node: node_id },
                                        window,
                                        cx,
                                    );
                                } else {
                                    on_media_control((node.to_string(), control), window, cx);
                                }
                            }
                            Some(HitTarget::Badge { node }) => {
                                let anchor = frame
                                    .world
                                    .nodes
                                    .iter()
                                    .position(|candidate| candidate.id == node)
                                    .map(|index| frame.window_rect(frame.nodes[index].badge));
                                if let Some(anchor) = anchor {
                                    on_badge((node.to_string(), anchor), window, cx)
                                }
                            }
                            // The meters route their own press through the
                            // background path, which resets the clip latch
                            // before anything else looks at the gesture.
                            Some(HitTarget::Meter { .. }) => {
                                on_background_down((event.clone(), frame.bounds), window, cx)
                            }
                            Some(HitTarget::Node(id)) => on_select_node(id, window, cx),
                            Some(HitTarget::Wire(id)) => on_select_wire(id, window, cx),
                            None => on_background_down((event.clone(), frame.bounds), window, cx),
                        }
                    }
                })
                .on_mouse_down(MouseButton::Right, {
                    let prepared = prepared.clone();
                    let on_background_down = on_background_down.clone();
                    move |event, window, cx| {
                        window.focus(&right_focus, cx);
                        if let Some(frame) = prepared.read() {
                            on_background_down((event.clone(), frame.bounds), window, cx);
                        }
                    }
                })
                .on_mouse_down(MouseButton::Middle, {
                    let prepared = prepared.clone();
                    move |event, window, cx| {
                        if let Some(frame) = prepared.read() {
                            on_background_down((event.clone(), frame.bounds), window, cx);
                        }
                    }
                })
                .on_mouse_move({
                    let input_move = input_move.clone();
                    let prepared = prepared.clone();
                    move |event, window, cx| {
                        if let Some(frame) = prepared.read() {
                            on_connection_move(
                                frame.camera.canvas_to_world(frame.local_position((
                                    f32::from(event.position.x),
                                    f32::from(event.position.y),
                                ))),
                                window,
                                cx,
                            );
                        }
                        input_move((event.position, event.pressed_button), window, cx)
                    }
                })
                .on_mouse_up(MouseButton::Left, {
                    let input_move = input_move.clone();
                    let prepared = prepared.clone();
                    let on_port_up = on_port_up.clone();
                    let on_app_release = on_app_release.clone();
                    let on_media_release = on_media_release.clone();
                    let on_media_seek_release = on_media_seek_release.clone();
                    let drag_port = connection.map(|(port, _)| port);
                    move |event, window, cx| {
                        let candidate = prepared.read().and_then(|frame| {
                            drag_port.and_then(|drag| {
                                frame.connection_candidate(
                                    (f32::from(event.position.x), f32::from(event.position.y)),
                                    drag,
                                )
                            })
                        });
                        on_app_release(Some(event.position), window, cx);
                        on_media_release(Some(event.position), window, cx);
                        on_media_seek_release(Some(event.position), window, cx);
                        on_port_up(candidate, window, cx);
                        input_move((event.position, None), window, cx);
                    }
                })
                .on_mouse_up_out(MouseButton::Left, {
                    let input_move = input_move.clone();
                    let on_media_release = on_media_release.clone();
                    let on_media_seek_release = on_media_seek_release.clone();
                    move |event, window, cx| {
                        on_app_release(None, window, cx);
                        on_media_release(None, window, cx);
                        on_media_seek_release(None, window, cx);
                        on_port_up(None, window, cx);
                        input_move((event.position, None), window, cx);
                    }
                })
                .on_mouse_up(MouseButton::Right, {
                    let input_move = input_move.clone();
                    move |event, window, cx| input_move((event.position, None), window, cx)
                })
                .on_mouse_up_out(MouseButton::Right, {
                    let input_move = input_move.clone();
                    move |event, window, cx| input_move((event.position, None), window, cx)
                })
                .on_mouse_up(MouseButton::Middle, {
                    let input_move = input_move.clone();
                    move |event, window, cx| input_move((event.position, None), window, cx)
                })
                .on_mouse_up_out(MouseButton::Middle, move |event, window, cx| {
                    input_move((event.position, None), window, cx)
                })
                .on_scroll_wheel({
                    let prepared = prepared.clone();
                    let on_zoom = on_zoom.clone();
                    let on_knob_wheel = on_knob_wheel.clone();
                    move |event: &ScrollWheelEvent, window, cx| {
                        let Some(frame) = prepared.read() else {
                            return;
                        };
                        // A knob under the cursor consumes the wheel before
                        // the canvas zoom/pan policy sees it (design 18 B3);
                        // positive notches are wheel-up = increase.
                        if let Some(HitTarget::Knob { node, control }) = frame
                            .hit_test((f32::from(event.position.x), f32::from(event.position.y)))
                        {
                            let notches = match event.delta {
                                ScrollDelta::Lines(lines) => lines.y,
                                ScrollDelta::Pixels(delta) => f32::from(delta.y) / 60.,
                            };
                            on_knob_wheel((node.to_string(), control, notches), window, cx);
                            cx.stop_propagation();
                            return;
                        }
                        #[cfg(windows)]
                        let control =
                            event.modifiers.control || crate::ui::touchpad::wheel_control();
                        #[cfg(not(windows))]
                        let control = event.modifiers.control;
                        let (delta_x, delta_y, continuous) = match event.delta {
                            ScrollDelta::Pixels(delta) => {
                                (f32::from(delta.x), f32::from(delta.y), true)
                            }
                            ScrollDelta::Lines(lines) => (lines.x * 60., lines.y * 60., false),
                        };
                        // A media card's list window consumes its wheel the
                        // same way the application list does: scrolling rows
                        // never pans or zooms the canvas.
                        if !control
                            && !event.modifiers.shift
                            && delta_y.abs() >= delta_x.abs()
                            && delta_y != 0.
                            && let Some((node, limit, scale)) =
                                frame.scrollable_media_list(event.position)
                            && on_media_scroll(
                                (node, event.position, delta_y / scale, limit),
                                window,
                                cx,
                            )
                        {
                            cx.stop_propagation();
                            return;
                        }
                        if !control
                            && !event.modifiers.shift
                            && delta_y.abs() >= delta_x.abs()
                            && delta_y != 0.
                            && let Some((node, limit, scale)) =
                                frame.scrollable_application_list(event.position)
                            && on_application_scroll(
                                (node, event.position, delta_y / scale, limit),
                                cx,
                            )
                        {
                            cx.stop_propagation();
                            return;
                        }
                        let anchor = frame.local_position((
                            f32::from(event.position.x),
                            f32::from(event.position.y),
                        ));
                        match crate::ui::scroll_policy::scroll_action(
                            delta_x, delta_y, continuous, control,
                        ) {
                            crate::ui::scroll_policy::ScrollAction::Pan(delta_x, delta_y) => {
                                on_pan((delta_x, delta_y), window, cx)
                            }
                            crate::ui::scroll_policy::ScrollAction::Zoom(factor) => on_zoom(
                                (factor, point(px(anchor.0), px(anchor.1)), ZoomInput::Wheel),
                                window,
                                cx,
                            ),
                        }
                    }
                })
                .capture_pinch({
                    let on_zoom = on_zoom.clone();
                    move |event, window, cx| {
                        // A pinch can end outside the hovered canvas hitbox.
                        if matches!(event.phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                            on_zoom(
                                (1., point(px(0.), px(0.)), ZoomInput::Pinch(event.phase)),
                                window,
                                cx,
                            );
                        }
                    }
                })
                .on_pinch({
                    let prepared = prepared.clone();
                    move |event: &PinchEvent, window, cx| {
                        if matches!(event.phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                            return;
                        }
                        if let Some(frame) = prepared.read() {
                            let factor = crate::ui::scroll_policy::pinch_zoom_factor(event.delta);
                            let anchor = frame.local_position((
                                f32::from(event.position.x),
                                f32::from(event.position.y),
                            ));
                            on_zoom(
                                (
                                    factor,
                                    point(px(anchor.0), px(anchor.1)),
                                    ZoomInput::Pinch(event.phase),
                                ),
                                window,
                                cx,
                            );
                        }
                    }
                })
                .gpui_test_observe(),
        )
        .child(overview(prepared, overlays))
}
