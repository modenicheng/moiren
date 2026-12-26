//! The canvas interaction callbacks, one builder per [`CanvasCallbacks`]
//! field: each closure is a verbatim move out of the former `page()` body,
//! so the page stays a projection plus an assembly and every gesture keeps
//! its own reviewable unit. Builders take the shell entity and (where the
//! gesture resolves canvas ids back to `NodeId`s) the projected world.
//!
//! `background_move` is the one closure that only dispatches: each of its
//! `gestures` branches lives in a named helper directly below it, moved
//! over branch for branch, so the per-gesture units stay reviewable.

use super::*;
use crate::ui::pages::graph::graph_canvas::{CanvasFrame, CanvasWorld, HitTarget, RecordAction};
use crate::ui::pages::graph::graph_canvas_view::{
    CameraFitFn, SelectFn, WindowAppCallback, WindowAppFn, ZoomFn, ZoomInput,
};
use crate::ui::pages::graph::node_catalog::NodeTemplate;
use std::rc::Rc;
use std::time::Instant;

pub(super) fn zoom(this: &Entity<StudioShell>) -> Rc<ZoomFn> {
    let this = this.clone();
    Rc::new(
        move |(factor, anchor, input), _window: &mut Window, cx: &mut App| {
            this.update(cx, |shell, cx| {
                if shell.graph_gestures.application.is_some()
                    || shell.graph_gestures.media_seek.is_some()
                    || shell
                        .graph_gestures
                        .media
                        .as_ref()
                        .is_some_and(|gesture| gesture.moved)
                {
                    return;
                }
                use gpui_kit::TouchPhase;
                let graph = &mut shell.graph_view;
                match input {
                    ZoomInput::Pinch(TouchPhase::Ended | TouchPhase::Cancelled) => {
                        if graph.text_pinch_active && graph.clear_text_zoom_preview() {
                            cx.notify();
                        }
                        return;
                    }
                    ZoomInput::Pinch(TouchPhase::Started) => {
                        graph.clear_text_zoom_preview();
                        graph.text_pinch_active = true;
                    }
                    _ => {}
                }
                let anchor = (f32::from(anchor.x), f32::from(anchor.y));
                let previous_zoom = if graph.camera.adjusted {
                    graph.camera.zoom
                } else {
                    graph
                        .canvas_frame
                        .read()
                        .map_or(graph.camera.zoom, |frame| frame.camera.zoom)
                };
                graph.camera.zoom_by(factor, anchor);
                graph
                    .shapes
                    .borrow_mut()
                    .preview_zoom
                    .get_or_insert(previous_zoom);
                // Scroll events and orphaned pinch updates may have no end.
                // A pinch with a start keeps its preview through pauses.
                if !graph.text_pinch_active {
                    graph.text_zoom_settle = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(150))
                            .await;
                        let _ = this.update(cx, |shell, cx| {
                            if shell.graph_view.clear_text_zoom_preview() {
                                cx.notify();
                            }
                        });
                    }));
                }
                cx.notify();
            });
        },
    )
}

pub(super) fn select_node(
    this: &Entity<StudioShell>,
    world: &std::sync::Arc<CanvasWorld>,
) -> Rc<SelectFn> {
    let nodes = world.clone();
    let this = this.clone();
    Rc::new(move |id: &str, window: &mut Window, cx: &mut App| {
        this.update(cx, |shell, cx| {
            if shell.begin_pointer_session(window) {
                return;
            }
            // Reverse of the render-path conversion: resolve the canvas id
            // back to its NodeId through the same projected world.
            let Some(node) = nodes.nodes.iter().find(|node| node.id == id) else {
                return;
            };
            let Some(node_id) = node.node_id else {
                return;
            };
            let modifiers = window.modifiers();
            if modifiers.control || modifiers.shift {
                if shell.selection.nodes.contains(&node_id) {
                    shell.selection.nodes.remove(&node_id);
                    if shell.selection.node == Some(node_id) {
                        shell.selection.node = None;
                    }
                } else {
                    shell.selection.nodes.insert(node_id);
                    shell.selection.node = Some(node_id);
                }
            } else if !shell.selection.nodes.contains(&node_id) {
                shell.selection.nodes.clear();
                shell.selection.nodes.insert(node_id);
                shell.selection.node = Some(node_id);
            } else {
                shell.selection.node = Some(node_id);
            }
            shell.selection.route = None;
            shell.selection.port = None;
            // Dragging moves the whole selection; seed every member so the
            // world positions survive a move of untouched nodes.
            for selected in shell.selection.nodes.clone() {
                if let Some(projected) = nodes
                    .nodes
                    .iter()
                    .find(|node| node.node_id == Some(selected))
                    .map(|node| (node.x, node.y))
                {
                    shell
                        .graph_view
                        .node_positions
                        .entry(selected)
                        .or_insert(projected);
                }
            }
            let pos = window.mouse_position();
            shell.graph_view.camera.adjusted = true;
            shell.graph_gestures.node_drag = Some((node_id, f32::from(pos.x), f32::from(pos.y)));
            shell.graph_gestures.node_drag_offset = (0., 0.);
            shell.sync_drag_demand();
            // Single click selects; a double click on the same node also
            // opens the inspector.
            if shell.element_double_clicked(StudioShell::element_key("node", node_id)) {
                shell.open_inspector();
            }
            cx.notify();
        });
    })
}

