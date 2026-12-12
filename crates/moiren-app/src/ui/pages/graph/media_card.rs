//! The media playlist card's interaction surface: the shared import entry
//! point (`prompt_import`), the card click dispatch (`press`), the track
//! reorder drag (`handle_press`/`pointer_move`/`release`), the list wheel
//! (`scroll`) and the scroll-offset store. The card and the inspector keep
//! one import path instead of growing parallel ones.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use super::*;
use crate::ui::pages::graph::graph_canvas::{CanvasFrame, CanvasWorld, MediaControl};
use crate::ui::pages::graph::graph_canvas_view::WindowAppCallback;
use crate::ui::shell::project::dialog_outcome;

/// One in-flight track-row drag-sort gesture, held in
/// `shell.graph_gestures.media`. The cached layer reads `moved`/`from` to
/// leave the source row's slot empty; the hot layer paints the drag ghost
/// and the drop line from `insert_at`/`pointer`.
#[derive(Clone, Copy)]
pub(in crate::ui) struct Gesture {
    pub(in crate::ui) node: moiren_core::graph::NodeId,
    /// The dragged track's index in the active list.
    pub(in crate::ui) from: usize,
    /// Window coordinates of the press.
    pub(in crate::ui) anchor: Point<Pixels>,
    /// Whether the drag threshold is behind us; releasing before it does
    /// nothing at all.
    pub(in crate::ui) moved: bool,
    /// The current drop boundary in `0..=len`, counted in the list as it
    /// still shows the dragged row: the track lands immediately above row
    /// `insert_at` (`len` appends it), and the drop line sits on that row's
    /// upper edge. The dragged row's own slot spans `from` and `from + 1`;
    /// either edge is its original position. Equal to `from` until the
    /// threshold is crossed.
    pub(in crate::ui) insert_at: usize,
    /// The latest move event's pointer position (the hot layer's edge
    /// auto-scroll and the drag ghost read it).
    pub(in crate::ui) pointer: Point<Pixels>,
    /// When the edge auto-scroll last advanced the list, while the pointer
    /// rests in an edge band; the next step is the speed times the time
    /// since (see `media_drag::pump`). `None` while nothing scrolls.
    pub(in crate::ui::pages::graph) tick: Option<Instant>,
}

/// The drag has to travel this far from its anchor before it counts as a
/// reorder (the application rows' threshold).
const DRAG_THRESHOLD: f32 = 4.;

/// Pure geometry: the pointer's y in list-local, unscaled coordinates
/// (relative to the list window's top-left) plus the current scroll offset
/// -> the drop boundary in `0..=len`. A row splits at its midline: at or
/// above it the boundary is the row's upper edge, below it the next row's.
/// Past the window's top or bottom edge the value clamps to `0` / `len`.
pub(in crate::ui::pages::graph) fn insert_index(
    pointer_y_in_list: f32,
    scroll: f32,
    len: usize,
) -> usize {
    let window = theme::card::MEDIA_LIST_H;
    if pointer_y_in_list < 0. {
        return 0;
    }
    if pointer_y_in_list > window {
        return len;
    }
    let rows = (pointer_y_in_list + scroll) / theme::card::MEDIA_ROW_H;
    let boundary = rows.floor() as usize + usize::from(rows - rows.floor() > 0.5);
    boundary.min(len)
}

/// Pure: the `MoveTrack` target for a drop. `insert_at` counts boundaries in
/// the list as it still shows the dragged row; `to` addresses the list
/// without it, so every drop below the source is one boundary lower there.
/// `None` when the drop is the track's own slot (either edge of it) — the
/// list would not change.
pub(in crate::ui::pages::graph) fn move_target(insert_at: usize, from: usize) -> Option<usize> {
    if insert_at == from || insert_at == from + 1 {
        return None;
    }
    Some(if insert_at > from {
        insert_at - 1
    } else {
        insert_at
    })
}

