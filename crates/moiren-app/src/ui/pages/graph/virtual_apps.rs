//! Graph-side projection and gestures for applications playing to a virtual input.

use super::graph_canvas::{ApplicationRowLayout, CanvasFrame, FaderAxis};
use super::graph_canvas_view::{WindowAppCallback, WindowAppFn, fader_clip_bounds};
use super::*;
use crate::service::{AppSnapshot, ExportResourceState};
use moiren_engine::node::VirtualEndpointId;
use moiren_windows_audio::session_mixer::EndpointSessions;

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

pub(in crate::ui::pages::graph) fn sessions(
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

pub(super) fn hit_row(
    frame: &CanvasFrame,
    layout: ApplicationRowLayout,
    scale: f32,
    local: Point<f32>,
) -> RowControl {
    if layout.handle.contains(&local) {
        RowControl::Handle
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
    name: String,
}

impl SourceRow {
    fn set_gain(&self, gain: f32, shell: &StudioShell, cx: &mut Context<StudioShell>) {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::SetVadApplicationVolume(
                crate::service::VadApplicationVolume {
                    device: self.device,
                    endpoint: self.endpoint.clone(),
                    generation: self.generation,
                    instances: self.instances.clone(),
                    volume: gain,
                },
            ));
        });
    }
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
    },
}

impl Gesture {
    pub(super) fn move_source(&self) -> Option<(VirtualEndpointId, &str)> {
        matches!(self.action, GestureAction::Move { moved: true, .. })
            .then_some((self.source.device, self.source.name.as_str()))
    }
}

pub(super) struct RowPress {
    pub device: VirtualEndpointId,
    pub generation: u64,
    pub row: usize,
    pub control: RowControl,
    pub axis: FaderAxis,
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
            let source = SourceRow {
                device: press.device,
                endpoint: endpoint.to_owned(),
                generation: sessions.generation,
                instances: row.instances.clone(),
                key: row.key.clone(),
                name: super::vad_sessions::application_name(row).into_owned(),
            };
            let writable = sessions.error.is_none() && (row.volume.is_some() || row.mixed);
            let can_move = sessions.error.is_none()
                && row.can_move
                && !matches!(
                    move_status(snapshot, source.device, &source.key),
                    Some(
                        crate::service::VadApplicationMoveStatus::Pending
                            | crate::service::VadApplicationMoveStatus::WaitingForStream
                    )
                );
            let volume = row.volume;
            let action = match press.control {
                RowControl::Handle if can_move => GestureAction::Move {
                    anchor: window.mouse_position(),
                    moved: false,
                },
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
                    shell.state.update(cx, |state, _| {
                        state.dispatch(AppRequest::ResetVadApplicationClip {
                            device: source.device,
                            endpoint: source.endpoint,
                            generation: source.generation,
                            instances: source.instances,
                        })
                    });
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
        GestureAction::Move { anchor, moved } => {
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
                GestureAction::Move { anchor, moved } => (anchor, moved),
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
    this: &Entity<StudioShell>,
) -> WindowAppFn<(moiren_core::graph::NodeId, f32, f32)> {
    let this = this.clone();
    Box::new(move |(node, delta, limit), _, cx| {
        this.update(cx, |shell, cx| {
            if shell.graph_gestures.hand_tool || shell.drag_active() {
                return;
            }
            let offsets = &mut shell.graph_view.application_scroll;
            let previous = offsets.get(&node).copied().unwrap_or(0.).min(limit);
            let next = (previous - delta).clamp(0., limit);
            if next != previous {
                if next == 0. {
                    offsets.remove(&node);
                } else {
                    offsets.insert(node, next);
                }
                shell.graph_view.hovered_application = None;
                cx.notify();
            }
        })
    })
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