pub(super) fn background_move(
    this: &Entity<StudioShell>,
) -> WindowAppFn<(Point<Pixels>, Option<MouseButton>)> {
    let this = this.clone();
    Box::new(
        move |(position, pressed): (Point<Pixels>, Option<MouseButton>),
              window: &mut Window,
              cx: &mut App| {
            this.update(cx, |shell, cx| {
                let (x, y) = (f32::from(position.x), f32::from(position.y));
                // Release the pan grab as soon as no pan button is held, even
                // when the release happened outside the canvas (or was a
                // touchpad tap with no physical button at all).
                let held = matches!(
                    pressed,
                    Some(MouseButton::Left | MouseButton::Middle | MouseButton::Right)
                );
                if !held {
                    background_release(shell, x, y, cx);
                    return;
                }
                if pressed == Some(MouseButton::Left)
                    && super::media::seek::pointer_move(shell, position, cx)
                {
                    return;
                }
                if pressed == Some(MouseButton::Left)
                    && super::virtual_apps::pointer_move(shell, position, cx)
                {
                    return;
                }
                if pressed == Some(MouseButton::Left)
                    && super::media::card::pointer_move(shell, position, cx)
                {
                    return;
                }
                press_knob_drag(shell, position, y, window, cx);
                press_selection_drag(shell, x, y, cx);
                press_node_drag(shell, window, x, y, cx);
                press_pan_grab(shell, x, y, cx);
            });
            // The media card's tooltip rides the same pointer reports as the
            // hover tracking: sync after the gestures had their turn (the
            // gesture branch's borrow of `window` ends with the update
            // above). A no-op unless the hit says something new.
            this.update(cx, |shell, cx| {
                super::media::tooltip::sync(shell, window, cx)
            });
        },
    )
}

/// The pointer reported with no pan button held: every press-side gesture
/// ends here. The grabs clear, the card drag commits, hover tracking
/// settles, then the context menu, the background click/rubber band and
/// the connection drag each take their release turn, and the committed
/// state reaches the screen through one final `sync_drag_demand`. The
/// per-gesture helpers below are verbatim moves out of the former single
/// closure, called in the original evaluation order; the `gestures`
/// fields are the only state.
fn background_release(shell: &mut StudioShell, x: f32, y: f32, cx: &mut Context<StudioShell>) {
    shell.graph_gestures.pan_grab = None;
    card_fader::release(shell, cx);
    shell.graph_gestures.knob_drag = None;
    let application_ended = shell.graph_gestures.application.take().is_some();
    // The reorder gesture ends here too when its release
    // went missing: dropped without a dispatch, exactly
    // like the application rows above.
    let media_ended = shell.graph_gestures.media.take().is_some();
    // The waveform scrub likewise: its own release path has normally
    // already taken it (and dispatched), so this is the belt for the
    // releases the window dropped — dropped without a seek.
    let seek_ended = shell.graph_gestures.media_seek.take().is_some();
    // The card drag commits here, at release: positions
    // were frozen during the gesture, so this is the one
    // place they move (audit A-1).
    let drag_ended = shell.commit_node_drag();
    let hovered = release_hover_tracking(shell, x, y, cx);
    release_context_menu(shell, hovered, x, y, cx);
    release_background_click(shell, x, y, cx);
    release_connection_drag(shell, cx);
    // The drag end must reach the screen: the cached canvas
    // un-hides the dragged entities and paints their
    // committed positions.
    if drag_ended || application_ended || media_ended || seek_ended {
        cx.notify();
    }
    shell.sync_drag_demand();
}

/// The pointer left the canvas, for a panel or the chrome: the canvas's
/// hover settles as if the pointer had reported a point no control owns.
/// The canvas only hears pointer reports while it is hovered, so without
/// this the last hover it tracked stayed painted until the pointer came
/// back. A running gesture keeps its frozen hover: it owns the pointer
/// until it ends.
pub(in crate::ui::pages::graph) fn pointer_left_canvas(
    shell: &mut StudioShell,
    cx: &mut Context<StudioShell>,
) {
    if shell.drag_active() {
        return;
    }
    release_hover_tracking(shell, f32::NAN, f32::NAN, cx);
}

/// Release-side hover tracking, for the fault tooltip: tracked here,
/// painted by the meter frame, so a change costs one frame and never a
/// page rebuild. Anything on a card counts, port dots included; an
/// application row additionally hovers that application. Returns the
/// hovered node for the context menu that settles right after.
fn release_hover_tracking(
    shell: &mut StudioShell,
    x: f32,
    y: f32,
    cx: &mut Context<StudioShell>,
) -> Option<moiren_core::graph::NodeId> {
    let hovered = shell.graph_view.canvas_frame.read().and_then(|frame| {
        let id = match frame.hit_test((x, y))? {
            HitTarget::Node(id)
            | HitTarget::Knob { node: id, .. }
            | HitTarget::Expand { node: id }
            | HitTarget::Chip { node: id }
            | HitTarget::Application { node: id, .. }
            | HitTarget::MatrixCell { node: id, .. }
            | HitTarget::CardAction { node: id, .. }
            | HitTarget::Media { node: id, .. }
            | HitTarget::Meter { node: id }
            | HitTarget::Badge { node: id } => id.to_owned(),
            HitTarget::Port(port) => return frame.world.node_of_port(port),
            HitTarget::Wire(_) => return None,
        };
        frame
            .world
            .nodes
            .iter()
            .find(|node| node.id == id)
            .and_then(|node| node.node_id)
    });
    let application = shell.graph_view.canvas_frame.read().and_then(|frame| {
        let HitTarget::Application {
            node,
            index,
            control,
            ..
        } = frame.hit_test((x, y))?
        else {
            return None;
        };
        Some(super::virtual_apps::HoveredApplication {
            node: frame.world.node_id(node)?,
            row: index,
            control,
        })
    });
    if shell.graph_view.hovered_application != application {
        shell.graph_view.hovered_application = application;
        cx.notify();
    }
    // The media card's hovered control: the same story as the application
    // row above — a change costs one frame, never a rebuild. A reorder
    // gesture owns the pointer while it runs, so nothing moves under it.
    let media = shell.graph_view.canvas_frame.read().and_then(|frame| {
        let HitTarget::Media { node, control } = frame.hit_test((x, y))? else {
            return None;
        };
        Some((frame.world.node_id(node)?, control))
    });
    if !shell.drag_active() && shell.graph_view.hovered_media != media {
        // The handle slot crossfades when the hover moves between slots:
        // the slot that changed is the row just entered, or — when the
        // pointer left every row — the row just left, whose grip then
        // fades out while nothing is hovered. A fade running on another
        // slot is simply replaced; one on this very slot reverses from
        // where it stands.
        let old_slot = shell.graph_view.hovered_media.and_then(|(node, control)| {
            control
                .row()
                .map(|row| super::media::hover::HandleSlot { node, row })
        });
        let new_slot = media.and_then(|(node, control)| {
            control
                .row()
                .map(|row| super::media::hover::HandleSlot { node, row })
        });
        if old_slot != new_slot {
            let slot = new_slot
                .or(old_slot)
                .expect("the slots differ, so one of them is set");
            shell.graph_view.media_handle_fade = Some(super::media::hover::HandleFade::begin(
                shell.graph_view.media_handle_fade,
                slot,
                new_slot.is_some(),
                Instant::now(),
            ));
        }
        shell.graph_view.hovered_media = media;
        cx.notify();
    }
    // The waveform strip's hover preview follows the pointer itself, not
    // only its control: a report inside the strip costs one frame (never a
    // rebuild), so the time cursor tracks the pointer while the session is
    // otherwise idle — nothing else would ask for a frame.
    if !shell.drag_active()
        && media.is_some_and(|(_, control)| {
            control == crate::ui::pages::graph::graph_canvas::MediaControl::Seek
        })
    {
        cx.notify();
    }
    if shell.graph_view.hovered_node != hovered {
        shell.graph_view.hovered_node = hovered;
        cx.notify();
    }
    hovered
}