/// The drop boundary for a window position against the current frame: the
/// pointer lands in the dragged card's list window, whose projected layout
/// carries the scale between the two coordinate spaces. `None` (no frame,
/// or no list layout yet) keeps the gesture's previous value.
fn drop_index(
    frame: &CanvasFrame,
    node: moiren_core::graph::NodeId,
    scroll: f32,
    position: Point<Pixels>,
) -> Option<usize> {
    let (card, layout) = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .find(|(card, _)| card.node_id == Some(node))?;
    let media = layout.media.as_ref()?;
    let local = frame.local_position((f32::from(position.x), f32::from(position.y)));
    let y = (local.1 - media.list.origin.y) / media.scale;
    Some(insert_index(
        y,
        scroll,
        card.media.as_ref().map_or(0, |media| media.tracks.len()),
    ))
}

/// Recompute the in-flight gesture's drop position for `position` (the
/// pointer-move path and the hot layer's auto-scroll both call this). A
/// missing frame or list window keeps the previous value. Returns whether
/// `insert_at` changed.
pub(in crate::ui::pages::graph) fn update_insert_at(
    shell: &mut StudioShell,
    position: Point<Pixels>,
) -> bool {
    let Some(mut gesture) = shell.graph_gestures.media else {
        return false;
    };
    let next = shell.graph_view.canvas_frame.read().and_then(|frame| {
        drop_index(
            &frame,
            gesture.node,
            shell.graph_view.media_scroll.get(gesture.node),
            position,
        )
    });
    let changed = next.is_some_and(|next| next != gesture.insert_at);
    if let Some(next) = next {
        gesture.insert_at = next;
        shell.graph_gestures.media = Some(gesture);
    }
    changed
}

/// A press on a track row's drag handle: the canvas hit has already
/// resolved the card's id to its `NodeId`.
pub(super) struct HandlePress {
    pub node: moiren_core::graph::NodeId,
    pub index: usize,
}

/// A row-handle press starts the reorder gesture (see [`Gesture`]). Like
/// any card control press it selects its card first, but it arms no
/// `node_drag`: the handle drags rows, not the card.
pub(super) fn handle_press(this: &Entity<StudioShell>) -> Rc<WindowAppCallback<HandlePress>> {
    let this = this.clone();
    Rc::new(move |press, window, cx| {
        this.update(cx, |shell, cx| {
            if shell.begin_pointer_session(window) {
                return;
            }
            shell.selection.nodes.clear();
            shell.selection.nodes.insert(press.node);
            shell.selection.node = Some(press.node);
            shell.selection.route = None;
            shell.graph_gestures.media = Some(Gesture {
                node: press.node,
                from: press.index,
                anchor: window.mouse_position(),
                moved: false,
                insert_at: press.index,
                pointer: window.mouse_position(),
                tick: None,
            });
            shell.sync_drag_demand();
            cx.notify();
        })
    })
}

/// A pointer move while the media gesture is in flight: consume the move
/// (no node drag, no rubber band) and, once the drag threshold is behind
/// the press anchor, keep the drop position current. Returns whether the
/// gesture consumed the event.
pub(super) fn pointer_move(
    shell: &mut StudioShell,
    position: Point<Pixels>,
    cx: &mut Context<StudioShell>,
) -> bool {
    let Some(mut gesture) = shell.graph_gestures.media else {
        return false;
    };
    gesture.pointer = position;
    let delta = position - gesture.anchor;
    let was_moved = gesture.moved;
    gesture.moved |= f32::from(delta.x).hypot(f32::from(delta.y)) >= DRAG_THRESHOLD;
    shell.graph_gestures.media = Some(gesture);
    if gesture.moved {
        // The drop line rides the hot layer, which reads the gesture every
        // frame, so a new boundary costs no rebuild.
        update_insert_at(shell, position);
    }
    if gesture.moved != was_moved {
        // The cache layer must start leaving the source row's slot empty,
        // and the frame loop must arm now — the drop visuals redraw per
        // move, not per notify.
        shell.sync_drag_demand();
        cx.notify();
    }
    true
}

