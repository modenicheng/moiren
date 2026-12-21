//! Graph-side projection and gestures for applications playing to a virtual input.

use super::graph_canvas::{ApplicationRowLayout, CanvasFrame, FaderAxis};
use super::graph_canvas_view::{WindowAppCallback, fader_clip_bounds};
use super::*;
use crate::service::{AppSnapshot, ExportResourceState};
use gpui_kit::InteractiveElement;
use gpui_kit::base::ScrollbarAxis;
use gpui_kit::{Bounds, IntoElement, ParentElement, Pixels, Point, Size, point, px, size};
use moiren_engine::node::VirtualEndpointId;
use moiren_windows_sessions::session_mixer::{
    ApplicationMeter, ApplicationSession, EndpointSessions,
};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Instant;

/// Logical row offsets shared with each Graph-only scrollbar handle.
#[derive(Clone, Default)]
pub(crate) struct ApplicationScroll(Rc<RefCell<BTreeMap<moiren_core::graph::NodeId, f32>>>);

impl ApplicationScroll {
    pub(crate) fn snapshot(&self) -> BTreeMap<moiren_core::graph::NodeId, f32> {
        self.0.borrow().clone()
    }

    fn get(&self, node: moiren_core::graph::NodeId) -> f32 {
        self.0.borrow().get(&node).copied().unwrap_or(0.)
    }

    fn set(&self, node: moiren_core::graph::NodeId, offset: f32) {
        let mut offsets = self.0.borrow_mut();
        if offset <= 0. {
            offsets.remove(&node);
        } else {
            offsets.insert(node, offset);
        }
    }

    pub(crate) fn clear(&self) {
        self.0.borrow_mut().clear();
    }
}

pub(in crate::ui) fn endpoint(
    snapshot: &AppSnapshot,
    device: VirtualEndpointId,
) -> Option<(&str, [u64; 3])> {
    let status = snapshot.exports.iter().find(|status| {
        status.intent.endpoint_id == device
            && status.resource == ExportResourceState::Present
            && status.intent.enabled
    })?;
    let name = status.windows_name.as_ref()?;
    Some((name.mmdevice_id.as_deref()?, name.native_identity))
}