/// Release-side context menu: a right press released within the drag
/// threshold opens the node menu over the hovered card, or the background
/// menu over the canvas or a wire; a longer stroke was a pan.
fn release_context_menu(
    shell: &mut StudioShell,
    hovered: Option<moiren_core::graph::NodeId>,
    x: f32,
    y: f32,
    cx: &mut Context<StudioShell>,
) {
    if let Some(pressed) = shell.graph_gestures.right_press.take()
        && (x - pressed.0).hypot(y - pressed.1) <= 3.
    {
        shell.graph_view.context_menu = Some(match hovered {
            Some(node) => ContextMenu::Node { node, at: (x, y) },
            None => ContextMenu::Background { at: (x, y) },
        });
        cx.notify();
    }
}

/// Release-side background press: a click within the drag threshold clears
/// the selection — a rubber band that already moved applied its live
/// selection instead, and either release notifies.
fn release_background_click(
    shell: &mut StudioShell,
    x: f32,
    y: f32,
    cx: &mut Context<StudioShell>,
) {
    let clicked = shell
        .graph_gestures
        .background_click
        .take()
        .is_some_and(|(bx, by)| (x - bx).hypot(y - by) <= 3.);
    if let Some(drag) = shell.graph_gestures.selection_drag.take() {
        // A plain background click clears the selection; a
        // rubber band already applied its live selection.
        if !drag.moved && clicked {
            shell.clear_canvas_selection();
        }
        cx.notify();
    } else if clicked {
        shell.clear_canvas_selection();
        cx.notify();
    }
}

/// Release-side connection drag: the gesture ends with the button, and the
/// release reaches the screen through this notify.
fn release_connection_drag(shell: &mut StudioShell, cx: &mut Context<StudioShell>) {
    if shell.graph_gestures.connection_drag.take().is_some() {
        cx.notify();
    }
}

/// Press-side knob drag: vertical drag on the dial; up increases. The
/// value math is anchored to the press so mid-drag camera or concurrent
/// edits cannot feedback-loop the knob.
fn press_knob_drag(
    shell: &mut StudioShell,
    position: Point<Pixels>,
    y: f32,
    window: &mut Window,
    cx: &mut Context<StudioShell>,
) {
    if let Some(super::KnobDrag {
        node: id,
        control,
        start_axis,
        start_value,
        fader,
    }) = shell.graph_gestures.knob_drag
    {
        let value = if let Some((travel, offset)) = fader {
            control.value_at(travel.fraction(travel.coordinate(position) - offset))
        } else {
            control.drag(start_value, f64::from(y - start_axis))
        };
        change_knob(shell, id, control, value, window, cx);
    }
}

fn change_knob(
    shell: &StudioShell,
    id: moiren_core::graph::NodeId,
    control: graph_canvas::KnobControl,
    value: f64,
    window: &mut Window,
    cx: &mut Context<StudioShell>,
) {
    if control == graph_canvas::KnobControl::VirtualInputGain {
        card_fader::change(shell, id, control.position(value), window, cx);
        return;
    }
    let entry = shell.state.read(cx).snapshot.graph.node(id);
    if let Some(edit) = entry.and_then(|entry| control.edit(id, entry, value)) {
        shell
            .state
            .update(cx, |state, _| state.dispatch(AppRequest::EditGraph(edit)));
        cx.notify();
    }
}

/// Press-side rubber band: the band's current end follows the pointer, and
/// past the 3 px threshold the plain click becomes a live band that drops
/// the pending background click.
fn press_selection_drag(shell: &mut StudioShell, x: f32, y: f32, cx: &mut Context<StudioShell>) {
    if let Some(drag) = shell.graph_gestures.selection_drag.as_mut() {
        drag.current = (x, y);
        if !drag.moved && (x - drag.anchor.0).hypot(y - drag.anchor.1) > 3. {
            drag.moved = true;
            shell.graph_gestures.background_click = None;
        }
        // Apply the live selection here, in the event phase: the
        // cached page rebuilds on this notify, and a notify raised
        // from the hot layer's paint would never reach it.
        let (moved, anchor, current, additive) =
            (drag.moved, drag.anchor, drag.current, drag.additive);
        let frame = shell.graph_view.canvas_frame.read();
        if moved && let Some(frame) = frame {
            let a = frame.local_position(anchor);
            let b = frame.local_position(current);
            let min = frame.camera.canvas_to_world((a.0.min(b.0), a.1.min(b.1)));
            let max = frame.camera.canvas_to_world((a.0.max(b.0), a.1.max(b.1)));
            let world_rect = Bounds {
                origin: point(min.0, min.1),
                size: size(max.0 - min.0, max.1 - min.1),
            };
            if shell.apply_box_select(world_rect, &frame.world.nodes, additive, cx) {
                cx.notify();
            }
        }
    }
}