/// The left button came up (or was lost outside the window). `None` is a
/// plain cancel; a press that never crossed the drag threshold is a no-op;
/// anything else dispatches exactly one `MoveTrack` against the active
/// playlist.
pub(super) fn release(this: &Entity<StudioShell>) -> Rc<WindowAppCallback<Option<Point<Pixels>>>> {
    let this = this.clone();
    Rc::new(move |position, _, cx| {
        this.update(cx, |shell, cx| {
            let Some(mut gesture) = shell.graph_gestures.media.take() else {
                return;
            };
            shell.sync_drag_demand();
            cx.notify();
            let Some(position) = position else {
                return;
            };
            if !gesture.moved {
                return;
            }
            // Settle the drop against the final pointer position first: the
            // last move report can predate the release.
            if let Some(frame) = shell.graph_view.canvas_frame.read()
                && let Some(next) = drop_index(
                    &frame,
                    gesture.node,
                    shell.graph_view.media_scroll.get(gesture.node),
                    position,
                )
            {
                gesture.insert_at = next;
            }
            // A drop on the dragged row's own slot leaves the list as it
            // is: no edit.
            let Some(to) = move_target(gesture.insert_at, gesture.from) else {
                return;
            };
            let request = {
                let state = shell.state.read(cx);
                state
                    .snapshot
                    .graph
                    .node(gesture.node)
                    .and_then(|entry| entry.media.as_ref())
                    .and_then(|media| {
                        media.active()?;
                        Some(AppRequest::EditGraph(
                            crate::service::GraphEdit::EditMedia {
                                node: gesture.node,
                                edit: crate::service::MediaEdit::MoveTrack {
                                    playlist: media.active,
                                    from: gesture.from,
                                    to,
                                },
                            },
                        ))
                    })
            };
            if let Some(request) = request {
                shell.state.update(cx, |state, _| state.dispatch(request));
            }
        })
    })
}

/// Media list wheel offsets (unscaled), the same shape as the application
/// rows': plain logical offsets shared between the wheel handler and the
/// cached canvas frame, snapshotted into the cache key.
#[derive(Clone, Default)]
pub(in crate::ui) struct MediaScroll(
    Rc<std::cell::RefCell<std::collections::BTreeMap<moiren_core::graph::NodeId, f32>>>,
);

impl MediaScroll {
    pub(in crate::ui) fn snapshot(
        &self,
    ) -> std::collections::BTreeMap<moiren_core::graph::NodeId, f32> {
        self.0.borrow().clone()
    }

    /// The node's unscaled offset; shared with the reorder drag's drop
    /// geometry and the list window's later auto-scroll.
    pub(in crate::ui::pages::graph) fn get(&self, node: moiren_core::graph::NodeId) -> f32 {
        self.0.borrow().get(&node).copied().unwrap_or(0.)
    }

    pub(in crate::ui::pages::graph) fn set(&self, node: moiren_core::graph::NodeId, offset: f32) {
        let mut offsets = self.0.borrow_mut();
        if offset <= 0. {
            offsets.remove(&node);
        } else {
            offsets.insert(node, offset);
        }
    }
}

