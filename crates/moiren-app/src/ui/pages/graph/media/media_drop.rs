//! External file drags onto media playlist cards. The OS file drag arrives
//! as an internal drag of type `ExternalPaths` (the window translates the
//! platform drop into gpui's drag events), so the canvas input div answers
//! it with the same `on_drag_move`/`on_drop` listeners the internal node
//! drags use. This module owns the hover highlight (a hot-layer ring
//! around the card under the OS drag) and the import dispatch a drop lands
//! as; both read the published canvas frame, so nothing here enters the
//! cached canvas or its key.

use std::path::PathBuf;

use gpui_kit::base::Root;
use gpui_kit::{App, BorderStyle, ContentMask, Context, Entity, PaintQuad, Point, Window};

use crate::service::AppRequest;
use crate::ui::shell::StudioShell;
use crate::ui::theme;

use super::super::graph_canvas::{CanvasFrame, HitTarget, carve};

/// Where an external file drag currently hovers: the media card under the
/// pointer, while it is one. `None` = no external drag or not over a media
/// card.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MediaDrop {
    pub(crate) node: moiren_core::graph::NodeId,
}

/// `on_drag_move::<ExternalPaths>`: resolve the media card under the
/// pointer and update the hover highlight (notify only on a change).
pub(crate) fn hover(
    shell: &mut StudioShell,
    position: Point<gpui_kit::Pixels>,
    cx: &mut Context<StudioShell>,
) {
    let hovered = shell
        .graph_view
        .canvas_frame
        .read()
        .and_then(|frame| target(&frame, position))
        .map(|node| MediaDrop { node });
    if shell.graph_view.media_drop != hovered {
        shell.graph_view.media_drop = hovered;
        cx.notify();
    }
}

/// `on_drop::<ExternalPaths>`: a drop over a media card dispatches
/// [`AppRequest::ImportMedia`] (the service scans, filters and dedupes);
/// a drop anywhere else dispatches nothing — the canvas keeps its own
/// spawn paths, so no node is created here either. Either way the
/// highlight dies with the drag.
pub(crate) fn drop(
    shell: &mut StudioShell,
    paths: &[PathBuf],
    position: Point<gpui_kit::Pixels>,
    cx: &mut Context<StudioShell>,
) {
    let mut acted = false;
    if let Some(node) = shell
        .graph_view
        .canvas_frame
        .read()
        .and_then(|frame| target(&frame, position))
        && !paths.is_empty()
    {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::ImportMedia {
                node,
                paths: paths.to_vec(),
            })
        });
        acted = true;
    }
    if shell.graph_view.media_drop.take().is_some() {
        acted = true;
    }
    if acted {
        cx.notify();
    }
}

/// The external drag ended without a drop in this window (it left the
/// window or was cancelled): the highlight must not be left stuck on.
pub(crate) fn clear(shell: &mut StudioShell, cx: &mut Context<StudioShell>) {
    if shell.graph_view.media_drop.take().is_some() {
        cx.notify();
    }
}

/// The hot layer's drop dress: a tinted ring with a low-alpha fill around
/// the target card's list window — the whole card body while the list is
/// empty (its prompt row is the only thing living there). Painted last in
/// the hot layer, above the hover dress.
pub(crate) fn paint(
    frame: &CanvasFrame,
    shell: &StudioShell,
    window: &mut Window,
    _cx: &mut Context<StudioShell>,
) {
    let Some(drop) = shell.graph_view.media_drop else {
        return;
    };
    // The hover tracked the topmost card under the pointer; resolve the
    // same way so the ring lands on the card the pointer actually sees.
    let Some(index) = frame
        .world
        .nodes
        .iter()
        .rposition(|node| node.node_id == Some(drop.node))
    else {
        return;
    };
    let node = &frame.world.nodes[index];
    let layout = &frame.nodes[index];
    let Some(media) = node.media.as_ref() else {
        return;
    };
    let Some(media_layout) = layout.media.as_ref() else {
        return;
    };
    if !layout.card.intersects(&frame.viewport()) {
        return;
    }
    let empty = media.tracks.is_empty();
    let rect = if empty {
        layout.card
    } else {
        media_layout.list
    };
    // Same HUD carve as the sibling hot painters: the overlays live in the
    // cached panel beneath this layer and must read through the ring.
    let overlays = shell.graph_view.overlays.rects();
    let pieces = carve(frame.window_rect(rect), &overlays);
    let radius = if empty {
        theme::card::RADIUS * layout.scale
    } else {
        theme::RADIUS_SM * layout.scale
    };
    let tint = node.tint();
    window.with_content_mask(
        Some(ContentMask {
            bounds: frame.bounds,
        }),
        |window| {
            for piece in pieces {
                window.paint_quad(PaintQuad {
                    bounds: piece,
                    corner_radii: radius.into(),
                    background: tint.opacity(theme::ALPHA_SELECTION).into(),
                    border_widths: theme::card::OUTLINE_W.into(),
                    border_color: tint,
                    border_style: BorderStyle::default(),
                });
            }
        },
    );
}