/// Press-side card drag: the dragged selection rides a live world-space
/// offset measured from the fixed press anchor, alignment-snapped unless
/// Alt bypasses it. The offset lives in the gesture and commits at
/// release, so no pointer report rebuilds the page (audit A-1).
fn press_node_drag(
    shell: &mut StudioShell,
    window: &mut Window,
    x: f32,
    y: f32,
    cx: &mut Context<StudioShell>,
) {
    if let Some((_, gx, gy)) = shell.graph_gestures.node_drag {
        shell.graph_view.camera.adjusted = true;
        // The drag's free path, measured from the fixed press
        // anchor in world units. Positions stay frozen during
        // the gesture: the offset rides the hot layer's paint
        // and commits at release, so no pointer report rebuilds
        // the page (audit A-1).
        let raw = shell
            .graph_view
            .camera
            .canvas_delta_to_world((x - gx, y - gy));
        // Alignment snapping (item F): the dragged selection's
        // bounding box seeks the other cards' edges and the
        // horizontal axis within 6 screen px. Candidates are
        // measured on the free path — stored positions plus the
        // un-baked offset — so a snapped card lets go once the
        // cursor leaves the threshold, and nothing ever needs
        // undoing: the offset lives in the gesture, never in
        // the stored positions. Alt bypasses it.
        if window.modifiers().alt {
            shell.graph_gestures.node_drag_offset = raw;
            shell.graph_gestures.drag_guides = None;
        } else if let Some(frame) = shell.graph_view.canvas_frame.read() {
            let (snapped, guides) = snap_delta(
                &frame,
                &shell.selection.nodes,
                &shell.graph_view.node_positions,
                raw,
            );
            shell.graph_gestures.node_drag_offset = (raw.0 + snapped.0, raw.1 + snapped.1);
            shell.graph_gestures.drag_guides = Some(guides);
        } else {
            shell.graph_gestures.node_drag_offset = raw;
        }
        cx.notify();
    }
}

/// Press-side pan grab: the camera follows the pointer, a grab taken over
/// a card drag commits that drag where its offset left it, and the anchor
/// advances so the next report continues the stroke.
fn press_pan_grab(shell: &mut StudioShell, x: f32, y: f32, cx: &mut Context<StudioShell>) {
    if let Some((gx, gy)) = shell.graph_gestures.pan_grab {
        shell.graph_view.camera.pan_by(x - gx, y - gy);
        // A pan grab takes the pointer from a card drag (a
        // second button pressed mid-drag): the drag commits
        // where its offset left it, exactly as a release would.
        shell.commit_node_drag();
        shell.graph_gestures.pan_grab = Some((x, y));
        shell.sync_drag_demand();
        cx.notify();
    }
}

pub(super) fn background_down(
    this: &Entity<StudioShell>,
) -> Rc<WindowAppCallback<(MouseDownEvent, Bounds<Pixels>)>> {
    let this = this.clone();
    Rc::new(
        move |(event, _bounds): (MouseDownEvent, Bounds<Pixels>),
              window: &mut Window,
              cx: &mut App| {
            this.update(cx, |shell, cx| {
                let anchor = (
                    f32::from(window.mouse_position().x),
                    f32::from(window.mouse_position().y),
                );
                // A press on a card's meter column — its clip lamp included —
                // resets that node's clip latch and nothing else: no card
                // drag, no selection change. The canvas owns this gesture
                // because the meters are painted, not built as elements,
                // so there is no element handler to ride.
                if event.button == MouseButton::Left
                    && let Some(frame) = shell.graph_view.canvas_frame.read()
                    && let Some(HitTarget::Meter { node }) = frame.hit_test(anchor)
                    && let Some(node_id) = frame.world.node_id(node)
                {
                    if shell.begin_pointer_session(window) {
                        return;
                    }
                    shell.state.update(cx, |state, _| {
                        state.node_meters.reset_clip_at(node_id, Instant::now())
                    });
                    shell.pump_meters(cx);
                    cx.notify();
                    return;
                }
                if event.button != MouseButton::Left {
                    shell.graph_gestures.connection_drag = None;
                    shell.graph_gestures.application = None;
                    shell.graph_gestures.media = None;
                    shell.graph_gestures.media_seek = None;
                    card_fader::cancel(shell);
                    shell.graph_gestures.knob_drag = None;
                }
                match event.button {
                    // Left on the background: plain click clears the selection
                    // on release; dragging past the threshold rubber-bands.
                    MouseButton::Left if !shell.graph_gestures.hand_tool => {
                        shell.graph_gestures.background_click = Some(anchor);
                        let modifiers = window.modifiers();
                        shell.graph_gestures.selection_drag = Some(SelectionDrag {
                            anchor,
                            current: anchor,
                            additive: modifiers.control || modifiers.shift,
                            base: shell.selection.nodes.clone(),
                            moved: false,
                            hits: Default::default(),
                        });
                    }
                    // Right and middle button (and the hand tool): pan grab.
                    // The right press also arms the context menu: released
                    // within the drag threshold it opens the menu, beyond it
                    // the stroke was a pan.
                    _ => {
                        shell.graph_gestures.pan_grab = Some(anchor);
                        shell.graph_gestures.background_click = None;
                        shell.graph_gestures.selection_drag = None;
                        shell.graph_gestures.right_press =
                            (event.button == MouseButton::Right).then_some(anchor);
                    }
                }
                shell.sync_drag_demand();
                cx.notify();
            });
        },
    )
}