pub(in crate::ui) fn sessions(
    snapshot: &AppSnapshot,
    device: VirtualEndpointId,
) -> Option<(&str, &EndpointSessions)> {
    #[cfg(windows)]
    {
        let (endpoint, identity) = endpoint(snapshot, device)?;
        let sessions = snapshot.vad_sessions.as_ref()?.get(endpoint)?;
        (sessions.native_identity == identity).then_some((endpoint, sessions))
    }
    #[cfg(not(windows))]
    {
        let _ = (snapshot, device);
        None
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct ApplicationLayoutKey {
    device: VirtualEndpointId,
    generation: u64,
    rows: Vec<usize>,
}

pub(super) fn row_layouts(snapshot: &AppSnapshot) -> Vec<ApplicationLayoutKey> {
    snapshot
        .graph
        .exports
        .iter()
        .filter_map(|export| {
            if export.binding.is_none()
                || !export.enabled
                || export.direction != crate::service::ExportDirection::Playback
            {
                return None;
            }
            let (_, sessions) = sessions(snapshot, export.endpoint_id)?;
            Some(ApplicationLayoutKey {
                device: export.endpoint_id,
                generation: sessions.generation,
                rows: visible_rows(snapshot, export.endpoint_id, sessions),
            })
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowControl {
    Handle,
    /// The application icon: a press toggles the row's Windows session mute.
    Icon,
    Gain,
    Clip,
    Label,
}

pub(in crate::ui::pages::graph) fn row_axis(
    frame: &CanvasFrame,
    layout: ApplicationRowLayout,
    scale: f32,
) -> FaderAxis {
    let dial = frame.window_rect(layout.fader);
    FaderAxis::new(f32::from(dial.left()), f32::from(dial.size.width), scale)
}

/// The icon's press target: the icon column for the row's full height.
/// A taller column than the glyph keeps the toggle easy to hit without
/// taking width from the row's text.
fn icon_hit(layout: ApplicationRowLayout) -> Bounds<f32> {
    Bounds::new(
        point(layout.icon.origin.x, layout.bounds.origin.y),
        size(layout.icon.size.width, layout.bounds.size.height),
    )
}

pub(super) fn hit_row(
    frame: &CanvasFrame,
    layout: ApplicationRowLayout,
    scale: f32,
    local: Point<f32>,
) -> RowControl {
    if layout.handle.contains(&local) {
        RowControl::Handle
    } else if icon_hit(layout).contains(&local) {
        RowControl::Icon
    } else if layout.fader.contains(&local) {
        RowControl::Gain
    } else if fader_clip_bounds(
        frame.window_rect(layout.fader),
        row_axis(frame, layout, scale),
        scale,
    )
    .contains(&(frame.bounds.origin + point(px(local.x), px(local.y))))
    {
        RowControl::Clip
    } else {
        RowControl::Label
    }
}

#[derive(Clone)]
struct SourceRow {
    device: VirtualEndpointId,
    endpoint: String,
    generation: u64,
    instances: Vec<String>,
    key: String,
    /// The session row's index — how the card's `application_rows` names it.
    row: usize,
    /// The row meter's display-key, copied out while the snapshot borrow
    /// is alive: the clip click clears this row's shell-side display latch
    /// after the dispatch has consumed the rest of the row.
    meter_id: Option<usize>,
}

impl SourceRow {
    fn set_gain(&self, gain: f32, shell: &StudioShell, cx: &mut Context<StudioShell>) {
        write_gain(
            shell,
            cx,
            self.device,
            &self.endpoint,
            self.generation,
            &self.instances,
            gain,
        );
    }

    /// Toggles the row's Windows session mute. The row's greyed icon follows
    /// the readback, not this request.
    fn set_mute(&self, muted: bool, shell: &StudioShell, cx: &mut Context<StudioShell>) {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::WriteVadApplication(
                crate::service::VadApplicationWrite {
                    device: self.device,
                    endpoint: self.endpoint.clone(),
                    generation: self.generation,
                    instances: self.instances.clone(),
                    value: crate::service::VadApplicationValue::Mute(muted),
                },
            ));
        });
    }
}

/// The one session-volume write path: a row fader drag, its double-click
/// reset and its wheel notch all dispatch the same request.
pub(super) fn write_gain(
    shell: &StudioShell,
    cx: &mut Context<StudioShell>,
    device: VirtualEndpointId,
    endpoint: &str,
    generation: u64,
    instances: &[String],
    gain: f32,
) {
    shell.state.update(cx, |state, _| {
        state.dispatch(AppRequest::WriteVadApplication(
            crate::service::VadApplicationWrite {
                device,
                endpoint: endpoint.to_owned(),
                generation,
                instances: instances.to_vec(),
                value: crate::service::VadApplicationValue::Volume(gain),
            },
        ));
    });
}

/// One wheel gesture on a row fader: whole-percent notches at the
/// inspector's resolution, with a fine wheel's fractional notch kept as a
/// fraction (Windows stores the scalar, not the rounded readout).
pub(super) fn wheel_volume(volume: f32, notches: f32) -> f32 {
    (volume + notches * super::vad_sessions::VOLUME_STEP).clamp(0., 1.)
}

const DRAG_THRESHOLD: f32 = 4.;

pub(in crate::ui) struct Gesture {
    source: SourceRow,
    action: GestureAction,
}

enum GestureAction {
    Gain {
        axis: FaderAxis,
        offset: f32,
        last: Option<f32>,
    },
    Move {
        anchor: Point<Pixels>,
        moved: bool,
        grab: Point<f32>,
    },
}

impl Gesture {
    pub(super) fn is_for(&self, device: VirtualEndpointId, generation: u64, key: &str) -> bool {
        self.source.device == device
            && self.source.generation == generation
            && self.source.key == key
    }

    /// The move drag once it has lifted its row; `None` before the threshold
    /// and for every gain drag.
    pub(in crate::ui::pages::graph) fn lifted(&self) -> Option<LiftedApplication<'_>> {
        match &self.action {
            GestureAction::Move {
                moved: true, grab, ..
            } => Some(LiftedApplication {
                source: &self.source,
                grab: *grab,
            }),
            _ => None,
        }
    }
}

/// A move drag that has lifted its row past the drag threshold: the list
/// paints the row's empty slot and the hot layer paints the row itself
/// under the pointer until release. `Copy` because the list's row loop
/// asks it for every row it paints.
#[derive(Clone, Copy)]
pub(in crate::ui::pages::graph) struct LiftedApplication<'a> {
    source: &'a SourceRow,
    grab: Point<f32>,
}