/// Pure function: the media card under `position`, through the frame's hit
/// test. A media card's inner controls (`HitTarget::Media`) and a plain
/// card body hit (`HitTarget::Node`) both name the card — anything else
/// (ports, knobs, wires, other card kinds) is `None`.
pub(crate) fn target(
    frame: &CanvasFrame,
    position: Point<gpui_kit::Pixels>,
) -> Option<moiren_core::graph::NodeId> {
    let pointer = (f32::from(position.x), f32::from(position.y));
    match frame.hit_test(pointer)? {
        HitTarget::Media { node, .. } | HitTarget::Node(node) => media_node(frame, node),
        _ => None,
    }
}

/// The hit test's canvas id resolved to its `NodeId`, media cards only —
/// `HitTarget::Media` arms always pass, a plain `HitTarget::Node` only when
/// the card actually is a media playlist card.
fn media_node(frame: &CanvasFrame, canvas_id: &str) -> Option<moiren_core::graph::NodeId> {
    frame
        .world
        .node(canvas_id)
        .filter(|node| node.media.is_some())
        .and_then(|node| node.node_id)
}

/// The canvas's `on_drag_move::<ExternalPaths>` adapter. The listeners are
/// mounted by the canvas view, which only sees the window and the app —
/// the shell entity is resolved here from the window root.
pub(in crate::ui::pages::graph) fn drag_move(
    position: Point<gpui_kit::Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    if let Some(shell) = shell_of(window, cx) {
        shell.update(cx, |shell, cx| hover(shell, position, cx));
    }
}

/// The canvas's `on_drop::<ExternalPaths>` adapter. The drop listener
/// carries no position, so the pointer's current spot is the drop's spot —
/// the same convention the node-template and plugin drops use.
pub(in crate::ui::pages::graph) fn dropped(paths: &[PathBuf], window: &mut Window, cx: &mut App) {
    let position = window.mouse_position();
    if let Some(shell) = shell_of(window, cx) {
        shell.update(cx, |shell, cx| drop(shell, paths, position, cx));
    }
}

/// The canvas's `on_file_drop_exit` adapter: the OS drag left the window
/// without a drop, so the highlight cannot be left stuck on.
pub(in crate::ui::pages::graph) fn drag_exit(window: &mut Window, cx: &mut App) {
    if let Some(shell) = shell_of(window, cx) {
        shell.update(cx, clear);
    }
}

/// The window's shell entity. Production windows wrap the shell in the
/// kit's Base Root (`open_window`); headless test windows hang the shell
/// off the window root directly. `None` on windows that own neither (the
/// tray flyout), where an external drop simply has no media card to reach.
/// Shared with the canvas tooltip's press path, which resolves the shell
/// the same way.
pub(in crate::ui::pages::graph) fn shell_of(
    window: &Window,
    cx: &App,
) -> Option<Entity<StudioShell>> {
    if let Some(root) = window.root::<Root>().flatten() {
        return root.read(cx).view().clone().downcast::<StudioShell>().ok();
    }
    window.root::<StudioShell>().flatten()
}