/// Fits every media list's stored offset to its own range before anything
/// reads it. The wheel clamps what it writes, but a list can also shrink
/// under an offset that was valid a moment ago — a shorter playlist
/// switched in, tracks removed, the list cleared — and the readers take
/// the stored value as it is. The cached painter picks its first row by
/// the raw offset: starting past the list, it drew no row at all, and only
/// the hot layer's playing bars (clamped inside `MediaLayout::row`) were
/// left on screen.
///
/// One of the shell's render-time sync steps: it runs before the page
/// snapshots the offsets, so no reader meets the stale value and the frame
/// being rendered already shows the fitted list.
pub(in crate::ui) fn sync_media_scroll(shell: &StudioShell, cx: &App) {
    let snapshot = &shell.state.read(cx).snapshot;
    let offsets = &shell.graph_view.media_scroll;
    for node in &snapshot.graph.nodes {
        let Some(list) = node.media.as_ref().and_then(|media| media.active()) else {
            continue;
        };
        let offset = offsets.get(node.id);
        let fitted = offset.min(
            crate::ui::pages::graph::graph_canvas::MediaLayout::scroll_limit(list.tracks.len()),
        );
        if fitted != offset {
            offsets.set(node.id, fitted);
        }
    }
}

pub(in crate::ui::pages::graph) type ScrollMedia = Box<
    dyn Fn((moiren_core::graph::NodeId, Point<Pixels>, f32, f32), &mut Window, &mut App) -> bool,
>;

/// Opens the system file dialog and dispatches one
/// [`AppRequest::ImportMedia`] for `node` with the chosen paths.
/// `directories == false` picks files, `true` picks a folder; both allow
/// multi-select. Canceling (nothing or empty chosen) dispatches nothing,
/// and the request is safe even if the node has since left the graph (the
/// service ignores unknown nodes).
pub(in crate::ui) fn prompt_import(
    shell: &mut StudioShell,
    node: moiren_core::graph::NodeId,
    directories: bool,
    cx: &mut Context<StudioShell>,
) {
    if shell.graph_view.media_import_dialog {
        return;
    }
    shell.graph_view.media_import_dialog = true;
    let prompt = cx.prompt_for_paths(import_options(directories));
    cx.notify();
    cx.spawn(async move |this, cx| {
        let result = dialog_outcome(prompt.await);
        let _ = this.update(cx, |shell, cx| shell.finish_media_import(node, result, cx));
    })
    .detach();
}

fn import_options(directories: bool) -> PathPromptOptions {
    let prompt = if directories {
        t!("Import a folder of audio files")
    } else {
        t!("Import audio files")
    };
    PathPromptOptions {
        files: !directories,
        directories,
        multiple: true,
        prompt: Some(prompt.into()),
    }
}