impl LiftedApplication<'_> {
    pub(in crate::ui::pages::graph) fn device(&self) -> VirtualEndpointId {
        self.source.device
    }

    pub(in crate::ui::pages::graph) fn generation(&self) -> u64 {
        self.source.generation
    }

    /// The session row's index in the endpoint's rows.
    pub(in crate::ui::pages::graph) fn row(&self) -> usize {
        self.source.row
    }

    /// Whether this is `device`'s row `key` at `generation`.
    pub(in crate::ui::pages::graph) fn is_for(
        &self,
        device: VirtualEndpointId,
        generation: u64,
        key: &str,
    ) -> bool {
        self.source.device == device
            && self.source.generation == generation
            && self.source.key == key
    }

    /// Where the pointer sits inside the lifted row, in canvas pixels.
    pub(in crate::ui::pages::graph) fn grab(&self) -> Point<f32> {
        self.grab
    }
}

pub(super) struct RowPress {
    pub device: VirtualEndpointId,
    pub generation: u64,
    pub row: usize,
    pub control: RowControl,
    pub axis: FaderAxis,
    /// Where the press sits inside the row, in canvas pixels from its
    /// top-left: the lifted row keeps this point under the pointer.
    pub grab: Point<f32>,
}

pub(super) fn press(this: &Entity<StudioShell>) -> Rc<WindowAppCallback<RowPress>> {
    let this = this.clone();
    Rc::new(move |press, window, cx| {
        this.update(cx, |shell, cx| {
            if shell.begin_pointer_session(window) {
                return;
            }
            let snapshot = &shell.state.read(cx).snapshot;
            let Some((endpoint, sessions)) = sessions(snapshot, press.device) else {
                return;
            };
            if sessions.generation != press.generation {
                return;
            }
            let Some(row) = sessions.rows.get(press.row) else {
                return;
            };
            // One movable verdict, decided before the source row consumes
            // `row`: the press and the grip's paint must not drift apart.
            let can_move = movable(snapshot, press.device, sessions, row);
            let source = SourceRow {
                device: press.device,
                endpoint: endpoint.to_owned(),
                generation: sessions.generation,
                instances: row.instances.clone(),
                key: row.key.clone(),
                row: press.row,
                meter_id: row.meter.as_ref().map(ApplicationMeter::id),
            };
            let writable = sessions.error.is_none() && (row.volume.is_some() || row.mixed);
            let volume = row.volume;
            let muted = row.muted;
            let action = match press.control {
                RowControl::Handle if can_move => GestureAction::Move {
                    anchor: window.mouse_position(),
                    moved: false,
                    grab: press.grab,
                },
                RowControl::Icon => {
                    // The target comes from the readback, so two presses before
                    // Windows answers send the same write twice instead of
                    // toggling back and forth under the user's finger.
                    source.set_mute(!muted, shell, cx);
                    return;
                }
                RowControl::Gain if writable => {
                    if shell.element_double_clicked(StudioShell::element_key(
                        "application-gain",
                        (&source.device, &source.key),
                    )) {
                        source.set_gain(1., shell, cx);
                        return;
                    }
                    let at = press.axis.coordinate(window.mouse_position());
                    let offset = volume.and_then(|volume| press.axis.grab_offset(at, volume));
                    let last = offset
                        .is_none()
                        .then(|| press.axis.fraction(at) as f32)
                        .or(volume);
                    if offset.is_none()
                        && let Some(gain) = last
                    {
                        source.set_gain(gain, shell, cx);
                    }
                    GestureAction::Gain {
                        axis: press.axis,
                        offset: offset.unwrap_or_default(),
                        last,
                    }
                }
                RowControl::Clip => {
                    // The dispatch moves the row identity out of `source`,
                    // so the display key is copied before it; the latch
                    // clear runs on the shell, outside the state update,
                    // and its hold keeps an ongoing overload from
                    // relighting the lamp under the click.
                    let meter_id = source.meter_id;
                    shell.state.update(cx, |state, _| {
                        state.dispatch(AppRequest::ResetVadApplicationClip {
                            device: source.device,
                            endpoint: source.endpoint,
                            generation: source.generation,
                            instances: source.instances,
                        })
                    });
                    if let Some(id) = meter_id
                        && let Some(entry) = shell.metering.application_displays.get_mut(&id)
                    {
                        entry.clips.reset(Instant::now());
                    }
                    return;
                }
                _ => return,
            };
            shell.graph_gestures.application = Some(Gesture { source, action });
            shell.sync_drag_demand();
            cx.notify();
        })
    })
}