pub(super) fn scroll_pan(this: &Entity<StudioShell>) -> WindowAppFn<(f32, f32)> {
    let this = this.clone();
    Box::new(
        move |(dx, dy): (f32, f32), _window: &mut Window, cx: &mut App| {
            this.update(cx, |shell, cx| {
                if shell.graph_gestures.application.is_some()
                    || shell.graph_gestures.media_seek.is_some()
                    || shell
                        .graph_gestures
                        .media
                        .as_ref()
                        .is_some_and(|gesture| gesture.moved)
                {
                    return;
                }
                shell.graph_view.camera.pan_by(dx, dy);
                cx.notify();
            });
        },
    )
}

pub(super) fn camera_fit(
    this: &Entity<StudioShell>,
    world: &std::sync::Arc<CanvasWorld>,
) -> Rc<CameraFitFn> {
    let this = this.clone();
    let nodes = world.clone();
    Rc::new(
        move |fitted: &Camera, canvas: Size<Pixels>, _window: &mut Window, cx: &mut App| {
            this.update(cx, |shell, cx| {
                let viewport = Bounds {
                    origin: point(0., 0.),
                    size: size(f32::from(canvas.width), f32::from(canvas.height)),
                };
                // Cull against the camera this frame actually rendered, not
                // the shell's fit bookkeeping: `fitted` is the shell camera
                // verbatim once the user has zoomed or panned, and only
                // differs from it in fit mode — where the fitted view is
                // what is on screen. The set is replaced, never extended:
                // demand must shrink when the camera leaves nodes off
                // screen, or their level windows keep being drained and
                // their ballistics advancing for a view nobody sees
                // (audit HC-9).
                let mut points = shell.metering.node_meter_points.borrow_mut();
                let mut spectra = shell.metering.node_spectrum_points.borrow_mut();
                points.clear();
                spectra.clear();
                for node in nodes.nodes.iter() {
                    let layout = crate::ui::pages::graph::graph_canvas::NodeLayout::new(node);
                    if !fitted.project_rect(layout.card).intersects(&viewport) {
                        continue;
                    }
                    let Some(id) = node.node_id else {
                        continue;
                    };
                    points.insert(id);
                    // A visible header alone does not need a transform.
                    if layout
                        .spectrum
                        .is_some_and(|plot| fitted.project_rect(plot).intersects(&viewport))
                    {
                        spectra.insert(id);
                    }
                }
                drop(points);
                drop(spectra);
                let canvas_size = Some((f32::from(canvas.width), f32::from(canvas.height)));
                let changed = shell.graph_view.canvas_size != canvas_size
                    || (!shell.graph_view.camera.adjusted && shell.graph_view.camera != *fitted);
                shell.graph_view.canvas_size = canvas_size;
                if !shell.graph_view.camera.adjusted {
                    shell.graph_view.camera = *fitted;
                }
                if changed {
                    cx.notify();
                }
            });
        },
    )
}

/// The 6 screen-px snap threshold, in world units at the frame's zoom.
const SNAP_THRESHOLD_SCREEN: f32 = 6.;

/// Alignment snapping for the in-flight card drag (item F): the dragged
/// selection's bounding box seeks the other cards' left/center/right and
/// top/middle/bottom edges plus the horizontal axis, nearest candidate
/// within the threshold wins per axis, and the aligned world coordinate
/// comes back as the guide lines to paint. `positions` are the stored,
/// un-dragged positions: the candidates are measured on the drag's free
/// path — stored plus the live offset `raw` — so a snapped card lets go
/// once the cursor leaves the threshold, and no offset ever needs baking
/// or undoing (audit A-1: the drag's offset lives in the gesture, and the
/// stored positions only commit it at release). Returns the snap offset to
/// add to the free path.
fn snap_delta(
    frame: &CanvasFrame,
    dragged: &std::collections::BTreeSet<moiren_core::graph::NodeId>,
    positions: &std::collections::HashMap<moiren_core::graph::NodeId, (f32, f32)>,
    raw: (f32, f32),
) -> (
    (f32, f32),
    crate::ui::pages::graph::graph_canvas::DragGuides,
) {
    let threshold = SNAP_THRESHOLD_SCREEN / frame.camera.zoom;
    // The dragged selection's candidate bounding box: the free path's
    // positions this frame.
    let mut min_x = f32::MAX;
    let mut min_y = f32::MAX;
    let mut max_x = f32::MIN;
    let mut max_y = f32::MIN;
    for id in dragged {
        let Some(&(x, y)) = positions.get(id) else {
            continue;
        };
        let Some(node) = frame
            .world
            .nodes
            .iter()
            .find(|node| node.node_id == Some(*id))
        else {
            continue;
        };
        let card = crate::ui::pages::graph::graph_canvas::NodeLayout::new(node).card;
        min_x = min_x.min(x + raw.0);
        min_y = min_y.min(y + raw.1);
        max_x = max_x.max(x + raw.0 + card.size.width);
        max_y = max_y.max(y + raw.1 + card.size.height);
    }
    if min_x > max_x {
        return (
            (0., 0.),
            crate::ui::pages::graph::graph_canvas::DragGuides::default(),
        );
    }
    let candidate_x = [min_x, (min_x + max_x) / 2., max_x];
    let candidate_y = [min_y, (min_y + max_y) / 2., max_y];
    // (|offset|, offset, aligned world coordinate) per axis.
    let mut best_x: Option<(f32, f32, f32)> = None;
    let mut best_y: Option<(f32, f32, f32)> = None;
    for node in &frame.world.nodes {
        let Some(other) = node.node_id else {
            continue;
        };
        if dragged.contains(&other) {
            continue;
        }
        let card = crate::ui::pages::graph::graph_canvas::NodeLayout::new(node).card;
        for target in [
            card.origin.x,
            card.origin.x + card.size.width / 2.,
            card.origin.x + card.size.width,
        ] {
            for &candidate in &candidate_x {
                let offset = target - candidate;
                if offset.abs() <= threshold
                    && best_x.is_none_or(|(best, _, _)| offset.abs() < best)
                {
                    best_x = Some((offset.abs(), offset, target));
                }
            }
        }
        for target in [
            card.origin.y,
            card.origin.y + card.size.height / 2.,
            card.origin.y + card.size.height,
            // The horizontal axis is a target of its own.
            0.,
        ] {
            for &candidate in &candidate_y {
                let offset = target - candidate;
                if offset.abs() <= threshold
                    && best_y.is_none_or(|(best, _, _)| offset.abs() < best)
                {
                    best_y = Some((offset.abs(), offset, target));
                }
            }
        }
    }
    let mut guides = crate::ui::pages::graph::graph_canvas::DragGuides::default();
    let mut snapped = (0., 0.);
    if let Some((_, offset, target)) = best_x {
        snapped.0 = offset;
        // The guide paints on the edge the drag snapped to.
        guides.x = Some(target);
    }
    if let Some((_, offset, target)) = best_y {
        snapped.1 = offset;
        guides.y = Some(target);
    }
    (snapped, guides)
}