/// A media card's inner control was pressed. Like the recorder transport,
/// the press selects its card first (the inspector follows the action).
/// The row handle never reaches here: the canvas routes it to
/// [`handle_press`], the reorder gesture's entry point.
pub(in crate::ui::pages::graph) fn press(
    this: &Entity<StudioShell>,
    world: &Arc<CanvasWorld>,
) -> Rc<WindowAppCallback<(String, MediaControl)>> {
    let this = this.clone();
    let nodes = world.clone();
    Rc::new(move |(id, control), window, cx| {
        this.update(cx, |shell, cx| {
            if shell.begin_pointer_session(window) {
                return;
            }
            let Some(node_id) = nodes.node_id(&id) else {
                return;
            };
            shell.selection.nodes.clear();
            shell.selection.nodes.insert(node_id);
            shell.selection.node = Some(node_id);
            shell.selection.route = None;
            // The import entry point opens the dialog itself (it needs the
            // mutable shell, so it cannot ride the request block below).
            if matches!(
                control,
                MediaControl::ImportFiles | MediaControl::ImportFolder
            ) {
                prompt_import(shell, node_id, control == MediaControl::ImportFolder, cx);
                return;
            }
            // The playlist chip hangs the anchored playlist menu off the
            // chip's rect in the published frame — the same anchor the
            // binding chip's hit test hands its callback. The menu itself
            // mounts at the shell root; the shell mutation cannot ride the
            // request block below either.
            if control == MediaControl::PlaylistChip {
                let anchor = shell.graph_view.canvas_frame.read().and_then(|frame| {
                    frame
                        .world
                        .nodes
                        .iter()
                        .zip(&frame.nodes)
                        .find(|(card, _)| card.node_id == Some(node_id))
                        .and_then(|(_, layout)| layout.media.as_ref())
                        .map(|media| frame.window_rect(media.playlist_chip))
                });
                if let Some(anchor) = anchor {
                    shell.graph_view.playlist_menu = Some(super::PlaylistMenu {
                        node: node_id,
                        anchor,
                    });
                }
                cx.notify();
                return;
            }
            // The clear action runs its two-step confirmation before
            // anything is dispatched: the first press arms (the hot layer
            // paints the warning face), a second press past the dead zone
            // confirms. Only a non-empty active list reaches the state
            // machine — an empty list keeps its old no-op — and the
            // dispatched edit is exactly the plain `Clear` it used to be.
            if control == MediaControl::Clear {
                let target = {
                    let state = shell.state.read(cx);
                    state
                        .snapshot
                        .graph
                        .node(node_id)
                        .and_then(|node| node.media.as_ref())
                        .and_then(|media| {
                            media
                                .active()
                                .filter(|list| !list.tracks.is_empty())
                                .map(|list| (media.active, list.id))
                        })
                };
                if let Some((playlist_index, playlist_id)) = target {
                    match super::media_clear::clear_press(
                        shell.graph_view.media_clear_confirm,
                        node_id,
                        playlist_id,
                        Instant::now(),
                    ) {
                        // The dead zone swallows the press whole: no
                        // dispatch, no re-arm — patience keeps running from
                        // the first click.
                        super::media_clear::ClearPress::DeadZone => {}
                        super::media_clear::ClearPress::Arm => {
                            super::media_clear::arm(shell, node_id, playlist_id, cx);
                        }
                        super::media_clear::ClearPress::Confirm => {
                            shell.graph_view.media_clear_confirm = None;
                            shell.state.update(cx, |state, _| {
                                state.dispatch(AppRequest::EditGraph(
                                    crate::service::GraphEdit::EditMedia {
                                        node: node_id,
                                        edit: crate::service::MediaEdit::Clear {
                                            playlist: playlist_index,
                                        },
                                    },
                                ))
                            });
                        }
                    }
                }
                cx.notify();
                return;
            }
            let request = {
                let state = shell.state.read(cx);
                let media = state
                    .snapshot
                    .graph
                    .node(node_id)
                    .and_then(|node| node.media.as_ref());
                match control {
                    MediaControl::Prev => Some(AppRequest::MediaTransport {
                        node: node_id,
                        action: crate::service::MediaAction::Prev,
                    }),
                    MediaControl::PlayPause => Some(AppRequest::MediaTransport {
                        node: node_id,
                        action: crate::service::MediaAction::Toggle,
                    }),
                    MediaControl::Next => Some(AppRequest::MediaTransport {
                        node: node_id,
                        action: crate::service::MediaAction::Next,
                    }),
                    // The mode button cycles: the next mode comes from the
                    // node's own state, so a card the service has not
                    // spoken about yet simply has nothing to cycle.
                    MediaControl::Mode => media.map(|media| media.mode.next()).map(|mode| {
                        AppRequest::EditGraph(crate::service::GraphEdit::EditMedia {
                            node: node_id,
                            edit: crate::service::MediaEdit::SetMode(mode),
                        })
                    }),
                    MediaControl::Row { index } => Some(AppRequest::MediaTransport {
                        node: node_id,
                        action: crate::service::MediaAction::Select(index),
                    }),
                    MediaControl::Remove { index } => {
                        media.map(|media| media.active).map(|playlist| {
                            AppRequest::EditGraph(crate::service::GraphEdit::EditMedia {
                                node: node_id,
                                edit: crate::service::MediaEdit::RemoveTrack { playlist, index },
                            })
                        })
                    }
                    // Unreachable (returned above): the clear action runs
                    // its confirmation handshake before this block.
                    MediaControl::Clear => None,
                    // Unreachable (returned above).
                    MediaControl::PlaylistChip => None,
                    // The console block presses through to the card
                    // selection above; its full title lives in the managed
                    // tooltip.
                    MediaControl::NowPlaying => None,
                    // The waveform strip never reaches this match: the
                    // canvas routes its press to the seek scrub
                    // (`media_seek::press`), whose release decides click
                    // versus drag. Spelled out so the match stays
                    // exhaustive.
                    MediaControl::Seek => None,
                    // The blank window rest falls through to the card
                    // selection above.
                    MediaControl::List => None,
                    // The canvas routes the handle to `handle_press`;
                    // spelled out so the match stays exhaustive.
                    MediaControl::Handle { .. } => None,
                    // Unreachable (returned above).
                    MediaControl::ImportFiles | MediaControl::ImportFolder => None,
                }
            };
            if let Some(request) = request {
                shell.state.update(cx, |state, _| state.dispatch(request));
            }
            cx.notify();
        })
    })
}