pub(super) fn pointer_move(
    shell: &mut StudioShell,
    position: Point<Pixels>,
    cx: &mut Context<StudioShell>,
) -> bool {
    let Some(mut gesture) = shell.graph_gestures.application.take() else {
        return false;
    };
    match &mut gesture.action {
        GestureAction::Gain { axis, offset, last } => {
            let gain = axis.fraction(axis.coordinate(position) - *offset) as f32;
            if *last != Some(gain) {
                gesture.source.set_gain(gain, shell, cx);
                *last = Some(gain);
            }
        }
        GestureAction::Move { anchor, moved, .. } => {
            let delta = position - *anchor;
            *moved |= f32::from(delta.x).hypot(f32::from(delta.y)) >= DRAG_THRESHOLD;
        }
    }
    shell.graph_gestures.application = Some(gesture);
    cx.notify();
    true
}

pub(in crate::ui::pages::graph) fn target<'a>(
    snapshot: &'a AppSnapshot,
    frame: &CanvasFrame,
    position: Point<Pixels>,
    source: VirtualEndpointId,
) -> Option<(VirtualEndpointId, &'a str, [u64; 3])> {
    let (x, y) = frame.local_position((f32::from(position.x), f32::from(position.y)));
    let cursor = point(x, y);
    if !frame.viewport().contains(&cursor) {
        return None;
    }
    let (node, _) = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .rev()
        .find(|(_, layout)| layout.card.contains(&cursor))?;
    let device = node.vad_playback.filter(|device| *device != source)?;
    if snapshot.vad_session_device(node.node_id?) != Some(device) {
        return None;
    }
    let (endpoint, identity) = endpoint(snapshot, device)?;
    Some((device, endpoint, identity))
}

pub(super) fn release(this: &Entity<StudioShell>) -> Rc<WindowAppCallback<Option<Point<Pixels>>>> {
    let this = this.clone();
    Rc::new(move |position, _, cx| {
        this.update(cx, |shell, cx| {
            let Some(gesture) = shell.graph_gestures.application.take() else {
                return;
            };
            shell.sync_drag_demand();
            cx.notify();
            let Some(position) = position else {
                return;
            };
            let (anchor, moved) = match gesture.action {
                GestureAction::Gain { axis, offset, last } => {
                    let gain = axis.fraction(axis.coordinate(position) - offset) as f32;
                    if last != Some(gain) {
                        gesture.source.set_gain(gain, shell, cx);
                    }
                    return;
                }
                GestureAction::Move { anchor, moved, .. } => (anchor, moved),
            };
            let delta = position - anchor;
            if !moved && f32::from(delta.x).hypot(f32::from(delta.y)) < DRAG_THRESHOLD {
                return;
            }
            let Some(frame) = shell.graph_view.canvas_frame.read() else {
                return;
            };
            let Some((target, endpoint, identity)) = target(
                &shell.state.read(cx).snapshot,
                &frame,
                position,
                gesture.source.device,
            ) else {
                return;
            };
            let source = gesture.source;
            let request = AppRequest::MoveVadApplication(crate::service::VadApplicationMove {
                source: source.device,
                target,
                endpoint: source.endpoint,
                generation: source.generation,
                instances: source.instances,
                row_key: source.key,
                target_endpoint: endpoint.to_owned(),
                target_identity: identity,
            });
            shell.state.update(cx, |state, _| state.dispatch(request));
        })
    })
}