pub(super) fn port_down(
    this: &Entity<StudioShell>,
    world: &std::sync::Arc<CanvasWorld>,
) -> Rc<
    WindowAppCallback<(
        crate::ui::pages::graph::graph_canvas::PortTarget,
        (f32, f32),
    )>,
> {
    let this = this.clone();
    let nodes = world.clone();
    Rc::new(move |(port, cursor), window, cx| {
        this.update(cx, |shell, cx| {
            if !shell.begin_pointer_session(window) {
                use crate::ui::pages::graph::graph_canvas::PortDirection;
                // The press target keeps its own identity through a
                // detached-edge rewrite so a click (no drag) can select it.
                let pressed = port;
                shell.graph_view.camera.adjusted = true;
                for node in &nodes.nodes {
                    if let Some(node_id) = node.node_id {
                        shell
                            .graph_view
                            .node_positions
                            .entry(node_id)
                            .or_insert((node.x, node.y));
                    }
                }
                // Dragging an occupied input picks its wire end up instead of
                // starting a fresh reverse connection: the drag moves that
                // edge's source output (design 18 A4). An empty input keeps
                // the reverse drag.
                let picked = (port.direction == PortDirection::Input)
                    .then(|| {
                        shell
                            .state
                            .read(cx)
                            .snapshot
                            .graph
                            .graph
                            .edges()
                            .iter()
                            .find(|edge| edge.dst_port() == port.id)
                            .map(|edge| DetachedEdge {
                                edge: edge.id(),
                                destination: port.id,
                            })
                    })
                    .flatten();
                let port = picked
                    .map(|picked| {
                        let source = shell
                            .state
                            .read(cx)
                            .snapshot
                            .graph
                            .graph
                            .get_edge(picked.edge)
                            .map(|edge| edge.src_port());
                        crate::ui::pages::graph::graph_canvas::PortTarget {
                            id: source.unwrap_or(port.id),
                            direction: PortDirection::Output,
                        }
                    })
                    .unwrap_or(port);
                shell.graph_gestures.connection_drag = Some(ConnectionDrag {
                    pressed,
                    origin: cursor,
                    moved: false,
                    port,
                    cursor,
                    detached: picked,
                });
                cx.notify();
            }
        })
    })
}

/// The screen-px slop a port press may jiggle within and still count as a
/// click (a select) rather than the start of a connection gesture.
const PORT_CLICK_SLOP_SCREEN: f32 = 6.;

pub(super) fn connection_move(this: &Entity<StudioShell>) -> Rc<WindowAppCallback<(f32, f32)>> {
    let this = this.clone();
    Rc::new(move |cursor, _, cx| {
        this.update(cx, |shell, cx| {
            let slop = PORT_CLICK_SLOP_SCREEN / shell.graph_view.camera.zoom.max(f32::EPSILON);
            if let Some(drag) = &mut shell.graph_gestures.connection_drag {
                drag.cursor = cursor;
                if !drag.moved && (cursor.0 - drag.origin.0).hypot(cursor.1 - drag.origin.1) > slop
                {
                    drag.moved = true;
                }
                cx.notify();
            }
        })
    })
}

pub(super) fn port_up(
    this: &Entity<StudioShell>,
) -> Rc<WindowAppCallback<Option<crate::ui::pages::graph::graph_canvas::ConnectionCandidate>>> {
    let this = this.clone();
    Rc::new(move |candidate, _, cx| {
        this.update(cx, |shell, cx| {
            use crate::service::GraphEdit;
            use crate::ui::pages::graph::graph_canvas::{
                CandidateStatus, ConnectionTarget, PortDirection,
            };
            let Some(drag) = shell.graph_gestures.connection_drag.take() else {
                return;
            };
            // A release that never left the click slop is a port click:
            // select the port (and its owner node), never connect — and a
            // picked-up edge head stays attached instead of disconnecting.
            if !drag.moved {
                let owner = shell
                    .graph_view
                    .canvas_frame
                    .read()
                    .and_then(|frame| frame.world.node_of_port(drag.pressed));
                shell.select_port(drag.pressed.id, owner);
                if owner.is_some()
                    && shell
                        .element_double_clicked(StudioShell::element_key("port", drag.pressed.id))
                {
                    shell.open_inspector();
                }
                cx.notify();
                return;
            }
            let edit = match (drag.detached, candidate) {
                (Some(picked), None) => Some(GraphEdit::Disconnect(picked.edge)),
                (picked, Some(candidate))
                    if matches!(
                        candidate.status,
                        CandidateStatus::Valid | CandidateStatus::Displacing
                    ) =>
                {
                    match (picked, candidate.target) {
                        (Some(picked), ConnectionTarget::Port(port)) => {
                            (port.id != picked.destination).then_some(GraphEdit::Reconnect {
                                edge: picked.edge,
                                destination: port.id,
                            })
                        }
                        (Some(picked), ConnectionTarget::NewBusInput) => {
                            Some(GraphEdit::ReconnectBusInput {
                                edge: picked.edge,
                                bus: candidate.node,
                            })
                        }
                        (None, ConnectionTarget::NewBusInput) => Some(GraphEdit::ConnectBusInput {
                            source: drag.port.id,
                            bus: candidate.node,
                        }),
                        (None, ConnectionTarget::Port(port)) => {
                            let (source, destination) = match drag.port.direction {
                                PortDirection::Output => (drag.port.id, port.id),
                                PortDirection::Input => (port.id, drag.port.id),
                            };
                            Some(GraphEdit::ConnectReplacing {
                                source,
                                destination,
                            })
                        }
                    }
                }
                // An invalid target cancels rather than silently removing an input.
                _ => None,
            };
            if let Some(edit) = edit {
                shell
                    .state
                    .update(cx, |state, _| state.dispatch(AppRequest::EditGraph(edit)));
            }
            cx.notify();
        })
    })
}

