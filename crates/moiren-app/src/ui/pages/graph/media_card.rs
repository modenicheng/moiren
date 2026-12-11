//! The media playlist card's interaction surface: the shared import entry
//! point (`prompt_import`), the card click dispatch (`press`), the list
//! wheel (`scroll`) and the scroll-offset store. The card and the inspector
//! keep one import path instead of growing parallel ones; F2b's reorder
//! drag gesture appends its handling beside `press`.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use super::*;
use crate::ui::pages::graph::graph_canvas::{CanvasWorld, MediaControl};
use crate::ui::pages::graph::graph_canvas_view::WindowAppCallback;
use crate::ui::shell::project::dialog_outcome;

/// F2b's reorder drag gesture lives here once it lands; nothing holds one
/// yet, but [`MediaPaint::dragging`](crate::ui::pages::graph::graph_canvas::MediaPaint::dragging)
/// already names the type so the paint bundle keeps its shape.
#[derive(Clone, Copy)]
pub(in crate::ui) struct Gesture;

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
}

pub(in crate::ui::pages::graph) type ScrollMedia =
    Box<dyn Fn((moiren_core::graph::NodeId, Point<Pixels>, f32, f32), &mut App) -> bool>;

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

/// The reverse of the render-path conversion: resolve the canvas id back to
/// its `NodeId` through the projected world (the same helper
/// `interactions` carries for its callbacks).
fn resolve_node(world: &CanvasWorld, id: &str) -> Option<moiren_core::graph::NodeId> {
    world
        .nodes
        .iter()
        .find(|node| node.id == id)
        .and_then(|node| node.node_id)
}

/// A media card's inner control was pressed. Like the recorder transport,
/// the press selects its card first (the inspector follows the action);
/// the row handle is the one exception — it starts F2b's reorder gesture
/// and until then does nothing at all, not even the selection.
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
            if matches!(control, MediaControl::Handle { .. }) {
                return;
            }
            let Some(node_id) = resolve_node(&nodes, &id) else {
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
                    // Clearing an empty list would be a no-op edit; skip it.
                    MediaControl::Clear => media
                        .filter(|media| media.active().is_some_and(|list| !list.tracks.is_empty()))
                        .map(|media| media.active)
                        .map(|playlist| {
                            AppRequest::EditGraph(crate::service::GraphEdit::EditMedia {
                                node: node_id,
                                edit: crate::service::MediaEdit::Clear { playlist },
                            })
                        }),
                    // The playlist menu is a later task's entry point.
                    MediaControl::PlaylistChip => None,
                    // The blank window rest falls through to the card
                    // selection above.
                    MediaControl::List => None,
                    // Unreachable (returned above); spelled out so the
                    // match stays exhaustive.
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
    Box::new(move |(node, position, delta, limit), cx| {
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
                shell.graph_view.hovered_media = None;
                cx.notify();
            }
            true
        })
    })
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