pub(in crate::ui::pages::graph) fn move_statuses(
    snapshot: &AppSnapshot,
    device: VirtualEndpointId,
) -> impl Iterator<Item = (&str, crate::service::VadApplicationMoveStatus)> {
    snapshot
        .vad_application_moves
        .range((device, String::new())..)
        .take_while(move |((source, _), _)| *source == device)
        .map(|((_, row), result)| (row.as_str(), result.status))
}

pub(in crate::ui::pages::graph) fn move_status(
    snapshot: &AppSnapshot,
    device: VirtualEndpointId,
    key: &str,
) -> Option<crate::service::VadApplicationMoveStatus> {
    move_statuses(snapshot, device).find_map(|(row, status)| (row == key).then_some(status))
}

/// Whether the row can be dragged to another virtual input right now — the
/// one rule the grip's paint, the hover cursor and the press share.
pub(in crate::ui::pages::graph) fn movable(
    snapshot: &AppSnapshot,
    device: VirtualEndpointId,
    sessions: &EndpointSessions,
    row: &ApplicationSession,
) -> bool {
    sessions.error.is_none()
        && row.can_move
        && !matches!(
            move_status(snapshot, device, &row.key),
            Some(
                crate::service::VadApplicationMoveStatus::Pending
                    | crate::service::VadApplicationMoveStatus::WaitingForStream
            )
        )
}

/// The application row under the pointer and the row region it rests on,
/// kept on the shell so hover-driven paint and cursors repaint on change.
/// Visible crate-wide because `GraphViewState` carries it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ui) struct HoveredApplication {
    pub node: moiren_core::graph::NodeId,
    pub row: usize,
    pub control: RowControl,
}

/// What a release would do right now — the move drag's hint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ui::pages::graph) enum DropHint<'a> {
    /// The application moves to the named input.
    MoveTo(&'a str),
    /// The pointer is back over the row's own card: nothing changes.
    PutBack,
    /// No other input is under the pointer yet.
    MoveElsewhere,
}

pub(in crate::ui::pages::graph) fn drop_hint(
    destination: Option<&str>,
    over_source: bool,
) -> DropHint<'_> {
    match destination {
        Some(name) => DropHint::MoveTo(name),
        None if over_source => DropHint::PutBack,
        None => DropHint::MoveElsewhere,
    }
}

pub(super) fn visible_rows(
    snapshot: &AppSnapshot,
    device: VirtualEndpointId,
    sessions: &EndpointSessions,
) -> Vec<usize> {
    sessions
        .rows
        .iter()
        .enumerate()
        .filter_map(|(index, row)| {
            (row.active
                || move_status(snapshot, device, &row.key)
                    != Some(crate::service::VadApplicationMoveStatus::Applied))
            .then_some(index)
        })
        .collect()
}
pub(super) fn scroll(
    shell: &mut StudioShell,
    node: moiren_core::graph::NodeId,
    delta: f32,
    limit: f32,
    cx: &mut Context<StudioShell>,
) {
    let offsets = &shell.graph_view.application_scroll;
    let previous = offsets.get(node).min(limit);
    let next = (previous - delta).clamp(0., limit);
    if next != previous {
        offsets.set(node, next);
        shell.graph_view.hovered_application = None;
        cx.notify();
    }
}

/// GPUI's shared scrollbar measures in window pixels, while rows use an
/// unscaled scroll offset so zooming never changes which rows are shown.
#[derive(Clone)]
struct ApplicationScrollbar {
    node: moiren_core::graph::NodeId,
    scroll: ApplicationScroll,
    viewport: Bounds<Pixels>,
    limit: f32,
    scale: f32,
}

impl gpui_kit::base::ScrollbarHandle for ApplicationScrollbar {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.viewport
    }

    fn offset(&self) -> Point<Pixels> {
        point(
            px(0.),
            -px(self.scroll.get(self.node).min(self.limit) * self.scale),
        )
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        let offset = (-f32::from(offset.y) / self.scale).clamp(0., self.limit);
        self.scroll.set(self.node, offset);
    }

    fn content_size(&self) -> Size<Pixels> {
        self.viewport.size + size(px(0.), px(self.limit * self.scale))
    }
}