pub(super) fn knob_down(
    this: &Entity<StudioShell>,
    world: &std::sync::Arc<CanvasWorld>,
) -> Rc<WindowAppCallback<super::graph_canvas_view::KnobPress>> {
    use super::graph_canvas_view::KnobPress;
    let this = this.clone();
    let nodes = world.clone();
    Rc::new(
        move |KnobPress {
                  node: id,
                  control,
                  axis,
                  fader,
              },
              window,
              cx| {
            this.update(cx, |shell, cx| {
                if shell.begin_pointer_session(window) {
                    return;
                }
                let Some(node_id) = nodes.node_id(&id) else {
                    return;
                };
                let current = shell
                    .state
                    .read(cx)
                    .snapshot
                    .graph
                    .node(node_id)
                    .map(|entry| {
                        if control == graph_canvas::KnobControl::VirtualInputGain {
                            crate::ui::editors::fader_readout_gain(
                                shell.graph_gestures.faders.get(&node_id),
                                entry.mixer.gain,
                                cx,
                            )
                        } else {
                            control.current(entry)
                        }
                    });
                let Some(current) = current else {
                    return;
                };
                // Double-click resets to the control's default, mirroring the
                // element sliders' behavior.
                if shell
                    .element_double_clicked(StudioShell::element_key("knob", (node_id, control)))
                {
                    if control == graph_canvas::KnobControl::VirtualInputGain {
                        if let Some(slot) = shell.graph_gestures.faders.get(&node_id) {
                            (slot.behavior.commit)(slot.behavior.reset, window, cx);
                            cx.notify();
                        }
                        return;
                    }
                    let edit =
                        {
                            let state = shell.state.read(cx);
                            state.snapshot.graph.node(node_id).and_then(|entry| {
                                control.edit(node_id, entry, control.spec().default)
                            })
                        };
                    if let Some(edit) = edit {
                        shell
                            .state
                            .update(cx, |state, _| state.dispatch(AppRequest::EditGraph(edit)));
                    }
                } else {
                    let offset = fader
                        .and_then(|travel| travel.grab_offset(axis, control.position(current)));
                    shell.graph_gestures.knob_drag = Some(super::KnobDrag {
                        node: node_id,
                        control,
                        start_axis: axis,
                        start_value: current,
                        fader: fader.map(|travel| (travel, offset.unwrap_or_default())),
                    });
                    if let Some(travel) = fader
                        && offset.is_none()
                    {
                        change_knob(
                            shell,
                            node_id,
                            control,
                            control.value_at(travel.fraction(axis)),
                            window,
                            cx,
                        );
                    }
                    shell.sync_drag_demand();
                }
                cx.notify();
            })
        },
    )
}

pub(super) fn chip(
    this: &Entity<StudioShell>,
    world: &std::sync::Arc<CanvasWorld>,
) -> Rc<WindowAppCallback<(String, Bounds<Pixels>)>> {
    let this = this.clone();
    let nodes = world.clone();
    Rc::new(move |(id, anchor), window, cx| {
        this.update(cx, |shell, cx| {
            if shell.begin_pointer_session(window) {
                return;
            }
            let Some(node_id) = nodes.node_id(&id) else {
                return;
            };
            // The chip selects its card like a press anywhere on it, then
            // hangs the endpoint menu off the chip.
            shell.selection.nodes.clear();
            shell.selection.nodes.insert(node_id);
            shell.selection.node = Some(node_id);
            shell.selection.route = None;
            shell.selection.port = None;
            let plugin_node = {
                let snapshot = &shell.state.read(cx).snapshot;
                snapshot
                    .graph
                    .graph
                    .get_node(node_id)
                    .ok()
                    .filter(|node| node.kind() == moiren_core::graph::NodeKind::Plugin)
                    .and_then(|_| snapshot.graph.node(node_id))
                    .map(|state| state.plugin.is_some())
            };
            match plugin_node {
                Some(false) => {
                    shell.open_plugin_browser_for_replace(node_id, cx);
                    return;
                }
                Some(true) => {
                    let can_open = shell
                        .state
                        .read(cx)
                        .snapshot
                        .plugin_live
                        .get(&node_id)
                        .is_some_and(|status| status.live && status.has_editor);
                    if can_open {
                        shell.state.update(cx, |state, _| {
                            state.dispatch(AppRequest::OpenPluginEditor(node_id));
                        });
                    } else {
                        shell.open_inspector();
                    }
                    cx.notify();
                    return;
                }
                None => {}
            }
            if nodes
                .nodes
                .iter()
                .any(|card| card.id == id && card.opens_details)
            {
                shell.open_inspector();
            } else {
                shell.graph_view.binding_menu = Some(BindingMenu {
                    node: node_id,
                    anchor,
                });
            }
            cx.notify();
        })
    })
}

pub(super) fn matrix_cell(
    this: &Entity<StudioShell>,
    world: &std::sync::Arc<CanvasWorld>,
) -> Rc<WindowAppCallback<(String, usize, usize)>> {
    let this = this.clone();
    let nodes = world.clone();
    Rc::new(move |(id, output, input), window, cx| {
        this.update(cx, |shell, cx| {
            if shell.begin_pointer_session(window) {
                return;
            }
            if let Some(node) = nodes.node_id(&id) {
                shell.select_single_node(node);
                shell.state.update(cx, |state, _| {
                    state.dispatch(AppRequest::EditGraph(
                        crate::service::GraphEdit::ToggleChannelRoute {
                            node,
                            output,
                            input,
                        },
                    ));
                });
                cx.notify();
            }
        })
    })
}