/// The media list wheel: the application rows' gates (hand tool, any
/// in-flight gesture, HUD under the cursor) return unconsumed, and the
/// offset is clamped against the window's remaining range before it is
/// written — a shrunk list cannot rest past its own limit.
pub(in crate::ui::pages::graph) fn scroll(this: &Entity<StudioShell>) -> ScrollMedia {
    let this = this.clone();
    Box::new(move |(node, position, delta, limit), window, cx| {
        this.update(cx, |shell, cx| {
            if shell.graph_gestures.hand_tool
                || shell.drag_active()
                || shell
                    .graph_view
                    .overlays
                    .rects()
                    .iter()
                    .any(|hud| hud.contains(&position))
            {
                return false;
            }
            let offsets = &shell.graph_view.media_scroll;
            let previous = offsets.get(node).min(limit);
            let next = (previous - delta).clamp(0., limit);
            if next != previous {
                offsets.set(node, next);
                // Scrolling moves the rows under a stationary cursor; the
                // stale hover dies here and the next pointer report
                // re-resolves it.
                clear_hovered_row(shell);
                cx.notify();
                // The tooltip hangs off the scrolled rows: re-derive it from
                // where the pointer now rests — a no-op unless the hit says
                // something new.
                super::media_tooltip::sync(shell, window, cx);
            }
            true
        })
    })
}

/// Ends the media hover without a pointer report — the list wheel's path,
/// the one place the rows move under a resting pointer. The row that just
/// left takes the grip fade a pointer moving off it would record, a fade
/// still running on its slot reversing from where it stands; cleared
/// alone, a grip caught mid fade-in would finish appearing on a row nobody
/// hovers and blink out.
fn clear_hovered_row(shell: &mut StudioShell) {
    let slot = shell.graph_view.hovered_media.and_then(|(node, control)| {
        control
            .row()
            .map(|row| super::media_hover::HandleSlot { node, row })
    });
    if let Some(slot) = slot {
        shell.graph_view.media_handle_fade = Some(super::media_hover::HandleFade::begin(
            shell.graph_view.media_handle_fade,
            slot,
            false,
            Instant::now(),
        ));
    }
    shell.graph_view.hovered_media = None;
}

impl StudioShell {
    fn finish_media_import(
        &mut self,
        node: moiren_core::graph::NodeId,
        result: Result<Option<Vec<PathBuf>>, String>,
        cx: &mut Context<Self>,
    ) {
        self.graph_view.media_import_dialog = false;
        match result {
            Ok(Some(paths)) if !paths.is_empty() => self.state.update(cx, |state, _| {
                state.dispatch(AppRequest::ImportMedia { node, paths })
            }),
            Err(error) => {
                log::warn!(target: "moiren::media", "import dialog failed: {error}")
            }
            Ok(_) => {}
        }
        cx.notify();
    }
}