pub(super) fn scrollbars(shell: &StudioShell, this: &Entity<StudioShell>) -> impl IntoElement {
    use super::graph_canvas_view::PreparedFrame;
    use crate::ui::observe::TestObserve;
    use crate::ui::widgets::overlay_scrollbar::{styled_scrollbar, vertical_scrollbar_track};
    use gpui_kit::{AvailableSpace, MouseButton, SharedString, Styled, canvas, div};

    let frame: PreparedFrame = shell.graph_view.canvas_frame.clone();
    let offsets = shell.graph_view.application_scroll.clone();
    let overlays = shell.graph_view.overlays.clone();
    let enabled = !shell.graph_gestures.hand_tool && !shell.drag_active();
    let background_down = super::interactions::background_down(this);
    let focus = shell.graph_view.focus.clone();
    canvas(
        move |_, window, cx| {
            let mut bars = Vec::new();
            if !enabled || cx.has_active_drag() {
                return bars;
            }
            let Some(frame) = frame.read() else {
                return bars;
            };
            let hud = overlays.rects();
            for (index, (node, layout)) in frame.world.nodes.iter().zip(&frame.nodes).enumerate() {
                let Some(id) = node.node_id.filter(|_| layout.virtual_fader) else {
                    continue;
                };
                let limit = layout.application_scroll_limit(node.application_rows.len());
                if limit <= 0. {
                    continue;
                }
                let mut viewport = frame.window_rect(layout.application_list());
                // Use the gap before the node's vertical meter, not the
                // horizontal fader or its Clip target.
                viewport.size.width += px(theme::SPACE_2 * layout.scale);
                let track = vertical_scrollbar_track(viewport, layout.scale);
                // Kit 0.7.3 uses the full track coordinates in its listeners,
                // even when a content mask clips the paint. Don't mount a
                // partial track where it could intercept a covering control.
                if track.intersect(&frame.bounds) != track
                    || hud.iter().any(|bounds| bounds.intersects(&track))
                    || frame.nodes[index + 1..]
                        .iter()
                        .any(|later| frame.window_rect(later.card).intersects(&track))
                {
                    continue;
                }
                let handle = ApplicationScrollbar {
                    node: id,
                    scroll: offsets.clone(),
                    viewport: track,
                    limit,
                    scale: layout.scale,
                };
                let bar_id = SharedString::from(format!("scrollbar-application-list-{}", node.id));
                let background_down = background_down.clone();
                let focus = focus.clone();
                let bounds = frame.bounds;
                let mut element = div()
                    .id(bar_id)
                    .relative()
                    .w(track.size.width)
                    .h(track.size.height)
                    .child(styled_scrollbar(
                        &handle,
                        ScrollbarAxis::Vertical,
                        layout.scale,
                    ))
                    // Kit handles every mouse button there. Give right and
                    // middle back to the canvas's existing pan/context path.
                    .child(div().absolute().inset_0().on_any_mouse_down(
                        move |event, window, cx| {
                            if matches!(event.button, MouseButton::Right | MouseButton::Middle) {
                                window.focus(&focus, cx);
                                background_down((event.clone(), bounds), window, cx);
                                cx.stop_propagation();
                            }
                        },
                    ))
                    .gpui_test_observe()
                    .into_any_element();
                element.prepaint_as_root(
                    track.origin,
                    size(
                        AvailableSpace::Definite(track.size.width),
                        AvailableSpace::Definite(track.size.height),
                    ),
                    window,
                    cx,
                );
                bars.push(element);
            }
            bars
        },
        |_, bars, window, cx| {
            for mut bar in bars {
                bar.paint(window, cx);
            }
        },
    )
    .absolute()
    .inset_0()
}

pub(in crate::ui) fn sync_monitoring(shell: &mut StudioShell, cx: &mut Context<StudioShell>) {
    let mut wanted = Vec::new();
    if shell.presentation.visible
        && shell.presentation.workspace == WorkspaceView::Page(Page::Graph)
        && let Some(frame) = shell.graph_view.canvas_frame.read()
    {
        let viewport = frame.viewport();
        wanted.extend(
            frame
                .world
                .nodes
                .iter()
                .zip(&frame.nodes)
                .filter_map(|(node, layout)| {
                    (layout.body.intersects(&viewport))
                        .then_some(node.vad_playback)
                        .flatten()
                }),
        );
        wanted.sort_unstable();
        wanted.dedup();
    }
    shell
        .state
        .update(cx, |state, _| state.set_monitored_apps(wanted));
}