/// A recorder card's transport slot: dispatches the phase's affordance. The
/// start action resolves the output directory from the preferences at click
/// time (the service thread never sees the preference store).
pub(super) fn record(
    this: &Entity<StudioShell>,
    world: &std::sync::Arc<CanvasWorld>,
) -> Rc<WindowAppCallback<(String, RecordAction)>> {
    let this = this.clone();
    let nodes = world.clone();
    Rc::new(move |(id, action), window, cx| {
        this.update(cx, |shell, cx| {
            if shell.begin_pointer_session(window) {
                return;
            }
            let Some(node_id) = nodes.node_id(&id) else {
                return;
            };
            // Like the chip, a transport press selects its card; the
            // inspector follows the selection the action will change.
            shell.selection.nodes.clear();
            shell.selection.nodes.insert(node_id);
            shell.selection.node = Some(node_id);
            shell.selection.route = None;
            shell.selection.port = None;
            let request = match action {
                RecordAction::Record => AppRequest::StartRecording {
                    node: node_id,
                    directory: shell.recording_output_directory(),
                    format: shell.recording_format(),
                    mp3: shell.recording_mp3(),
                    flac: shell.recording_flac(),
                },
                RecordAction::Pause => AppRequest::PauseRecording { node: node_id },
                RecordAction::Resume => AppRequest::ResumeRecording { node: node_id },
                RecordAction::Stop => AppRequest::StopRecording { node: node_id },
            };
            shell.state.update(cx, |state, _| state.dispatch(request));
            cx.notify();
        })
    })
}

pub(super) fn badge(
    this: &Entity<StudioShell>,
    world: &std::sync::Arc<CanvasWorld>,
) -> Rc<WindowAppCallback<(String, Bounds<Pixels>)>> {
    let this = this.clone();
    let nodes = world.clone();
    Rc::new(move |(id, anchor), window, cx| {
        this.update(cx, |shell, cx| {
            if shell.begin_pointer_session(window) {
                return;
            }
            let Some(node_id) = nodes.node_id(&id) else {
                return;
            };
            // The badge opens the fault popover on the card's fault group;
            // it selects nothing, mirroring the hover tooltip that also
            // presumes nothing.
            shell.chrome.fault_popover = Some(crate::ui::shell::fault_popover::FaultPopover {
                node: Some(node_id),
                anchor,
            });
            cx.notify();
        })
    })
}

pub(super) fn expand(
    this: &Entity<StudioShell>,
    world: &std::sync::Arc<CanvasWorld>,
) -> Rc<WindowAppCallback<String>> {
    let this = this.clone();
    let nodes = world.clone();
    Rc::new(move |id, window, cx| {
        this.update(cx, |shell, cx| {
            if shell.begin_pointer_session(window) {
                return;
            }
            let Some(node_id) = nodes.node_id(&id) else {
                return;
            };
            // The card's three-dot glyph opens the same node context menu a
            // right click does, anchored at the click.
            let pos = window.mouse_position();
            shell.select_single_node(node_id);
            shell.graph_view.context_menu = Some(ContextMenu::Node {
                node: node_id,
                at: (f32::from(pos.x), f32::from(pos.y)),
            });
            cx.notify();
        })
    })
}

pub(super) fn delete(this: &Entity<StudioShell>) -> Rc<WindowAppCallback<()>> {
    let this = this.clone();
    Rc::new(move |(), _, cx| this.update(cx, |shell, cx| shell.delete_graph_selection(cx)))
}

pub(super) fn cancel(this: &Entity<StudioShell>) -> Rc<WindowAppCallback<()>> {
    let this = this.clone();
    Rc::new(move |(), _, cx| {
        this.update(cx, |shell, cx| {
            if shell.cancel_open_entries(cx) {
                cx.notify();
                return;
            }
            shell.restore_eq_view(cx);
            shell.cancel_active_gesture(cx);
        })
    })
}

pub(super) fn drop_node(
    this: &Entity<StudioShell>,
) -> Rc<WindowAppCallback<(NodeTemplate, (f32, f32))>> {
    let this = this.clone();
    Rc::new(move |(template, position), _, cx| {
        this.update(cx, |shell, cx| shell.spawn_node(template, position, cx));
    })
}

pub(super) fn drop_plugin(
    this: &Entity<StudioShell>,
) -> Rc<super::graph_canvas_view::PluginDropFn> {
    let this = this.clone();
    Rc::new(move |(plugin, position, target_card), _, cx| {
        this.update(cx, |shell, cx| {
            let target_node = target_card.and_then(|card_id| {
                let snapshot = &shell.state.read(cx).snapshot;
                snapshot
                    .graph
                    .graph
                    .nodes()
                    .iter()
                    .find(|n| {
                        n.kind() == moiren_core::graph::NodeKind::Plugin
                            && format!("{:?}", n.id()) == card_id
                    })
                    .map(|n| n.id())
            });
            shell.spawn_plugin_node(&plugin.id, position, target_node, cx);
        });
    })
}

pub(super) fn select_wire(this: &Entity<StudioShell>) -> Rc<SelectFn> {
    let this = this.clone();
    Rc::new(move |id, window, cx| {
        this.update(cx, |shell, cx| {
            if shell.begin_pointer_session(window) {
                return;
            }
            let route = shell
                .state
                .read(cx)
                .snapshot
                .graph
                .graph
                .edges()
                .iter()
                .find(|e| format!("{:?}", e.id()) == id)
                .map(|e| (e.src_port(), e.dst_port()));
            shell.selection.select_route(route);
            if let Some(route) = shell.selection.route
                && shell.element_double_clicked(StudioShell::element_key("route", route))
            {
                shell.open_inspector();
            }
            cx.notify();
        })
    })
}
